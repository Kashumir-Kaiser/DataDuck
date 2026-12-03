//! Serialize recovery with run creation, then respect the per-run owner lock.
#[cfg(any(windows, test))]
use anyhow::{ensure, Result};
#[cfg(any(windows, test))]
use fs2::FileExt;
#[cfg(any(windows, test))]
use std::fs::OpenOptions;
use std::fs::{self, File};
use std::io;
use std::path::Path;

fn plain(path: &Path, directory: bool) -> io::Result<bool> {
    let m = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Ok(false);
        } // reparse point
    }
    Ok(if directory { m.is_dir() } else { m.is_file() })
}
#[cfg(any(windows, test))]
pub fn coordinate(root: &Path) -> Result<File> {
    fs::create_dir_all(root)?;
    ensure!(plain(root, true)?, "invalid GUI scratch root");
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
    recover_with(root, |path| fs::remove_file(path))
}

#[cfg(any(windows, test))]
fn recover_with(root: &Path, remove_temp: impl Fn(&Path) -> io::Result<()>) -> Result<()> {
    let _index = coordinate(root)?;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if name
            .to_string_lossy()
            .strip_prefix("dataduck-")
            .is_some_and(random_suffix)
        {
            // A sharing or access error in one run is retried at a later startup.
            let _ = clean_run(&entry.path(), &remove_temp);
        }
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn clean_run(path: &Path, remove_temp: &impl Fn(&Path) -> io::Result<()>) -> io::Result<()> {
    let marker = path.join(".dataduck-run");
    if !plain(path, true)? || !plain(&marker, false)? {
        return Ok(());
    }
    let owner = OpenOptions::new().read(true).write(true).open(&marker)?;
    FileExt::try_lock_exclusive(&owner)?;
    clean_owned_run(path, owner, remove_temp)
}

pub(crate) fn clean_owned_run(
    path: &Path,
    owner: File,
    remove_temp: &impl Fn(&Path) -> io::Result<()>,
) -> io::Result<()> {
    if !plain(path, true)? {
        return Ok(());
    }

    // Keep the owner marker until every recognized scratch file is gone. An
    // inaccessible file must remain eligible for the next recovery attempt.
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        if name
            .to_string_lossy()
            .strip_prefix(".tmp")
            .is_some_and(random_suffix)
        {
            let child = entry.path();
            if plain(&child, false)? {
                remove_temp(&child)?;
            }
        }
    }
    drop(owner);
    fs::remove_file(path.join(".dataduck-run"))?;
    // Unrecognized files, directories and published outputs stay in place.
    match fs::remove_dir(path) {
        Err(e) if e.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
        result => result,
    }
}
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
    fn abandoned(root: &Path, name: &str) -> io::Result<std::path::PathBuf> {
        let dir = root.join(name);
        fs::create_dir(&dir)?;
        File::create(dir.join(".dataduck-run"))?;
        File::create(dir.join(".tmp123456"))?;
        Ok(dir)
    }

    #[test]
    fn blocked_run_is_retried_while_others_are_recovered() -> Result<()> {
        let t = tempfile::tempdir()?;
        let root = t.path();
        let blocked = abandoned(root, "dataduck-Ab1234")?;
        let other = abandoned(root, "dataduck-Zz4567")?;
        let child = blocked.join(".tmp123456");
        recover_with(root, |p| {
            if p == child {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            fs::remove_file(p)
        })?;
        assert!(child.is_file() && blocked.join(".dataduck-run").is_file());
        assert!(!other.exists());
        recover(root)?;
        assert!(!blocked.exists());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn normal_teardown_with_a_held_segment_can_be_recovered() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir()?;
        let scratch = crate::resource::Scratch::new(Some(t.path()), 1024)?;
        let run = scratch.path().to_owned();
        let segment = scratch.create()?.park()?;
        let child = segment.path().to_owned();
        let held = OpenOptions::new().read(true).share_mode(1).open(&child)?;
        drop(segment);
        drop(scratch);
        assert!(child.is_file() && run.join(".dataduck-run").is_file());
        drop(held);
        recover(t.path())?;
        assert!(!run.exists());
        Ok(())
    }

    #[cfg(windows)]
    #[test]
    fn windows_sharing_violation_preserves_run_until_handle_closes() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir()?;
        let blocked = abandoned(t.path(), "dataduck-Ab1234")?;
        let other = abandoned(t.path(), "dataduck-Zz4567")?;
        let child = blocked.join(".tmp123456");
        // Allow reads but deny the FILE_SHARE_DELETE required for removal.
        let handle = OpenOptions::new().read(true).share_mode(1).open(&child)?;
        recover(t.path())?;
        assert!(blocked.join(".dataduck-run").is_file() && child.is_file());
        assert!(!other.exists());
        drop(handle);
        recover(t.path())?;
        assert!(!blocked.exists());
        Ok(())
    }
}
