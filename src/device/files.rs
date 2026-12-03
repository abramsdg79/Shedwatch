//! Firmware images kept as files, one per build, named `<build_id>.bin`, in a
//! private folder. Everything read back is re-inspected: it must be a plain
//! file, within one slot, with a valid header whose ELF SHA-256 is the build
//! ID in its name. That catches swapped, hand-placed and header-damaged files,
//! but it does not hash the body, so a truncated or corrupted body with an
//! intact header still passes here. The device's signature and hash checks on
//! upload are the backstop for that.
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
use serde::Serialize;

use super::image::{Chip, ImageError, MAX_IMAGE_BYTES, inspect};
use super::proto::is_hex64;

/// Newest files of each chip kept after a save (plus any in `keep`).
const KEEP_NEWEST: usize = 5;
/// A temporary file untouched this long is a leftover and is removed.
const STALE_TEMP: Duration = Duration::from_secs(3600);
const TEMP_PREFIX: &str = ".tmp-";
/// Temporary file names tried before giving up on name collisions.
const TEMP_ATTEMPTS: usize = 8;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FirmwareFile {
    pub build_id: String,
    pub version: String,
    pub chip: Chip,
    pub size: u64,
    /// The file's modified time, in ms since the Unix epoch.
    pub uploaded_ms: i64,
}

/// Why a save was refused; nothing was stored. An error from
/// [`FirmwareFiles::save`] that isn't one of these is an I/O failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SaveRefused {
    #[error(transparent)]
    Invalid(#[from] ImageError),
    #[error("firmware {0} is in use by an update and cannot be replaced with different bytes")]
    InUse(String),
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
            chip: info.chip,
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

    /// Flushes the folder's entries (a rename or removal) to disk. On Windows
    /// folders cannot be opened for this, so it does nothing there.
    fn sync_dir(&self) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            std::fs::File::open(&self.dir)?.sync_all()
        }
        #[cfg(not(unix))]
        {
            Ok(())
        }
    }

    /// Writes `bytes` to a new private temporary file in the folder, sets its
    /// modified time and returns its path.
    fn write_temp(&self, bytes: &[u8], mtime: SystemTime) -> anyhow::Result<PathBuf> {
        self.write_temp_with(bytes, mtime, &mut || {
            format!("{TEMP_PREFIX}{}-{}", std::process::id(), TEMP_COUNTER.fetch_add(1, Ordering::Relaxed))
        })
    }

    /// `write_temp` with the names supplied. A name already taken is skipped
    /// (that file is not ours and is never touched), up to `TEMP_ATTEMPTS`
    /// names; only a file this call created is ever removed.
    fn write_temp_with(
        &self,
        bytes: &[u8],
        mtime: SystemTime,
        next_name: &mut dyn FnMut() -> String,
    ) -> anyhow::Result<PathBuf> {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        for _ in 0..TEMP_ATTEMPTS {
            let path = self.dir.join(next_name());
            let mut f = match o.open(&path) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e).context("creating a temporary firmware file"),
            };
            // From here the file is ours.
            let result = (|| -> anyhow::Result<()> {
                f.write_all(bytes)?;
                f.set_modified(mtime)?;
                f.sync_all()?;
                Ok(())
            })();
            return match result {
                Ok(()) => Ok(path),
                Err(e) => {
                    drop(f);
                    let _ = std::fs::remove_file(&path);
                    Err(e)
                }
            };
        }
        bail!("no free temporary file name")
    }

    /// The bytes of a plain file within one slot, or `None` if it is missing,
    /// not a plain file, too big or unreadable.
    fn plain_file_bytes(path: &std::path::Path) -> Option<Vec<u8>> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        if !meta.is_file() || meta.len() > MAX_IMAGE_BYTES as u64 {
            return None;
        }
        std::fs::read(path).ok()
    }

    /// Whether anything at all is at `path`; unknown counts as present.
    fn is_present(path: &std::path::Path) -> bool {
        !matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    }

    /// Checks and stores an image under its build ID, replacing a file of the
    /// same build, then removes all but the newest five of each chip. Files named in `keep`
    /// (and the one just saved) are never removed, so more than five can remain,
    /// and a file in `keep` is only ever "replaced" by identical bytes (an
    /// update may be reading it); anything else is an error. A build in `keep`
    /// with no file at all is simply saved. A build not in
    /// `keep` can be replaced by different bytes. The file's modified time is
    /// set to `now_ms`.
    pub fn save(&self, bytes: &[u8], now_ms: i64, keep: &[String]) -> anyhow::Result<FirmwareFile> {
        let info = inspect(bytes).map_err(SaveRefused::from)?;
        if now_ms < 0 {
            bail!("time before 1970");
        }
        let mtime = UNIX_EPOCH + Duration::from_millis(now_ms as u64);
        let _g = self.guard();
        self.ensure_dir()?;
        self.clean_temps();
        let dest = self.dir.join(file_name(&info.build_id));
        if keep.contains(&info.build_id)
            && Self::is_present(&dest)
            && Self::plain_file_bytes(&dest).as_deref() != Some(bytes)
        {
            return Err(SaveRefused::InUse(info.build_id).into());
        }
        let temp = self.write_temp(bytes, mtime)?;
        if let Err(e) = std::fs::rename(&temp, &dest) {
            let _ = std::fs::remove_file(&temp);
            return Err(e).context("storing the firmware file");
        }
        self.sync_dir().context("flushing the firmware folder")?;
        let saved = FirmwareFile {
            build_id: info.build_id,
            version: info.version,
            chip: info.chip,
            size: bytes.len() as u64,
            uploaded_ms: now_ms,
        };
        let mut pruned = false;
        let stored = self.list_unlocked()?;
        for chip in Chip::ALL {
            for old in stored.iter().filter(|f| f.chip == chip).skip(KEEP_NEWEST) {
                if old.build_id != saved.build_id && !keep.contains(&old.build_id) {
                    pruned |= std::fs::remove_file(self.dir.join(file_name(&old.build_id))).is_ok();
                }
            }
        }
        if pruned {
            // The new file is already safe; a failed flush here only delays a removal.
            let _ = self.sync_dir();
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
                let _ = self.sync_dir();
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
            FirmwareFile { build_id: id(1), version: "0.1.0".into(), chip: Chip::Esp32, size: 300, uploaded_ms: 5_000 }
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

    fn s3(seed: u8) -> Vec<u8> {
        let mut b = image(seed);
        b[12] = 9;
        b
    }

    fn ids(f: &FirmwareFiles, chip: Chip) -> Vec<String> {
        f.list().unwrap().into_iter().filter(|x| x.chip == chip).map(|x| x.build_id).collect()
    }

    #[test]
    fn the_newest_five_are_kept_for_each_chip() {
        let (_d, f) = files();
        for s in 1..=5u8 {
            f.save(&image(s), s as i64 * 1000, &[]).unwrap();
        }
        for s in 11..=16u8 {
            assert_eq!(f.save(&s3(s), s as i64 * 1000, &[]).unwrap().chip, Chip::Esp32S3);
        }
        assert_eq!(ids(&f, Chip::Esp32S3), vec![id(16), id(15), id(14), id(13), id(12)]);
        assert_eq!(ids(&f, Chip::Esp32), vec![id(5), id(4), id(3), id(2), id(1)]);
        // A kept file counts, but is never removed.
        f.save(&s3(17), 17_000, &[id(12)]).unwrap();
        f.save(&s3(18), 18_000, &[id(12)]).unwrap();
        assert_eq!(ids(&f, Chip::Esp32S3), vec![id(18), id(17), id(16), id(15), id(14), id(12)]);
        assert_eq!(ids(&f, Chip::Esp32).len(), 5);
        // No longer kept: gone at the next save, whichever chip that is for.
        f.save(&image(6), 19_000, &[]).unwrap();
        assert_eq!(ids(&f, Chip::Esp32S3), vec![id(18), id(17), id(16), id(15), id(14)]);
        assert_eq!(ids(&f, Chip::Esp32), vec![id(6), id(5), id(4), id(3), id(2)]);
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

    /// The same build as `image(seed)` with a different body (bytes after the header).
    fn image_variant(seed: u8) -> Vec<u8> {
        let mut b = image(seed);
        b.extend_from_slice(b"different body");
        b
    }

    #[test]
    fn a_kept_file_is_never_replaced_with_different_bytes() {
        let (_d, f) = files();
        let first = f.save(&image(1), 1000, &[]).unwrap();
        let err = f.save(&image_variant(1), 2000, &[id(1)]).unwrap_err();
        assert!(err.to_string().contains("in use"), "{err}");
        assert_eq!(f.read(&id(1)).unwrap(), image(1));
        assert_eq!(f.list().unwrap(), vec![first]);
        assert_eq!(names(&f), vec![format!("{}.bin", id(1))], "no temp file left");
    }

    #[test]
    fn a_kept_file_may_be_saved_again_with_identical_bytes() {
        let (_d, f) = files();
        f.save(&image(1), 1000, &[]).unwrap();
        let again = f.save(&image(1), 2000, &[id(1)]).unwrap();
        assert_eq!(again.uploaded_ms, 2000);
        assert_eq!(f.read(&id(1)).unwrap(), image(1));
    }

    #[test]
    fn a_build_not_in_keep_may_be_replaced_with_different_bytes() {
        let (_d, f) = files();
        f.save(&image(1), 1000, &[]).unwrap();
        // Another build in keep does not protect this one.
        let again = f.save(&image_variant(1), 2000, &[id(2)]).unwrap();
        assert_eq!(again.size, image_variant(1).len() as u64);
        assert_eq!(f.read(&id(1)).unwrap(), image_variant(1));
    }

    #[test]
    fn a_kept_file_that_cannot_be_compared_is_not_replaced() {
        let (_d, f) = files();
        f.save(&image(1), 1000, &[]).unwrap();
        std::fs::write(f.dir.join(format!("{}.bin", id(1))), b"damaged").unwrap();
        assert!(f.save(&image(1), 2000, &[id(1)]).is_err());
        assert_eq!(std::fs::read(f.dir.join(format!("{}.bin", id(1)))).unwrap(), b"damaged");
        // Not kept: it can be repaired.
        assert!(f.save(&image(1), 3000, &[]).is_ok());
        assert_eq!(f.read(&id(1)).unwrap(), image(1));
    }

    #[test]
    fn a_kept_build_whose_file_is_missing_can_be_saved() {
        let (_d, f) = files();
        // No folder yet.
        f.save(&image(1), 1000, &[id(1)]).unwrap();
        assert_eq!(f.read(&id(1)).unwrap(), image(1));
        // Folder present, file gone; any bytes of that build will do.
        assert!(f.delete(&id(1)).unwrap());
        let again = f.save(&image_variant(1), 2000, &[id(1)]).unwrap();
        assert_eq!(again.uploaded_ms, 2000);
        assert_eq!(f.read(&id(1)).unwrap(), image_variant(1));
        // Present again, so protected again.
        assert!(f.save(&image(1), 3000, &[id(1)]).is_err());
    }

    #[test]
    fn temp_name_collisions_are_retried_and_the_other_file_is_left_alone() {
        let (_d, f) = files();
        std::fs::create_dir_all(&f.dir).unwrap();
        std::fs::write(f.dir.join(".tmp-a"), b"not ours 1").unwrap();
        std::fs::write(f.dir.join(".tmp-b"), b"not ours 2").unwrap();
        let mut names_it = [".tmp-a", ".tmp-b", ".tmp-c"].into_iter();
        let path = f
            .write_temp_with(b"payload", UNIX_EPOCH, &mut || names_it.next().unwrap().to_string())
            .unwrap();
        assert_eq!(path, f.dir.join(".tmp-c"));
        assert_eq!(std::fs::read(&path).unwrap(), b"payload");
        assert_eq!(std::fs::read(f.dir.join(".tmp-a")).unwrap(), b"not ours 1");
        assert_eq!(std::fs::read(f.dir.join(".tmp-b")).unwrap(), b"not ours 2");
    }

    #[test]
    fn temp_name_retries_are_bounded_and_nothing_foreign_is_removed() {
        let (_d, f) = files();
        std::fs::create_dir_all(&f.dir).unwrap();
        std::fs::write(f.dir.join(".tmp-a"), b"not ours").unwrap();
        let mut calls = 0;
        let r = f.write_temp_with(b"payload", UNIX_EPOCH, &mut || {
            calls += 1;
            ".tmp-a".to_string()
        });
        assert!(r.is_err());
        assert_eq!(calls, TEMP_ATTEMPTS);
        assert_eq!(std::fs::read(f.dir.join(".tmp-a")).unwrap(), b"not ours");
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
    }

    #[cfg(unix)]
    #[test]
    fn a_stale_temp_symlink_is_removed_as_a_link_not_followed() {
        use std::os::unix::fs::symlink;
        let (d, f) = files();
        f.save(&image(1), 1000, &[]).unwrap();
        let victim = d.path().join("victim");
        std::fs::write(&victim, b"keep me").unwrap();
        // The victim is fresh; only the link itself is made old.
        let link = f.dir.join(".tmp-9-9");
        symlink(&victim, &link).unwrap();
        let st = std::process::Command::new("touch")
            .args(["-h", "-d", "2 hours ago"])
            .arg(&link)
            .status()
            .unwrap();
        assert!(st.success());
        let age = std::fs::symlink_metadata(&link).unwrap().modified().unwrap().elapsed().unwrap();
        assert!(age >= STALE_TEMP, "the link must itself be stale for this test to mean anything");
        // A fresh link is left alone.
        let fresh = f.dir.join(".tmp-9-8");
        symlink(&victim, &fresh).unwrap();
        f.save(&image(3), 3000, &[]).unwrap();
        assert!(std::fs::symlink_metadata(&link).is_err(), "the stale link is gone");
        assert!(std::fs::symlink_metadata(&fresh).is_ok(), "a fresh link stays");
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep me", "the target is untouched");
    }

    #[cfg(unix)]
    #[test]
    fn sync_dir_works_on_the_folder_and_fails_on_a_missing_one() {
        let (_d, f) = files();
        f.save(&image(1), 1000, &[]).unwrap();
        f.sync_dir().unwrap();
        let gone = FirmwareFiles::new(f.dir.join("nope"));
        assert!(gone.sync_dir().is_err());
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
