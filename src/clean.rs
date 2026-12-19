//! Optional cleaned downloads. Only discard decisions survive the preview.
use crate::dashboard::Phase;
use crate::model::{Kind, Row, MAX_COLS};
use crate::resource::{check_cancel, Parked, Scratch};
use crate::sort::Sorter;
use crate::Group;
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::io::{BufRead, BufReader, BufWriter, Write};

#[derive(Clone, Default, Serialize)]
pub(crate) struct Summary {
    pub rows: u64,
    pub cleaned: u64,
    pub duplicates: u64,
    pub empty: u64,
    pub nulls: u64,
    pub invalid: u64,
    pub trimmed: u64,
    pub ambiguous: u64,
    pub tables: usize,
    pub xlsx_error: Option<String>,
}

pub(crate) struct Plan {
    pub summary: Summary,
    tables: Vec<TablePlan>,
}

struct TablePlan {
    cleaned: u64,
    duplicates: Option<Parked>,
}

impl Summary {
    fn check_text(&mut self, value: &str, table: &str, column: usize) {
        if self.xlsx_error.is_none()
            && value.len() > 32_767
            && value.encode_utf16().nth(32_767).is_some()
        {
            self.xlsx_error = Some(format!(
                "{table}, column {} exceeds the XLSX limit of 32,767 UTF-16 units. Choose CSV.",
                column + 1
            ));
        }
    }

    fn check_sheet(&mut self, table: &str, width: usize, cleaned: u64, cells: &mut u64) {
        let rows = cleaned.saturating_add(1); // Include the header.
        *cells = cells.saturating_add(rows.saturating_mul(width as u64));
        if self.xlsx_error.is_some() {
            return;
        }
        self.xlsx_error = if width > MAX_COLS || rows > 1_048_576 {
            Some(format!(
                "{table} exceeds the XLSX limit of 1,048,576 rows or 16,384 columns. Choose CSV."
            ))
        } else if *cells > 20_000_000 {
            Some(
                "The workbook exceeds the Google Sheets limit of 20 million cells. Choose CSV."
                    .into(),
            )
        } else {
            None
        };
    }
}

// Missing cells store a reason in value. Keep them out of both the comparison
// key and the export, just like absent cells in a sparse Excel row.
fn normalize(row: &mut Row, mut summary: Option<&mut Summary>) {
    row.sparse = true;
    row.cells.retain_mut(|cell| {
        if cell.kind == Kind::Missing {
            if let Some(s) = &mut summary {
                if !matches!(
                    cell.value.as_str(),
                    "" | "empty_cell" | "whitespace_cell" | "null_token"
                ) {
                    s.invalid += 1;
                }
            }
            return false;
        }
        let value = cell.value.trim();
        let trimmed = value.len() != cell.value.len();
        let null = value.eq_ignore_ascii_case("NULL");
        if let Some(s) = &mut summary {
            s.trimmed += u64::from(trimmed);
            s.nulls += u64::from(null);
            if value.eq_ignore_ascii_case("NA")
                || value.eq_ignore_ascii_case("N/A")
                || value.eq_ignore_ascii_case("#N/A")
            {
                s.ambiguous += 1;
            }
        }
        if null || value.is_empty() {
            return false;
        }
        if trimmed {
            let start = cell.value.len() - cell.value.trim_start().len();
            cell.value.truncate(start + value.len());
            cell.value.drain(..start);
        }
        true
    });
}

fn analyze(group: &Group, scratch: &Scratch, summary: &mut Summary) -> Result<TablePlan> {
    let mut rows = Sorter::for_rows(scratch)?;
    let mut key = Vec::new();
    let mut ordinal = 0u64;
    let mut empty = 0u64;
    for part in &group.parts {
        part.replay(None, |row| {
            ordinal += 1;
            normalize(row, Some(summary));
            if row.cells.is_empty() {
                empty += 1;
                return Ok(());
            }
            // Column and byte length frame every value (including embedded
            // delimiters). An impossible column ends the row, so identical
            // rows sort together, with their first occurrence first.
            key.clear();
            for cell in &row.cells {
                summary.check_text(&cell.value, &group.name, cell.col);
                key.extend_from_slice(&(cell.col as u16).to_be_bytes());
                key.extend_from_slice(&(cell.value.len() as u32).to_be_bytes());
                key.extend_from_slice(cell.value.as_bytes());
            }
            key.extend_from_slice(&u16::MAX.to_be_bytes());
            key.extend_from_slice(&ordinal.to_be_bytes());
            rows.push(0, &key)
        })?;
    }
    ensure!(
        ordinal == group.accepted,
        "Incomplete input for {}.",
        group.name
    );
    drop(key);

    let mut previous = Vec::new();
    let mut skipped = Sorter::new(scratch)?;
    let mut duplicates = 0u64;
    let mut cleaned = 0u64;
    rows.finish(|_, key, weight| {
        ensure!(weight == 1 && key.len() > 8, "Invalid cleaning record.");
        let (values, index) = key.split_at(key.len() - 8);
        if values == previous {
            skipped.push(0, index)?;
            duplicates += 1;
        } else {
            previous.clear();
            previous.extend_from_slice(values);
            cleaned += 1;
        }
        Ok(())
    })?;
    ensure!(
        cleaned + duplicates + empty == ordinal,
        "Incomplete cleaning result."
    );
    summary.rows += ordinal;
    summary.cleaned += cleaned;
    summary.duplicates += duplicates;
    summary.empty += empty;

    // Persist only sorted duplicate ordinals. A second download can replay the
    // original segments in sequence without sorting again or holding a row set.
    let duplicates = if duplicates == 0 {
        None
    } else {
        let mut writer = BufWriter::new(scratch.create()?);
        skipped.finish(|_, index, weight| {
            ensure!(index.len() == 8 && weight == 1, "Invalid duplicate record.");
            writer.write_all(index)?;
            Ok(())
        })?;
        writer.flush()?;
        Some(writer.into_inner().map_err(|e| e.into_error())?.park()?)
    };
    Ok(TablePlan {
        cleaned,
        duplicates,
    })
}

pub(crate) fn prepare(
    groups: &[Group],
    scratch: &Scratch,
    progress: &dyn Fn(Phase),
) -> Result<Plan> {
    let mut summary = Summary {
        tables: groups.len(),
        ..Summary::default()
    };
    let mut tables = Vec::with_capacity(groups.len());
    let mut cells = 0u64;
    for (i, group) in groups.iter().enumerate() {
        check_cancel()?;
        progress(Phase::Cleaning(i + 1, groups.len()));
        let headers: Vec<String> = serde_json::from_reader(BufReader::new(group.headers.open()?))?;
        for (column, name) in headers.iter().enumerate() {
            summary.check_text(name, &group.name, column);
        }
        let width = headers.len();
        drop(headers);
        let table = analyze(group, scratch, &mut summary)?;
        summary.check_sheet(&group.name, width, table.cleaned, &mut cells);
        tables.push(table);
    }
    scratch.check()?;
    Ok(Plan { summary, tables })
}

fn read_ordinal(reader: &mut Option<impl BufRead>) -> Result<Option<u64>> {
    let Some(reader) = reader else {
        return Ok(None);
    };
    if reader.fill_buf()?.is_empty() {
        return Ok(None);
    }
    let mut bytes = [0; 8];
    reader.read_exact(&mut bytes)?;
    Ok(Some(u64::from_be_bytes(bytes)))
}

impl Plan {
    pub(crate) fn replay(
        &self,
        index: usize,
        group: &Group,
        mut visit: impl FnMut(&Row) -> Result<()>,
    ) -> Result<()> {
        let plan = self.tables.get(index).context("Unknown cleaning table.")?;
        let mut skipped = plan
            .duplicates
            .as_ref()
            .map(Parked::open)
            .transpose()?
            .map(BufReader::new);
        let mut next = read_ordinal(&mut skipped)?;
        let mut ordinal = 0u64;
        let mut written = 0u64;
        for part in &group.parts {
            part.replay(None, |row| {
                ordinal += 1;
                if next == Some(ordinal) {
                    next = read_ordinal(&mut skipped)?;
                    return Ok(());
                }
                normalize(row, None);
                if !row.cells.is_empty() {
                    visit(row)?;
                    written += 1;
                }
                Ok(())
            })?;
        }
        ensure!(
            ordinal == group.accepted && written == plan.cleaned && next.is_none(),
            "Incomplete cleaned export for {}.",
            group.name
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Cell;
    use crate::{segment, store_json, Part};
    use Kind::*;

    fn part(s: &Scratch, map: &[usize], records: &[&[(usize, &str, Kind)]]) -> Result<Part> {
        let mut file = BufWriter::new(s.create()?);
        file.write_all(segment::MAGIC)?;
        for (number, record) in records.iter().enumerate() {
            let row = Row {
                number: number as u64 + 2,
                width: map.len(),
                cells: record
                    .iter()
                    .map(|&(col, value, kind)| Cell {
                        col,
                        value: value.into(),
                        kind,
                    })
                    .collect(),
                ..Row::default()
            };
            segment::append(&mut file, &row)?;
        }
        Ok(Part {
            source: "input".into(),
            path_len: 5,
            hints: store_json(s, &(map, ()))?,
            rows: file.into_inner().map_err(|e| e.into_error())?.park()?,
        })
    }

    #[test]
    fn cleaned_rows_are_exact_stable_and_replayable_across_sources() -> Result<()> {
        let s = Scratch::new(None, 1 << 20)?;
        let groups = [
            Group {
                name: "Transactions".into(),
                headers: store_json(&s, &["ID", "Region", "Note"])?,
                parts: vec![
                    part(
                        &s,
                        &[0, 1, 2],
                        &[
                            &[
                                (0, " 001　", Auto),
                                (1, "NULL", Auto),
                                (2, "excel_error", Missing),
                            ],
                            &[
                                (0, "a,b", Text),
                                (1, "c", Auto),
                                (2, "whitespace_cell", Missing),
                            ],
                            &[
                                (0, "a", Text),
                                (1, "b,c", Auto),
                                (2, "conversion_failed", Missing),
                            ],
                            &[
                                (0, " nUlL ", Auto),
                                (1, "empty_cell", Missing),
                                (2, "null_token", Missing),
                            ],
                            &[(0, "na", Auto), (1, "N/A", Text), (2, "#N/A", Auto)],
                        ],
                    )?,
                    part(
                        &s,
                        &[2, 0, 1],
                        &[
                            &[(1, "001", Text)],
                            &[(0, "001", Text)],
                            &[(1, "a,b", Auto), (2, "c", Text)],
                            &[(0, "false", Bool), (1, "0", Number), (2, "nullifier", Text)],
                        ],
                    )?,
                ],
                accepted: 9,
            },
            Group {
                name: "Customers".into(),
                headers: store_json(&s, &["ID"])?,
                parts: vec![part(&s, &[0], &[&[(0, "001", Text)]])?],
                accepted: 1,
            },
        ];
        let plan = prepare(&groups, &s, &|_| {})?;
        let totals = &plan.summary;
        assert_eq!(
            (
                totals.tables,
                totals.rows,
                totals.cleaned,
                totals.duplicates,
                totals.empty
            ),
            (2, 10, 7, 2, 1)
        );
        assert_eq!(
            (
                totals.nulls,
                totals.invalid,
                totals.trimmed,
                totals.ambiguous
            ),
            (2, 2, 2, 3)
        );
        assert!(totals.xlsx_error.is_none());
        let sorts = crate::sort::PROFILE_SORTS.get();
        for _ in 0..2 {
            let mut output = Vec::new();
            for (i, group) in groups.iter().enumerate() {
                plan.replay(i, group, |row| {
                    assert!(row.sparse);
                    let mut values = vec![String::new(); row.width];
                    for cell in &row.cells {
                        assert_ne!(cell.kind, Missing);
                        values[cell.col] = cell.value.clone();
                    }
                    output.push((values.join("|"), row.cells[0].kind));
                    Ok(())
                })?;
            }
            assert_eq!(
                output,
                [
                    ("001||".into(), Auto),
                    ("a,b|c|".into(), Text),
                    ("a|b,c|".into(), Text),
                    ("na|N/A|#N/A".into(), Auto),
                    ("||001".into(), Text),
                    ("0|nullifier|false".into(), Number),
                    ("001".into(), Text),
                ]
            );
        }
        assert_eq!(crate::sort::PROFILE_SORTS.get(), sorts);
        // Replaying a cleanup must never change the segment used by Power BI.
        groups[0].parts[0].replay(None, |row| {
            if row.number == 2 {
                assert_eq!(row.cells[0].value, " 001　");
                assert_eq!(row.cells[1].value, "NULL");
            }
            Ok(())
        })
    }

    #[test]
    fn ordinal_order_crosses_byte_boundaries_and_blank_tables_stay_empty() -> Result<()> {
        let s = Scratch::new(None, 1 << 20)?;
        let pair = [(0, "same", Text)];
        let mut entries = vec![&pair[..]; 513];
        entries[255] = &[(0, "different", Text)];
        let groups = [
            Group {
                name: "Rows".into(),
                headers: store_json(&s, &["Data"])?,
                parts: vec![part(&s, &[0], &entries)?],
                accepted: 513,
            },
            Group {
                name: "Blank".into(),
                headers: store_json(&s, &["ID"])?,
                parts: vec![part(&s, &[0], &[&[(0, "NULL", Auto)]])?],
                accepted: 1,
            },
        ];
        let plan = prepare(&groups, &s, &|_| {})?;
        assert_eq!(plan.summary.duplicates, 511);
        assert_eq!(plan.summary.empty, 1);
        let mut numbers = Vec::new();
        plan.replay(0, &groups[0], |r| {
            numbers.push(r.number);
            Ok(())
        })?;
        assert_eq!(numbers, [2, 257]);
        plan.replay(1, &groups[1], |_| unreachable!())?;
        Ok(())
    }

    #[test]
    fn rows_can_exceed_one_cell_and_still_export_to_csv() -> Result<()> {
        let s = Scratch::new(None, 4 << 20)?;
        let large = "🦆".repeat(crate::model::MAX_CELL / 4);
        let row = [(0, large.as_str(), Text), (1, "X", Auto)];
        let group = Group {
            name: "Large".into(),
            headers: store_json(&s, &["Value", "Flag"])?,
            parts: vec![part(&s, &[0, 1], &[&row, &row])?],
            accepted: 2,
        };
        let plan = prepare(std::slice::from_ref(&group), &s, &|_| {})?;
        assert!(plan.summary.xlsx_error.as_ref().unwrap().contains("32,767"));
        assert_eq!(plan.summary.cleaned, 1);
        plan.replay(0, &group, |row| {
            assert_eq!(row.cells[0].value, large);
            Ok(())
        })
    }

    #[test]
    fn workbook_limits_include_headers_and_all_sheets() {
        let mut summary = Summary::default();
        let mut cells = 0;
        summary.check_sheet("A", 1, 1_048_575, &mut cells);
        assert!(summary.xlsx_error.is_none());
        summary.check_sheet("B", 1, 1_048_576, &mut cells);
        assert!(summary.xlsx_error.take().unwrap().contains("1,048,576"));
        cells = 0;
        for name in ["A", "B"] {
            summary.check_sheet(name, 10, 999_999, &mut cells);
        }
        assert!(summary.xlsx_error.is_none());
        summary.check_sheet("Headers only", 1, 0, &mut cells);
        assert!(summary.xlsx_error.take().unwrap().contains("20 million"));
        let mut value = "🦆".repeat(16_383);
        value.push('x');
        summary.check_text(&value, "A", 0);
        assert!(summary.xlsx_error.is_none());
        value.push('y');
        summary.check_text(&value, "A", 0);
        assert!(summary.xlsx_error.is_some());
    }
}
