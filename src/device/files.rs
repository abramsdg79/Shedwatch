//! Firmware images kept as files, one per build, named `<build_id>.bin`, in a
//! private folder. Everything read back is re-inspected, so a damaged,
//! swapped or hand-placed file can never be taken for a good one.
//!
//! Safety rules: only names that are exactly 64 lowercase hex digits plus
//! `.bin` are ever opened; anything that is not a plain file (a symlink, a
//! directory) is ignored and never followed; the folder itself must not be a
//! symlink. Writes go to a temporary file in the same folder and are renamed
//! into place, so a reader sees the old file or the whole new one.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow, bail};

use super::image::{MAX_IMAGE_BYTES, inspect};
use super::proto::is_hex64;

/// Newest files kept after a save (plus any in `keep`).
const KEEP_NEWEST: usize = 5;
/// A temporary file untouched this long is a leftover and is removed.
const STALE_TEMP: Duration = Duration::from_secs(3600);
const TEMP_PREFIX: &str = ".tmp-";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmwareFile {
    pub build_id: String,
    pub version: String,
    pub size: u64,
    /// The file's modified time, in ms since the Unix epoch.
    pub uploaded_ms: i64,
}

#[derive(Debug, Clone)]
pub struct FirmwareFiles {
    dir: PathBuf,
    /// Serialises saves and deletes (and so temp-file cleanup) in this process.
    lock: Arc<Mutex<()>>,
}

fn file_name(build_id: &str) -> String {
    format!("{build_id}.bin")
}

/// The build ID a directory entry's name stands for, if it has the exact form.
fn id_from_name(name: &str) -> Option<&str> {
    name.strip_suffix(".bin").filter(|id| is_hex64(id))
}

fn check_id(build_id: &str) -> anyhow::Result<()> {
    if is_hex64(build_id) {
        Ok(())
    } else {
        bail!("not a build ID")
    }
}

fn ms_of(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis().min(i64::MAX as u128) as i64)
}

impl FirmwareFiles {
    /// Nothing is created until the first save.
    pub fn new(dir: PathBuf) -> Self {
        FirmwareFiles { dir, lock: Arc::new(Mutex::new(())) }
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the folder exists; an error when it is a symlink or not a folder.
    fn dir_exists(&self) -> anyhow::Result<bool> {
        match std::fs::symlink_metadata(&self.dir) {
            Ok(m) if m.is_dir() => Ok(true),
            Ok(_) => bail!("{} is not a plain folder", self.dir.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e).with_context(|| format!("checking {}", self.dir.display())),
        }
    }

    fn ensure_dir(&self) -> anyhow::Result<()> {
        if !self.dir_exists()? {
            let mut b = std::fs::DirBuilder::new();
            b.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
            b.create(&self.dir).with_context(|| format!("creating {}", self.dir.display()))?;
            self.dir_exists()?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&self.dir)?.permissions().mode();
            if mode & 0o777 != 0o700 {
                std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))
                    .with_context(|| format!("securing {}", self.dir.display()))?;
            }
        }
        Ok(())
    }

    /// Reads one named firmware file and checks it is a plain file within one
    /// slot whose content is the build its name says.
    fn read_checked(&self, build_id: &str) -> anyhow::Result<(Vec<u8>, FirmwareFile)> {
        let path = self.dir.join(file_name(build_id));
        let meta = std::fs::symlink_metadata(&path).with_context(|| format!("firmware {build_id}"))?;
        if !meta.is_file() {
            bail!("firmware {build_id} is not a plain file");
        }
        let mut f = std::fs::File::open(&path).with_context(|| format!("opening firmware {build_id}"))?;
        let meta = f.metadata()?;
        if !meta.is_file() || meta.len() > MAX_IMAGE_BYTES as u64 {
            bail!("firmware {build_id} is not a valid file");
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        (&mut f).take(MAX_IMAGE_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        let info = inspect(&bytes).map_err(|e| anyhow!("firmware {build_id}: {e}"))?;
        if info.build_id != build_id {
            bail!("firmware {build_id} holds a different build");
        }
        let file = FirmwareFile {
            build_id: info.build_id,
            version: info.version,
            size: bytes.len() as u64,
            uploaded_ms: ms_of(meta.modified()?),
        };
        Ok((bytes, file))
    }

    /// Valid files, newest first (ties by build ID); anything else is skipped.
    fn list_unlocked(&self) -> anyhow::Result<Vec<FirmwareFile>> {
        if !self.dir_exists()? {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&self.dir).with_context(|| format!("reading {}", self.dir.display()))? {
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(id_from_name) else { continue };
            if let Ok((_, file)) = self.read_checked(id) {
                out.push(file);
            }
        }
        out.sort_by(|a, b| b.uploaded_ms.cmp(&a.uploaded_ms).then_with(|| a.build_id.cmp(&b.build_id)));
        Ok(out)
    }

    /// Removes leftover temporary files not touched for an hour. Links are
    /// removed as links; folders are left.
    fn clean_temps(&self) {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return };
        for entry in rd.flatten() {
            if !entry.file_name().to_str().is_some_and(|n| n.starts_with(TEMP_PREFIX)) {
                continue;
            }
            let Ok(m) = std::fs::symlink_metadata(entry.path()) else { continue };
            if m.is_dir() {
                continue;
            }
            let old = m.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age >= STALE_TEMP);
            if old {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// Writes `bytes` to a new private temporary file in the folder, sets its
    /// modified time and returns its path.
    fn write_temp(&self, bytes: &[u8], mtime: SystemTime) -> anyhow::Result<PathBuf> {
        let name = format!(
            "{TEMP_PREFIX}{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let path = self.dir.join(name);
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let result = (|| -> anyhow::Result<()> {
            let mut f = o.open(&path).context("creating a temporary firmware file")?;
            f.write_all(bytes)?;
            f.set_modified(mtime)?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(e) = result {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        Ok(path)
    }

    /// Checks and stores an image under its build ID, replacing a file of the
    /// same build, then removes all but the newest five. Files named in `keep`
    /// (and the one just saved) are never removed, so more than five can remain.
    /// The file's modified time is set to `now_ms`.
    pub fn save(&self, bytes: &[u8], now_ms: i64, keep: &[String]) -> anyhow::Result<FirmwareFile> {
        let info = inspect(bytes).map_err(|e| anyhow!("{e}"))?;
        if now_ms < 0 {
            bail!("time before 1970");
        }
        let mtime = UNIX_EPOCH + Duration::from_millis(now_ms as u64);
        let _g = self.guard();
        self.ensure_dir()?;
        self.clean_temps();
        let temp = self.write_temp(bytes, mtime)?;
        let dest = self.dir.join(file_name(&info.build_id));
        if let Err(e) = std::fs::rename(&temp, &dest) {
            let _ = std::fs::remove_file(&temp);
            return Err(e).context("storing the firmware file");
        }
        let saved = FirmwareFile {
            build_id: info.build_id,
            version: info.version,
            size: bytes.len() as u64,
            uploaded_ms: now_ms,
        };
        for old in self.list_unlocked()?.iter().skip(KEEP_NEWEST) {
            if old.build_id != saved.build_id && !keep.contains(&old.build_id) {
                let _ = std::fs::remove_file(self.dir.join(file_name(&old.build_id)));
            }
        }
        Ok(saved)
    }

    /// Valid firmware files, newest first. Damaged or foreign files are skipped.
    pub fn list(&self) -> anyhow::Result<Vec<FirmwareFile>> {
        self.list_unlocked()
    }

    /// The bytes of a stored build, re-checked: it must be a valid image whose
    /// build ID is the one asked for.
    pub fn read(&self, build_id: &str) -> anyhow::Result<Vec<u8>> {
        check_id(build_id)?;
        self.dir_exists()?;
        Ok(self.read_checked(build_id)?.0)
    }

    /// Removes a stored build; whether there was a plain file to remove.
    pub fn delete(&self, build_id: &str) -> anyhow::Result<bool> {
        check_id(build_id)?;
        let _g = self.guard();
        if !self.dir_exists()? {
            return Ok(false);
        }
        let path = self.dir.join(file_name(build_id));
        match std::fs::symlink_metadata(&path) {
            Ok(m) if m.is_file() => {
                std::fs::remove_file(&path)?;
                Ok(true)
            }
            Ok(_) => Ok(false),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e).context("checking the firmware file"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::image::MAX_IMAGE_BYTES;
    use std::time::{Duration, SystemTime};

    /// A valid image whose build ID is set by `seed`.
    fn image(seed: u8) -> Vec<u8> {
        let mut b = vec![0u8; 300];
        b[0] = 0xE9;
        b[32..36].copy_from_slice(&0xABCD_5432u32.to_le_bytes());
        b[48..53].copy_from_slice(b"0.1.0");
        b[80..95].copy_from_slice(b"shedwatch-esp32");
        b[176..208].fill(seed);
        b
    }

    fn id(seed: u8) -> String {
        format!("{seed:02x}").repeat(32)
    }

    fn files() -> (tempfile::TempDir, FirmwareFiles) {
        let dir = tempfile::tempdir().unwrap();
        let f = FirmwareFiles::new(dir.path().join("firmware"));
        (dir, f)
    }

    fn names(f: &FirmwareFiles) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&f.dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn folder_is_made_on_first_save_not_at_construction() {
        let (_d, f) = files();
        assert!(!f.dir.exists());
        assert!(f.list().unwrap().is_empty());
        assert!(!f.dir.exists());
        f.save(&image(1), 1000, &[]).unwrap();
        assert!(f.dir.is_dir());
    }

    #[test]
    fn save_list_read_round_trip() {
        let (_d, f) = files();
        let img = image(1);
        let saved = f.save(&img, 5_000, &[]).unwrap();
        assert_eq!(
            saved,
            FirmwareFile { build_id: id(1), version: "0.1.0".into(), size: 300, uploaded_ms: 5_000 }
        );
        assert_eq!(f.list().unwrap(), vec![saved]);
        assert_eq!(f.read(&id(1)).unwrap(), img);
        assert_eq!(names(&f), vec![format!("{}.bin", id(1))]);
    }

    #[test]
    fn invalid_images_are_refused_and_nothing_is_stored() {
        let (_d, f) = files();
        let mut bad = image(1);
        bad[0] = 0;
        assert!(f.save(&bad, 1, &[]).is_err());
        assert!(f.save(&[], 1, &[]).is_err());
        let mut big = image(1);
        big.resize(MAX_IMAGE_BYTES + 1, 0);
        assert!(f.save(&big, 1, &[]).is_err());
        assert!(f.list().unwrap().is_empty());
        if f.dir.exists() {
            assert!(names(&f).is_empty());
        }
    }

    #[test]
    fn only_64_lowercase_hex_build_ids_are_accepted() {
        let (_d, f) = files();
        f.save(&image(1), 1, &[]).unwrap();
        let upper = id(0xab).to_uppercase();
        for bad in [
            "",
            "..",
            "../x",
            "..\\x",
            &format!("../{}", id(1)),
            &format!("{}.bin", id(1)),
            &id(1)[..63],
            &format!("{}0", id(1)),
            &upper,
            &format!("{}/", id(1)),
            &format!("{}\0", id(1)),
        ] {
            assert!(f.read(bad).is_err(), "read {bad:?}");
            assert!(f.delete(bad).is_err(), "delete {bad:?}");
        }
        assert!(f.read(&id(1)).is_ok());
    }

    #[test]
    fn sixth_save_removes_the_oldest() {
        let (_d, f) = files();
        for s in 1..=5u8 {
            f.save(&image(s), s as i64 * 1000, &[]).unwrap();
        }
        assert_eq!(f.list().unwrap().len(), 5);
        f.save(&image(6), 6000, &[]).unwrap();
        let ids: Vec<String> = f.list().unwrap().into_iter().map(|x| x.build_id).collect();
        assert_eq!(ids, vec![id(6), id(5), id(4), id(3), id(2)]);
        assert_eq!(names(&f).len(), 5);
    }

    #[test]
    fn keep_is_never_removed_even_beyond_five() {
        let (_d, f) = files();
        for s in 1..=5u8 {
            f.save(&image(s), s as i64 * 1000, &[]).unwrap();
        }
        f.save(&image(6), 6000, &[id(1)]).unwrap();
        let ids: Vec<String> = f.list().unwrap().into_iter().map(|x| x.build_id).collect();
        assert_eq!(ids, vec![id(6), id(5), id(4), id(3), id(2), id(1)]);
        // Next save, still kept; the oldest unprotected goes.
        f.save(&image(7), 7000, &[id(1)]).unwrap();
        let ids: Vec<String> = f.list().unwrap().into_iter().map(|x| x.build_id).collect();
        assert_eq!(ids, vec![id(7), id(6), id(5), id(4), id(3), id(1)]);
    }

    #[test]
    fn the_new_file_counts_toward_five_and_is_never_its_own_victim() {
        let (_d, f) = files();
        for s in 1..=5u8 {
            f.save(&image(s), 10_000 + s as i64, &[]).unwrap();
        }
        // Saved with an old time: it is the oldest, but just uploaded.
        f.save(&image(9), 1, &[]).unwrap();
        assert!(f.read(&id(9)).is_ok());
    }

    #[test]
    fn saving_the_same_build_again_replaces_it_and_refreshes_the_time() {
        let (_d, f) = files();
        f.save(&image(1), 1000, &[]).unwrap();
        f.save(&image(2), 2000, &[]).unwrap();
        let again = f.save(&image(1), 3000, &[]).unwrap();
        assert_eq!(again.uploaded_ms, 3000);
        let l = f.list().unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].build_id, id(1));
        assert_eq!(names(&f).len(), 2);
    }

    #[test]
    fn no_temp_file_remains_and_leftovers_are_ignored_then_cleaned() {
        let (_d, f) = files();
        f.save(&image(1), 1000, &[]).unwrap();
        assert_eq!(names(&f), vec![format!("{}.bin", id(1))]);
        let stale = f.dir.join(".tmp-1-1");
        let fresh = f.dir.join(".tmp-2-2");
        std::fs::write(&stale, b"partial").unwrap();
        std::fs::write(&fresh, b"partial").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(2 * 3600))
            .unwrap();
        std::fs::write(f.dir.join("notes.txt"), b"x").unwrap();
        std::fs::write(f.dir.join(format!("{}.bin.tmp", id(3))), b"x").unwrap();
        assert_eq!(f.list().unwrap().len(), 1);
        f.save(&image(2), 2000, &[]).unwrap();
        assert!(!stale.exists(), "stale temp is removed");
        assert!(fresh.exists(), "a recent temp may be in use and stays");
        assert!(f.dir.join("notes.txt").exists(), "unknown files are left alone");
        assert_eq!(f.list().unwrap().len(), 2);
    }

    #[test]
    fn a_save_that_cannot_finish_leaves_the_old_file_and_no_temp() {
        let (_d, f) = files();
        f.save(&image(1), 1000, &[]).unwrap();
        // A directory at the final name makes the rename fail.
        let target = f.dir.join(format!("{}.bin", id(2)));
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("x"), b"x").unwrap();
        assert!(f.save(&image(2), 2000, &[]).is_err());
        assert!(f.dir.join(format!("{}.bin", id(1))).is_file());
        assert!(names(&f).iter().all(|n| !n.starts_with(".tmp-")));
    }

    #[test]
    fn a_corrupt_file_does_not_hide_the_others() {
        let (_d, f) = files();
        f.save(&image(1), 1000, &[]).unwrap();
        f.save(&image(2), 2000, &[]).unwrap();
        std::fs::write(f.dir.join(format!("{}.bin", id(3))), b"garbage").unwrap();
        std::fs::write(f.dir.join(format!("{}.bin", id(4))), b"").unwrap();
        // A directory with a firmware name is unreadable as a file.
        std::fs::create_dir(f.dir.join(format!("{}.bin", id(5)))).unwrap();
        let ids: Vec<String> = f.list().unwrap().into_iter().map(|x| x.build_id).collect();
        assert_eq!(ids, vec![id(2), id(1)]);
        assert!(f.read(&id(3)).is_err());
    }

    #[test]
    fn a_file_whose_content_is_another_build_is_not_listed_or_read() {
        let (_d, f) = files();
        f.save(&image(1), 1000, &[]).unwrap();
        std::fs::copy(
            f.dir.join(format!("{}.bin", id(1))),
            f.dir.join(format!("{}.bin", id(2))),
        )
        .unwrap();
        assert_eq!(f.list().unwrap().len(), 1);
        assert!(f.read(&id(2)).is_err());
    }

    #[test]
    fn a_file_that_grew_past_a_slot_is_not_read() {
        let (_d, f) = files();
        f.save(&image(1), 1000, &[]).unwrap();
        let mut big = image(1);
        big.resize(MAX_IMAGE_BYTES + 1, 0);
        std::fs::write(f.dir.join(format!("{}.bin", id(1))), big).unwrap();
        assert!(f.read(&id(1)).is_err());
        assert!(f.list().unwrap().is_empty());
    }

    #[test]
    fn delete_reports_whether_a_file_was_removed() {
        let (_d, f) = files();
        assert!(!f.delete(&id(1)).unwrap(), "no folder yet");
        f.save(&image(1), 1000, &[]).unwrap();
        assert!(!f.delete(&id(2)).unwrap());
        assert!(f.delete(&id(1)).unwrap());
        assert!(!f.delete(&id(1)).unwrap());
        assert!(f.list().unwrap().is_empty());
    }

    #[test]
    fn missing_files_are_errors_on_read() {
        let (_d, f) = files();
        assert!(f.read(&id(1)).is_err());
        f.save(&image(2), 1, &[]).unwrap();
        assert!(f.read(&id(1)).is_err());
    }

    #[test]
    fn negative_time_is_refused() {
        let (_d, f) = files();
        assert!(f.save(&image(1), -1, &[]).is_err());
        assert!(f.list().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn folder_is_private_and_files_are_0600() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, f) = files();
        f.save(&image(1), 1000, &[]).unwrap();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&f.dir), 0o700);
        assert_eq!(mode(&f.dir.join(format!("{}.bin", id(1)))), 0o600);
        // A folder made too open earlier is tightened.
        std::fs::set_permissions(&f.dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        f.save(&image(2), 2000, &[]).unwrap();
        assert_eq!(mode(&f.dir), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_never_followed() {
        use std::os::unix::fs::symlink;
        let (d, f) = files();
        f.save(&image(1), 1000, &[]).unwrap();
        let outside = d.path().join("outside.bin");
        std::fs::write(&outside, image(2)).unwrap();
        symlink(&outside, f.dir.join(format!("{}.bin", id(2)))).unwrap();
        assert_eq!(f.list().unwrap().len(), 1);
        assert!(f.read(&id(2)).is_err());
        assert!(!f.delete(&id(2)).unwrap());
        assert!(outside.exists(), "the target outside is untouched");
        // Saving over a symlink replaces the link, not what it points at.
        f.save(&image(2), 2000, &[]).unwrap();
        assert_eq!(std::fs::read(&outside).unwrap(), image(2));
        assert!(!std::fs::symlink_metadata(f.dir.join(format!("{}.bin", id(2)))).unwrap().is_symlink());
        // A stale temp that is a symlink is removed as a link, not followed.
        let victim = d.path().join("victim");
        std::fs::write(&victim, b"keep me").unwrap();
        symlink(&victim, f.dir.join(".tmp-9-9")).unwrap();
        f.save(&image(3), 3000, &[]).unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep me");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_folder_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let real = d.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = d.path().join("firmware");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let f = FirmwareFiles::new(link);
        assert!(f.save(&image(1), 1, &[]).is_err());
        assert!(f.list().is_err());
        assert!(f.read(&id(1)).is_err());
        assert!(f.delete(&id(1)).is_err());
        assert!(std::fs::read_dir(&real).unwrap().next().is_none());
    }
}
