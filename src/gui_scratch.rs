//! Serialize recovery with run creation, then respect the per-run owner lock.
use anyhow::{ensure, Result};
use fs2::FileExt;
use std::fs::{self, File, OpenOptions};
use std::path::Path;

fn plain(path: &Path, directory: bool) -> bool {
    let Ok(m) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return false;
        } // reparse point
    }
    if directory {
        m.is_dir()
    } else {
        m.is_file()
    }
}
pub fn coordinate(root: &Path) -> Result<File> {
    fs::create_dir_all(root)?;
    ensure!(plain(root, true), "invalid GUI scratch root");
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join(".session-index"))?;
    FileExt::lock_exclusive(&lock)?;
    Ok(lock)
}
#[cfg(any(windows, test))]
pub fn recover(root: &Path) -> Result<()> {
    let _index = coordinate(root)?;
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        let name = path.file_name().unwrap().to_string_lossy();
        if !name.strip_prefix("dataduck-").is_some_and(random_suffix) || !plain(&path, true) {
            continue;
        }
        let marker = path.join(".dataduck-run");
        if !plain(&marker, false) {
            continue;
        }
        let Ok(owner) = OpenOptions::new().read(true).write(true).open(&marker) else {
            continue;
        };
        if FileExt::try_lock_exclusive(&owner).is_err() {
            continue;
        }
        // ScratchFile uses tempfile's .tmpXXXXXX names. Never recursively remove
        // directories, published outputs or unrecognized content.
        for item in fs::read_dir(&path)? {
            let child = item?.path();
            let temp = child.file_name().unwrap().to_string_lossy();
            if temp.strip_prefix(".tmp").is_some_and(random_suffix) && plain(&child, false) {
                fs::remove_file(child)?;
            }
        }
        drop(owner);
        fs::remove_file(marker)?;
        match fs::remove_dir(path) {
            Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => (),
            result => result?,
        }
    }
    Ok(())
}
#[cfg(any(windows, test))]
fn random_suffix(s: &str) -> bool {
    s.len() == 6 && s.bytes().all(|c| c.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovery_preserves_active_runs_unknown_files_and_publications() -> Result<()> {
        let t = tempfile::tempdir()?;
        let root = t.path();
        let active = crate::resource::Scratch::new(Some(root), 100)?;
        let old = root.join("dataduck-Ab1234");
        fs::create_dir(&old)?;
        File::create(old.join(".dataduck-run"))?;
        File::create(old.join(".tmp123456"))?;
        File::create(old.join("prices.html"))?;
        fs::create_dir(old.join("PricesBI"))?;
        recover(root)?;
        assert!(active.path().join(".dataduck-run").is_file());
        assert!(old.join("prices.html").is_file() && old.join("PricesBI").is_dir());
        assert!(!old.join(".tmp123456").exists());
        Ok(())
    }
}
