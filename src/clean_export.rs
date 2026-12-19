//! Publish downloads beside the dashboard. A failed or cancelled save leaves
//! the preview reusable and never replaces a previous export.
mod workbook;

use crate::clean::Plan;
use crate::dashboard::Phase;
use crate::{naming, rename_new, resource, write_csv, Group, VolumeWriter};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Format {
    Csv,
    Xlsx,
}

fn output<'a>(file: &'a mut File, dir: &Path) -> VolumeWriter<&'a mut File> {
    VolumeWriter {
        inner: file,
        dir: dir.to_owned(),
        until: 0,
    }
}

fn csv_table(
    file: &mut File,
    dir: &Path,
    group: &Group,
    index: usize,
    plan: &Plan,
    progress: &dyn Fn(Phase),
) -> Result<()> {
    progress(Phase::WritingClean(index + 1, plan.summary.tables));
    let headers: Vec<String> = serde_json::from_reader(BufReader::new(group.headers.open()?))?;
    let mut writer = csv::WriterBuilder::new()
        .buffer_capacity(256 << 10)
        .terminator(csv::Terminator::CRLF)
        .from_writer(output(file, dir));
    writer.write_record(&headers)?;
    drop(headers);
    plan.replay(index, group, |row| write_csv(&mut writer, row))?;
    writer.flush()?;
    Ok(())
}

// A ZIP member's final compressed length is backfilled in its header. Limit
// actual file offsets, rather than counting these rewrites twice.
struct WorkbookFile<'a> {
    writer: VolumeWriter<&'a mut File>,
    position: u64,
}

impl Seek for WorkbookFile<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.position = self.writer.inner.seek(pos)?;
        Ok(self.position)
    }
}

impl Write for WorkbookFile<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.position.saturating_add(buf.len() as u64) > 100_000_000 {
            return Err(io::Error::other(
                "The workbook exceeds the 100 MB Google Sheets limit. Choose CSV.",
            ));
        }
        let len = self.writer.write(buf)?;
        self.position += len as u64;
        Ok(len)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

pub(crate) fn save(
    dir: &Path,
    name: &str,
    format: Format,
    groups: &[Group],
    plan: &Plan,
    progress: &dyn Fn(Phase),
) -> Result<PathBuf> {
    let suffix = match format {
        Format::Csv if groups.len() > 1 => "",
        Format::Csv => ".csv",
        Format::Xlsx => {
            if let Some(reason) = &plan.summary.xlsx_error {
                anyhow::bail!("{reason}");
            }
            ".xlsx"
        }
    };
    ensure!(
        naming::valid_component(name, suffix.len()),
        "Enter a valid Windows name for the cleaned export."
    );
    let dest = dir.join(format!("{name}{suffix}"));
    resource::check_cancel()?;
    naming::check_available(&dest)?;
    if suffix.is_empty() {
        let stage = tempfile::Builder::new()
            .prefix(".dataduck-export-")
            .tempdir_in(dir)?;
        // Directory discovery skips prior CSV export folders.
        File::create(stage.path().join(".dataduck-export"))?;
        for (i, group) in groups.iter().enumerate() {
            resource::check_cancel()?;
            let mut file = File::create(stage.path().join(format!("table-{:04}.csv", i + 1)))?;
            csv_table(&mut file, dir, group, i, plan, progress)?;
            file.sync_all()?;
        }
        resource::check_cancel()?;
        rename_new(stage.path(), &dest).context("Cannot publish cleaned CSV folder")?;
        let _ = stage.keep();
    } else {
        let mut stage = NamedTempFile::new_in(dir)?;
        match format {
            Format::Csv => csv_table(stage.as_file_mut(), dir, &groups[0], 0, plan, progress)?,
            Format::Xlsx => {
                let file = WorkbookFile {
                    writer: output(stage.as_file_mut(), dir),
                    position: 0,
                };
                let mut writer = BufWriter::with_capacity(256 << 10, file);
                workbook::write(&mut writer, groups, plan, progress)?;
                writer.flush()?;
            }
        }
        stage.as_file().sync_all()?;
        resource::check_cancel()?;
        stage
            .persist_noclobber(&dest)
            .context("Cannot publish cleaned file")?;
    }
    Ok(dest)
}
