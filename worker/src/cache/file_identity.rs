//! Identities are captured from open descriptors, never from a path lookup.
use std::fs::{File, Metadata, OpenOptions};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileIdentity {
    device: u64,
    inode: u64,
    size: u64,
    changed: (i64, i64),
}

impl FileIdentity {
    pub fn of(file: &File) -> std::io::Result<Self> {
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(std::io::Error::other("not a regular file"));
        }
        Ok(Self::from_metadata(&metadata))
    }

    pub(crate) fn from_metadata(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.len(),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

/// Source data may use Kubernetes projected-volume symlinks. The identity belongs
/// to the opened target, so retargeting the projection invalidates remembered data.
pub fn open(path: &Path) -> std::io::Result<(File, FileIdentity)> {
    open_with_flags(path, rustix::fs::OFlags::NONBLOCK)
}

/// Native entries retain the audited loader's no-symlink boundary.
pub fn open_nofollow(path: &Path) -> std::io::Result<(File, FileIdentity)> {
    open_with_flags(
        path,
        rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOFOLLOW,
    )
}

fn open_with_flags(
    path: &Path,
    flags: rustix::fs::OFlags,
) -> std::io::Result<(File, FileIdentity)> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)?;
    let identity = FileIdentity::of(&file)?;
    Ok((file, identity))
}
