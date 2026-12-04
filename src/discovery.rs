//! Deterministic, handle-bounded local file discovery.
use super::{basename, supported};
use anyhow::{ensure, Context, Result};
use std::collections::{btree_map::Entry, BTreeMap};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Clone)]
pub struct Input {
    pub path: PathBuf,
    pub label: String,
}

// Covers the identity index, owned paths, sorting and the final list.
pub(crate) const MANIFEST_BUDGET: usize = 48 << 20;
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum FileId {
    Native(u64, u128),
    #[cfg(windows)]
    CanonicalPath(std::sync::Arc<Path>),
}

#[cfg(unix)]
fn file_id(path: &Path) -> Result<FileId> {
    Ok(metadata_id(std::fs::metadata(path)?))
}

#[cfg(unix)]
fn metadata_id(info: std::fs::Metadata) -> FileId {
    use std::os::unix::fs::MetadataExt;
    FileId::Native(info.dev(), u128::from(info.ino()))
}

#[cfg(unix)]
pub(crate) fn opened_file_id(file: &std::fs::File) -> Result<FileId> {
    Ok(metadata_id(file.metadata()?))
}

#[cfg(windows)]
fn file_id(path: &Path) -> Result<FileId> {
    use std::os::windows::fs::OpenOptionsExt;
    // Discovery only needs metadata access.
    let file = std::fs::OpenOptions::new().access_mode(0).open(path)?;
    opened_file_id(&file)
}

#[cfg(windows)]
pub(crate) fn opened_file_id(file: &std::fs::File) -> Result<FileId> {
    use std::mem::{size_of, MaybeUninit};
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        GetFinalPathNameByHandleW, BY_HANDLE_FILE_INFORMATION, FILE_ID_INFO,
    };
    let handle = file.as_raw_handle();
    let mut info = MaybeUninit::<FILE_ID_INFO>::uninit();
    // Both queries fully initialize their output on success.
    unsafe {
        if GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            info.as_mut_ptr().cast(),
            size_of::<FILE_ID_INFO>() as u32,
        ) != 0
        {
            let info = info.assume_init();
            let id = u128::from_le_bytes(info.FileId.Identifier);
            if id != 0 {
                return Ok(FileId::Native(info.VolumeSerialNumber, id));
            }
        }
        let mut legacy = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        if GetFileInformationByHandle(handle, legacy.as_mut_ptr()) != 0 {
            let info = legacy.assume_init();
            let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
            if index != 0 {
                return Ok(FileId::Native(
                    u64::from(info.dwVolumeSerialNumber),
                    u128::from(index),
                ));
            }
        }
    }
    // Some filesystems supply no file ID. Resolve the existing canonical-path
    // fallback from this handle too, so a rename cannot redirect the lookup.
    let mut buffer = vec![0u16; 260];
    loop {
        let length = unsafe {
            GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), buffer.len() as u32, 0)
        };
        if length == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        if (length as usize) < buffer.len() {
            let path = std::ffi::OsString::from_wide(&buffer[..length as usize]);
            return Ok(FileId::CanonicalPath(PathBuf::from(path).into()));
        }
        buffer.resize(length as usize, 0);
    }
}

fn cost(input: &Input) -> usize {
    384usize.saturating_add(
        input
            .path
            .capacity()
            .saturating_add(input.label.capacity())
            .saturating_mul(3),
    )
}

fn check_budget(used: usize) -> Result<()> {
    ensure!(
        used <= MANIFEST_BUDGET,
        "input path manifest exceeds its 48 MiB budget; select fewer files per run"
    );
    Ok(())
}

fn insert(
    files: &mut BTreeMap<FileId, Input>,
    used: &mut usize,
    path: &Path,
    label: String,
) -> Result<()> {
    if basename(path).starts_with("~$") {
        return Ok(());
    }
    let id = file_id(path).with_context(|| format!("identify input {}", path.display()))?;
    let candidate = Input {
        path: path.into(),
        label,
    };
    let entry = files.entry(id);
    let previous = match &entry {
        Entry::Occupied(old) => {
            if (&old.get().path, &old.get().label) <= (&candidate.path, &candidate.label) {
                return Ok(());
            }
            cost(old.get())
        }
        Entry::Vacant(_) => 0,
    };
    let next = used
        .saturating_sub(previous)
        .saturating_add(cost(&candidate));
    check_budget(next)?;
    *used = next;
    match entry {
        Entry::Occupied(mut old) => {
            old.insert(candidate);
        }
        Entry::Vacant(slot) => {
            slot.insert(candidate);
        }
    }
    Ok(())
}

fn sorted_labels(mut files: Vec<Input>) -> Result<Vec<Input>> {
    files.sort_unstable_by(|a, b| a.label.cmp(&b.label).then(a.path.cmp(&b.path)));
    if !files.windows(2).any(|w| w[0].label == w[1].label) {
        return Ok(files);
    }

    // Preserve recipe and audit labels for unique inputs. Only colliding groups
    // need a common root, independent of any unrelated selected paths.
    let mut occupied: std::collections::BTreeSet<String> = files
        .chunk_by(|a, b| a.label == b.label)
        .filter(|group| group.len() == 1)
        .map(|group| group[0].label.clone())
        .collect();
    let mut index = 0;
    for group in files.chunk_by_mut(|a, b| a.label == b.label) {
        if group.len() == 1 {
            continue;
        }
        let mut root = group[0].path.parent();
        for input in group.iter().skip(1) {
            while let Some(parent) = root {
                if input.path.starts_with(parent) {
                    break;
                }
                root = parent.parent();
            }
        }
        let root = root.map(Path::to_owned);
        let mut group_labels = std::collections::BTreeSet::new();
        for input in group {
            index += 1;
            let mut label = match &root {
                Some(root) => input
                    .path
                    .strip_prefix(root)?
                    .to_string_lossy()
                    .replace('\\', "/"),
                None => format!("[input-{index:05}]/{}", input.label),
            };
            ensure!(
                group_labels.insert(label.clone()),
                "input file names collide when represented as Unicode; use distinct file names"
            );
            while !occupied.insert(label.clone()) {
                label = format!("[input-{index:05}]/{label}");
            }
            input.label = label;
        }
    }
    files.sort_unstable_by(|a, b| a.label.cmp(&b.label).then(a.path.cmp(&b.path)));
    ensure!(
        !files.windows(2).any(|w| w[0].label == w[1].label),
        "input file names collide when represented as Unicode; use distinct file names"
    );
    Ok(files)
}

/// An Explorer selection spans multiple picks. Resolve new paths incrementally.
/// Labels relative to a common root are finalized
/// in memory when the caller requests the inputs for a build.
#[cfg(any(windows, test))]
#[derive(Default)]
pub(crate) struct SelectionManifest {
    files: BTreeMap<FileId, Input>,
    by_name: BTreeMap<(std::ffi::OsString, PathBuf), FileId>,
    used: usize,
    ambiguous_paths: usize,
}

#[cfg(any(windows, test))]
impl SelectionManifest {
    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn first_files(&self) -> impl Iterator<Item = &Input> {
        self.by_name.values().map(|id| &self.files[id])
    }

    pub fn inputs(&self) -> Result<Vec<Input>> {
        sorted_labels(self.files.values().cloned().collect())
    }

    fn key(path: &Path) -> (std::ffi::OsString, PathBuf) {
        (path.file_name().unwrap_or_default().to_owned(), path.into())
    }

    // Lossy Unicode conversion (or a literal backslash on Unix) can map two
    // different paths to the same audit label. Ordinary Windows paths cannot.
    fn ambiguous(path: &Path) -> usize {
        usize::from(
            path.to_str().is_none()
                || (cfg!(unix) && path.as_os_str().as_encoded_bytes().contains(&b'\\')),
        )
    }

    fn replace(&mut self, id: &FileId, input: Option<Input>) -> Option<Input> {
        let previous = self.files.remove(id);
        if let Some(old) = &previous {
            self.by_name.remove(&Self::key(&old.path));
            self.used -= cost(old);
            self.ambiguous_paths -= Self::ambiguous(&old.path);
        }
        if let Some(input) = input {
            self.used += cost(&input);
            self.ambiguous_paths += Self::ambiguous(&input.path);
            self.by_name.insert(Self::key(&input.path), id.clone());
            self.files.insert(id.clone(), input);
        }
        previous
    }

    fn add_path(&mut self, picked: &Path, undo: &mut Vec<(FileId, Option<Input>)>) -> Result<()> {
        let path = picked
            .canonicalize()
            .with_context(|| format!("open input {}", picked.display()))?;
        ensure!(path.is_file(), "An input file is no longer available.");
        let label = basename(&path);
        ensure!(
            supported(&path) && !label.starts_with("~$"),
            "unsupported input {} (use XLSX, CSV or TSV)",
            picked.display()
        );
        let id = file_id(&path).with_context(|| format!("identify input {}", picked.display()))?;
        // A selected path may now refer to a replacement file. Remove its
        // stale identity even if the replacement already has a selected alias.
        if let Some(stale) = self
            .by_name
            .get(&Self::key(&path))
            .filter(|old| **old != id)
            .cloned()
        {
            let old = self.replace(&stale, None);
            undo.push((stale, old));
        }
        // A second name for the same file can be a hard link or a rename.
        // Keep the smaller name only while it still identifies this file.
        if let Some(old) = self.files.get(&id) {
            if old.path == path || (old.path < path && file_id(&old.path).is_ok_and(|v| v == id)) {
                return Ok(());
            }
        }
        let old = self.replace(&id, Some(Input { path, label }));
        undo.push((id, old));
        check_budget(self.used)
    }

    pub fn add(&mut self, picked: &[PathBuf]) -> Result<()> {
        let mut undo = Vec::new();
        let result = picked
            .iter()
            .try_for_each(|path| self.add_path(path, &mut undo))
            .and_then(|()| {
                if self.ambiguous_paths != 0 && !undo.is_empty() {
                    self.inputs()?;
                }
                Ok(())
            });
        if result.is_err() {
            for (id, old) in undo.into_iter().rev() {
                self.replace(&id, old);
            }
        }
        result
    }
}

pub fn discover(args: &[PathBuf], recursive: bool, scratch: &Path) -> Result<Vec<Input>> {
    let scratch = scratch
        .canonicalize()
        .unwrap_or_else(|_| scratch.to_owned());
    let mut files = BTreeMap::new();
    let mut used = 0;
    for arg in args {
        let real = arg
            .canonicalize()
            .with_context(|| format!("open input {}", arg.display()))?;
        if real.is_file() {
            ensure!(
                supported(&real),
                "unsupported input {} (use XLSX, CSV or TSV)",
                arg.display()
            );
            insert(&mut files, &mut used, &real, basename(&real))?;
            continue;
        }
        ensure!(
            real.is_dir(),
            "input is not a regular file or directory: {}",
            arg.display()
        );
        let walk = WalkDir::new(&real)
            .max_depth(if recursive { usize::MAX } else { 1 })
            .into_iter()
            .filter_entry(|e| {
                !e.file_type().is_dir()
                    || (e.path() != scratch && !e.path().join(".dataduck-export").exists())
            });
        for entry in walk {
            let entry = entry?;
            if entry.file_type().is_file() && supported(entry.path()) {
                let label = entry
                    .path()
                    .strip_prefix(&real)?
                    .to_string_lossy()
                    .replace('\\', "/");
                insert(&mut files, &mut used, entry.path(), label)?;
            }
        }
    }
    ensure!(!files.is_empty(), "no XLSX, CSV or TSV input files found");
    sorted_labels(files.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn repeated_paths_hard_links_and_directories_only_count_once() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        for name in ["a", "b", "scratch", "clean"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        fs::write(root.join("a/data.csv"), "a,n\nA,1").unwrap();
        fs::write(root.join("b/data.csv"), "a,n\nB,2").unwrap();
        fs::hard_link(root.join("a/data.csv"), root.join("alias.csv")).unwrap();
        fs::write(root.join("~$ignored.xlsx"), "").unwrap();
        fs::write(root.join("clean/.dataduck-export"), "").unwrap();
        fs::write(root.join("clean/export.csv"), "").unwrap();
        fs::write(root.join("scratch/temp.csv"), "").unwrap();
        let mut args = vec![
            root.to_owned(),
            root.join("alias.csv"),
            root.join("a/data.csv"),
            root.join("b/data.csv"),
        ];
        let load = |args: &[PathBuf]| {
            discover(args, true, &root.join("scratch"))
                .unwrap()
                .into_iter()
                .map(|f| f.label)
                .collect::<Vec<_>>()
        };
        let expected = load(&args);
        assert_eq!(expected.len(), 2);
        assert!(expected[0] != expected[1]);
        assert!(!expected.iter().any(|label| Path::new(label).is_absolute()));
        args.reverse();
        assert_eq!(load(&args), expected);
        let same_name = load(&[root.join("b/data.csv"), root.join("a/data.csv")]);
        assert_eq!(same_name, ["a/data.csv", "b/data.csv"]);
    }

    #[test]
    fn discovers_thousands_of_files_without_keeping_open_handles() {
        let t = tempfile::tempdir().unwrap();
        for i in 0..2000 {
            fs::File::create(t.path().join(format!("{i:04}.csv"))).unwrap();
        }
        let inputs = discover(&[t.path().into()], false, &t.path().join("scratch")).unwrap();
        assert_eq!(inputs.len(), 2000);
        assert_eq!(inputs[0].label, "0000.csv");
        assert_eq!(inputs[1999].label, "1999.csv");
    }

    #[test]
    fn successive_picks_only_resolve_new_files() -> Result<()> {
        let t = tempfile::tempdir()?;
        let mut selection = SelectionManifest::default();
        for i in (0..1000).rev() {
            let file = t.path().join(format!("{i:04}.csv"));
            fs::File::create(&file)?;
            selection.add(std::slice::from_ref(&file))?;
            // Keep the underlying identity alive but make the old path unreadable.
            fs::rename(&file, file.with_extension("moved"))?;
        }
        assert_eq!(selection.len(), 1000);
        let preview: Vec<_> = selection
            .first_files()
            .take(3)
            .map(|i| i.label.as_str())
            .collect();
        assert_eq!(preview, ["0000.csv", "0001.csv", "0002.csv"]);
        assert_eq!(selection.inputs()?.last().unwrap().label, "0999.csv");
        Ok(())
    }

    #[test]
    fn selection_merges_aliases_and_rolls_back_rejected_batches() -> Result<()> {
        let t = tempfile::tempdir()?;
        let first = t.path().join("a.csv");
        let alias = t.path().join("z.csv");
        let extra = t.path().join("extra.csv");
        fs::File::create(&first)?;
        fs::hard_link(&first, &alias)?;
        fs::File::create(&extra)?;
        let mut selection = SelectionManifest::default();
        selection.add(std::slice::from_ref(&alias))?;
        let before = selection.used;
        assert!(selection
            .add(&[first.clone(), extra.clone(), t.path().join("missing.csv")])
            .is_err());
        assert_eq!(selection.len(), 1);
        assert_eq!(selection.first_files().next().unwrap().label, "z.csv");
        assert_eq!(selection.used, before);

        selection.add(&[alias.clone(), first.clone(), extra])?;
        assert_eq!(selection.len(), 2);
        assert_eq!(selection.first_files().next().unwrap().label, "a.csv");
        // Re-selecting a path now occupied by a different file updates its identity.
        fs::rename(&first, t.path().join("old.csv"))?;
        fs::File::create(&first)?;
        selection.add(&[first, alias])?;
        assert_eq!(selection.len(), 3);

        // Exercise rollback at the quota boundary without a 48 MiB fixture.
        selection.used = MANIFEST_BUDGET;
        let over = t.path().join("over.csv");
        fs::File::create(&over)?;
        assert!(selection
            .add(&[over])
            .unwrap_err()
            .to_string()
            .contains("48 MiB"));
        assert_eq!(selection.used, MANIFEST_BUDGET);
        assert_eq!(selection.len(), 3);
        Ok(())
    }

    #[test]
    fn adding_a_renamed_selection_uses_the_new_path() -> Result<()> {
        let t = tempfile::tempdir()?;
        for replace_old in [false, true] {
            let old = t.path().join(format!("a-{replace_old}.csv"));
            let new = t.path().join(format!("z-{replace_old}.csv"));
            fs::write(&old, "selected")?;
            let mut selection = SelectionManifest::default();
            selection.add(std::slice::from_ref(&old))?;
            fs::rename(&old, &new)?;
            if replace_old {
                fs::write(&old, "different file")?;
            }
            selection.add(std::slice::from_ref(&new))?;
            assert_eq!(selection.len(), 1);
            assert_eq!(selection.inputs()?[0].path, new.canonicalize()?);
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn colliding_lossy_labels_leave_the_original_selection() -> Result<()> {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let t = tempfile::tempdir()?;
        let first = t.path().join(OsStr::from_bytes(b"\xff.csv"));
        let second = t.path().join(OsStr::from_bytes(b"\xfe.csv"));
        fs::File::create(&first)?;
        fs::File::create(&second)?;
        let mut selection = SelectionManifest::default();
        selection.add(std::slice::from_ref(&first))?;
        assert!(selection.add(&[second]).is_err());
        assert_eq!(selection.inputs()?[0].path, first.canonicalize()?);
        assert_eq!(selection.len(), 1);
        Ok(())
    }
}
