use std::fs;
use std::path::{Path, PathBuf};

use super::unpack::first_bytes;

/// Every file below a folder, those near its top first. Links are listed, not
/// followed; folders that cannot be read are left out.
pub fn list(root: &Path) -> Vec<PathBuf> {
    let (mut folders, mut files) = (vec![root.to_path_buf()], Vec::new());
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if is_folder {
                folders.push(path);
            } else if !path.is_dir() {
                files.push(path);
            }
        }
    }
    files.sort_by_cached_key(|path| (path.components().count(), path.as_os_str().to_owned()));
    files
}

/// Its name below `root`.
pub fn name(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

pub fn size(path: &Path) -> u64 {
    path.symlink_metadata().map_or(0, |about| about.len())
}

/// How a file of its own starts, nothing for links and devices.
pub fn head(path: &Path) -> Vec<u8> {
    if path.symlink_metadata().is_ok_and(|about| about.is_file()) {
        first_bytes(path, 4).unwrap_or_default()
    } else {
        Vec::new()
    }
}
