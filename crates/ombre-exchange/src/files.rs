// SPDX-License-Identifier: BSD-3-Clause
//! Files and folders that nobody else on this computer can read.

use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{Result, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::Path;

/// Makes a folder and everything above it, if it does not exist.
pub fn private_folder(path: &Path) -> Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// Whether two files or folders are on the same disk, as far as this computer can tell.
pub fn on_same_disk(one: &Path, other: &Path) -> bool {
    let disk = |path: &Path| std::fs::metadata(path).map(|about| about.dev()).ok();
    disk(one).is_some() && disk(one) == disk(other)
}

/// Writes a new file. An existing one is an error.
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    // Without this, a power cut could take the name of the file away again.
    match path.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => File::open(folder)?.sync_all(),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disks_are_told_apart() {
        let (root, other) = (Path::new("/"), Path::new("/proc"));
        assert!(on_same_disk(root, root) && on_same_disk(other, other));
        assert!(!on_same_disk(root, other));
        let nowhere = Path::new("/proc/nowhere");
        assert!(!on_same_disk(root, nowhere) && !on_same_disk(nowhere, nowhere));
    }
}
