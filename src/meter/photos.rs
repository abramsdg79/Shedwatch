//! Meter and voucher photos: JPEG files named `<32 lowercase hex>.jpg` in one
//! folder (`<db dir>/meter-photos`, mode 0700), each file mode 0600.
//!
//! Only names that pass `valid_name` are ever joined to the folder, so no name
//! from a request can reach outside it.

use std::io::Write;
use std::path::Path;
use std::time::{Duration, SystemTime};

use anyhow::Context;

use crate::meter::PHOTO_MAX_BYTES;

/// An unattached photo older than this is removed by `sweep`.
pub const UNATTACHED_MAX_AGE: Duration = Duration::from_secs(24 * 3600);
/// No upload while this many unattached photos are waiting.
pub const UNATTACHED_MAX: usize = 20;

/// Why a photo was not saved.
#[derive(Debug, PartialEq, thiserror::Error)]
pub enum PhotoRefused {
    #[error("the photo must be a JPEG")]
    NotJpeg,
    #[error("the photo is larger than 3 MB")]
    TooLarge,
}

/// `^[0-9a-f]{32}\.jpg$`
pub fn valid_name(name: &str) -> bool {
    name.strip_suffix(".jpg")
        .is_some_and(|stem| stem.len() == 32 && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// Creates the folder (mode 0700) if it is missing, and resets its mode if it
/// is not 0700. An error if it is a symlink or not a folder.
pub fn ensure_dir(dir: &Path) -> anyhow::Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => anyhow::bail!("{} is not a plain folder", dir.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut b = std::fs::DirBuilder::new();
            b.recursive(true);
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
            b.create(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        Err(e) => return Err(e).with_context(|| format!("checking {}", dir.display())),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(dir)?.permissions().mode() & 0o777 != 0o700 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                .with_context(|| format!("securing {}", dir.display()))?;
        }
    }
    Ok(())
}

/// Saves a JPEG under a new random name and returns the name. A refusal is a
/// `PhotoRefused` in the error.
pub fn save(dir: &Path, bytes: &[u8]) -> anyhow::Result<String> {
    if bytes.len() > PHOTO_MAX_BYTES {
        return Err(PhotoRefused::TooLarge.into());
    }
    if !bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Err(PhotoRefused::NotJpeg.into());
    }
    ensure_dir(dir)?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    // 16 random bytes: a clash is all but impossible, but never overwrite.
    for _ in 0..3 {
        let name = format!("{}.jpg", &crate::auth::new_token()[..32]);
        let path = dir.join(&name);
        let mut f = match o.open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).context("creating a photo file"),
        };
        let written = f.write_all(bytes).and_then(|()| f.sync_all());
        if let Err(e) = written {
            drop(f);
            let _ = std::fs::remove_file(&path);
            return Err(e).context("writing a photo file");
        }
        return Ok(name);
    }
    anyhow::bail!("no free photo name")
}

/// The photo's bytes; `None` for an invalid name or no such plain file.
pub fn read(dir: &Path, name: &str) -> anyhow::Result<Option<Vec<u8>>> {
    if !exists(dir, name)? {
        return Ok(None);
    }
    match std::fs::read(dir.join(name)) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading photo {name}")),
    }
}

/// Whether the name is valid and names a plain file (not a symlink) in `dir`.
pub fn exists(dir: &Path, name: &str) -> anyhow::Result<bool> {
    if !valid_name(name) {
        return Ok(false);
    }
    match std::fs::symlink_metadata(dir.join(name)) {
        Ok(m) => Ok(m.is_file()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| format!("checking photo {name}")),
    }
}

/// Removes the photo; an invalid name or a missing file is ignored, and any
/// other failure is only logged.
pub fn remove(dir: &Path, name: &str) {
    if !valid_name(name) {
        return;
    }
    match std::fs::remove_file(dir.join(name)) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!(photo = name, "removing a meter photo failed: {e}"),
    }
}

/// Removes the photos no row refers to (`referenced` says) that were last
/// modified more than `max_age` before `now`, and returns how many
/// unreferenced photos remain. Only valid names of plain files are looked at;
/// a missing folder has none.
pub fn sweep(
    dir: &Path,
    max_age: Duration,
    now: SystemTime,
    referenced: impl Fn(&str) -> anyhow::Result<bool>,
) -> anyhow::Result<usize> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e).with_context(|| format!("listing {}", dir.display())),
    };
    let mut waiting = 0;
    for f in rd {
        let f = f?;
        let Some(name) = f.file_name().to_str().map(str::to_owned) else { continue };
        if !valid_name(&name) {
            continue;
        }
        let meta = std::fs::symlink_metadata(f.path())?;
        if !meta.is_file() || referenced(&name)? {
            continue;
        }
        // A time in the future (clock change) counts as fresh.
        let age = now.duration_since(meta.modified()?).unwrap_or_default();
        if age > max_age {
            remove(dir, &name);
            tracing::info!(photo = name, "unattached meter photo removed");
        } else {
            waiting += 1;
        }
    }
    Ok(waiting)
}

#[cfg(test)]
mod tests {
    use super::*;

    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3];

    #[test]
    fn valid_names_only() {
        assert!(valid_name(&format!("{}.jpg", "0123456789abcdef".repeat(2))));
        for bad in [
            "",
            ".jpg",
            "../x",
            &format!("{}.jpg", "0123456789ABCDEF".repeat(2)),
            &format!("{}.jpg", "a".repeat(31)),
            &format!("{}.jpg", "a".repeat(33)),
            &format!("{}.png", "a".repeat(32)),
            &format!("{}.jpg/", "a".repeat(32)),
            &format!("../{}.jpg", "a".repeat(29)),
        ] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn save_read_remove() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("meter-photos");
        let name = save(&dir, JPEG).unwrap();
        assert!(valid_name(&name), "{name}");
        assert_ne!(save(&dir, JPEG).unwrap(), name);
        assert_eq!(read(&dir, &name).unwrap().unwrap(), JPEG);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir), 0o700);
            assert_eq!(mode(&dir.join(&name)), 0o600);
        }
        remove(&dir, &name);
        assert!(read(&dir, &name).unwrap().is_none());
        remove(&dir, &name);
    }

    #[test]
    fn refuses_non_jpeg_and_too_large() {
        let t = tempfile::tempdir().unwrap();
        let refused = |b: &[u8]| save(t.path(), b).unwrap_err().downcast::<PhotoRefused>().unwrap();
        assert_eq!(refused(b"\x89PNG\r\n\x1a\n"), PhotoRefused::NotJpeg);
        assert_eq!(refused(&[]), PhotoRefused::NotJpeg);
        let mut big = JPEG.to_vec();
        big.resize(PHOTO_MAX_BYTES + 1, 0);
        assert_eq!(refused(&big), PhotoRefused::TooLarge);
        big.truncate(PHOTO_MAX_BYTES);
        assert!(save(t.path(), &big).is_ok());
    }

    #[test]
    #[cfg(unix)]
    fn symlinks_are_not_photos() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("secret"), b"x").unwrap();
        let name = format!("{}.jpg", "a".repeat(32));
        std::os::unix::fs::symlink(t.path().join("secret"), t.path().join(&name)).unwrap();
        assert!(read(t.path(), &name).unwrap().is_none());
    }

    #[test]
    fn sweep_removes_old_unreferenced_only() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path();
        let old = save(dir, JPEG).unwrap();
        let old_kept = save(dir, JPEG).unwrap();
        let fresh = save(dir, JPEG).unwrap();
        let now = SystemTime::now();
        let two_days_ago = now - Duration::from_secs(48 * 3600);
        for n in [&old, &old_kept] {
            std::fs::File::options().write(true).open(dir.join(n)).unwrap().set_modified(two_days_ago).unwrap();
        }
        // Not ours: never touched.
        std::fs::write(dir.join("other.jpg"), b"x").unwrap();
        std::fs::File::options().write(true).open(dir.join("other.jpg")).unwrap().set_modified(two_days_ago).unwrap();
        let waiting = sweep(dir, UNATTACHED_MAX_AGE, now, |n| Ok(n == old_kept)).unwrap();
        assert_eq!(waiting, 1);
        assert!(!dir.join(&old).exists());
        assert!(dir.join(&old_kept).exists() && dir.join(&fresh).exists() && dir.join("other.jpg").exists());
        assert_eq!(sweep(&dir.join("missing"), UNATTACHED_MAX_AGE, now, |_| Ok(false)).unwrap(), 0);
        assert!(sweep(dir, UNATTACHED_MAX_AGE, now, |_| anyhow::bail!("db")).is_err());
    }
}
