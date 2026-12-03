//! Filesystem primitives for local state.
//!
//! One implementation for every file UroPay writes — settings and wallet state alike — so
//! the two cannot drift apart on the things that matter:
//!
//! - **Atomic write:** temporary file, `fsync`, `rename`, `fsync` of the directory. A crash
//!   leaves either the old file or the new one, never half of each.
//! - **Private permissions:** directory `0700`, file `0600`. Reading tightens a looser file;
//!   if it cannot be tightened, the call fails instead of returning the contents.
//! - **Fail closed off macOS:** the permission guarantees cannot be met, so the functions
//!   return `Unsupported` rather than quietly writing a world-readable file.
//!
//! Errors are plain [`std::io::Error`]: callers decide whether a failure is a configuration
//! problem or a state problem. A permission failure surfaces as
//! [`std::io::ErrorKind::PermissionDenied`].

use std::io;
use std::path::{Path, PathBuf};

/// Mode of the directory that holds UroPay files.
pub const DIR_MODE: u32 = 0o700;
/// Mode of a file that holds UroPay state.
pub const FILE_MODE: u32 = 0o600;

/// Creates `dir` if needed and makes it owner-only.
///
/// # Errors
///
/// Any I/O error from `create_dir_all` or from tightening permissions.
#[cfg(unix)]
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::create_dir_all(dir)?;

    let metadata = std::fs::metadata(dir)?;
    if metadata.permissions().mode() & 0o777 != DIR_MODE {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(DIR_MODE))?;
    }

    Ok(())
}

/// Stub for platforms without Unix permissions.
///
/// # Errors
///
/// Always [`io::ErrorKind::Unsupported`].
#[cfg(not(unix))]
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    let _ = dir;
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "private permissions are not supported on this platform",
    ))
}

/// Reads `path` and makes sure other users cannot read it.
///
/// # Errors
///
/// [`io::ErrorKind::PermissionDenied`] if the mode could not be tightened, plus any read error.
#[cfg(unix)]
pub fn read_private(path: &Path) -> io::Result<Vec<u8>> {
    use std::os::unix::fs::PermissionsExt as _;

    let bytes = std::fs::read(path)?;

    let metadata = std::fs::metadata(path)?;
    if metadata.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(FILE_MODE))?;
    }

    Ok(bytes)
}

/// Stub for platforms without Unix permissions.
///
/// # Errors
///
/// Always [`io::ErrorKind::Unsupported`].
#[cfg(not(unix))]
pub fn read_private(path: &Path) -> io::Result<Vec<u8>> {
    let _ = path;
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "private permissions are not supported on this platform",
    ))
}

/// Path of the temporary file placed next to `path`.
#[must_use]
pub fn temp_path(path: &Path) -> PathBuf {
    let name = path.file_name().map_or_else(
        || "uropay".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    path.with_file_name(format!(".{name}.{}.tmp", std::process::id()))
}

/// Writes `bytes` to `path` via a temporary file.
///
/// # Errors
///
/// Any I/O error from creating, writing, syncing or renaming.
#[cfg(unix)]
pub fn write_atomic_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let tmp = temp_path(path);

    // A leftover temp file can only come from a crashed run; the app is single-instance.
    match std::fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(FILE_MODE)
        .open(&tmp)?;

    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);

    std::fs::rename(&tmp, path)?;

    // Best effort: makes the rename itself durable, not only the file contents.
    if let Ok(dir) = std::fs::File::open(path.parent().unwrap_or(path)) {
        let _ = dir.sync_all();
    }

    Ok(())
}

/// Stub for platforms without Unix permissions.
///
/// # Errors
///
/// Always [`io::ErrorKind::Unsupported`].
#[cfg(not(unix))]
pub fn write_atomic_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let _ = (path, bytes);
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "private permissions are not supported on this platform",
    ))
}

/// Deletes `path`, treating "already gone" as success.
///
/// # Errors
///
/// Any I/O error other than `NotFound`.
pub fn remove_if_present(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use std::os::unix::fs::PermissionsExt as _;

    use tempfile::TempDir;

    use super::{ensure_private_dir, read_private, remove_if_present, write_atomic_private};

    fn mode_of(path: &std::path::Path) -> u32 {
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    }

    #[test]
    fn round_trip_and_private_modes() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("state").join("wallet.json");

        ensure_private_dir(path.parent().expect("parent")).expect("dir");
        write_atomic_private(&path, b"{}").expect("write");

        assert_eq!(mode_of(&path), 0o600);
        assert_eq!(mode_of(path.parent().expect("parent")), 0o700);
        assert_eq!(read_private(&path).expect("read"), b"{}");
    }

    #[test]
    fn a_loose_file_is_tightened_before_its_contents_are_returned() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("wallet.json");

        write_atomic_private(&path, b"secret-ish").expect("write");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");

        assert_eq!(read_private(&path).expect("read"), b"secret-ish");
        assert_eq!(mode_of(&path), 0o600);
    }

    #[test]
    fn temp_file_is_not_left_behind() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("wallet.json");

        write_atomic_private(&path, b"a").expect("first");
        write_atomic_private(&path, b"b").expect("second");

        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp files left: {leftovers:?}");
        assert_eq!(read_private(&path).expect("read"), b"b");
    }

    #[test]
    fn removing_a_missing_file_is_not_an_error() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("never-written.json");
        remove_if_present(&path).expect("missing is fine");
    }
}
