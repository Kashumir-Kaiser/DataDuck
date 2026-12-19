//! Internal append-only, sparse row format. All sizes are validated before allocation.
use crate::model::*;
use anyhow::{bail, ensure, Result};
use std::io::{BufRead, Read, Write};

pub const MAGIC: &[u8] = b"DDROW\x02";

// Missing reasons are metadata. Repeating their names for each blank cell
// inflated scratch usage and could push an otherwise valid row past MAX_ROW.
// Codes start at 1. Code 0 preserves unrecognized reasons as ordinary strings.
const MISSING_REASONS: &[&str] = &[
    "empty_cell",
    "whitespace_cell",
    "null_token",
    "conversion_failed",
    "uncached_formula",
    "invalid_string",
    "invalid_shared_string",
    "invalid_date",
    "excel_error",
    "invalid_boolean",
    "invalid_number",
    "unknown_cell_type",
];

#[inline]
fn put(mut n: u64, w: &mut impl Write) -> std::io::Result<()> {
    let mut out = [0u8; 10];
    let mut i = 0;
    while n >= 128 {
        out[i] = n as u8 | 128;
        i += 1;
        n >>= 7;
    }
    out[i] = n as u8;
    w.write_all(&out[..=i])
}
#[inline]
fn get(r: &mut impl Read) -> Result<u64> {
    let mut n = 0u64;
    let mut b = [0u8; 1];
    for shift in (0..=63).step_by(7) {
        r.read_exact(&mut b)?;
        ensure!(shift < 63 || b[0] <= 1, "invalid segment integer");
        n |= u64::from(b[0] & 127) << shift;
        if b[0] < 128 {
            return Ok(n);
        }
    }
    bail!("invalid segment integer")
}
pub fn append(w: &mut impl Write, r: &Row) -> Result<()> {
    put(r.number, w)?;
    put(r.line_start, w)?;
    put(r.line_end - r.line_start, w)?;
    put(((r.width as u64) << 1) | r.sparse as u64, w)?;
    put(r.cells.len() as u64, w)?;
    for c in &r.cells {
        put(((c.col as u64) << 3) | c.kind as u64, w)?;
        if c.kind == Kind::Missing {
            if let Some(code) = MISSING_REASONS.iter().position(|&reason| reason == c.value) {
                put(code as u64 + 1, w)?;
                continue;
            }
            put(0, w)?;
        }
        put(c.value.len() as u64, w)?;
        w.write_all(c.value.as_bytes())?;
    }
    Ok(())
}
pub fn replay(r: &mut impl BufRead, mut visit: impl FnMut(&mut Row) -> Result<()>) -> Result<()> {
    let mut magic = [0; 6];
    r.read_exact(&mut magic)?;
    ensure!(magic == MAGIC, "invalid segment header");
    let mut row = Row::default();
    while !r.fill_buf()?.is_empty() {
        let number = get(r)?;
        let line_start = get(r)?;
        let line_end = line_start
            .checked_add(get(r)?)
            .ok_or_else(|| anyhow::anyhow!("invalid coordinates"))?;
        let flags = get(r)?;
        let width = (flags >> 1) as usize;
        let count = get(r)? as usize;
        ensure!(
            width <= MAX_COLS && count <= width,
            "invalid segment dimensions"
        );
        row.cells.resize_with(count, || Cell {
            col: 0,
            kind: Kind::Auto,
            value: String::new(),
        });
        let mut capacity = 0;
        let mut size = 0;
        for cell in &mut row.cells {
            let tag = get(r)?;
            cell.col = usize::try_from(tag >> 3)?;
            ensure!(cell.col < width, "invalid segment column");
            cell.kind = match tag & 7 {
                0 => Kind::Auto,
                1 => Kind::Text,
                2 => Kind::Number,
                3 => Kind::Bool,
                4 => Kind::Date,
                5 => Kind::Missing,
                _ => bail!("invalid segment kind"),
            };
            if cell.kind == Kind::Missing {
                let code = usize::try_from(get(r)?)?;
                if code != 0 {
                    ensure!(code <= MISSING_REASONS.len(), "invalid missing reason");
                    MISSING_REASONS[code - 1].clone_into(&mut cell.value);
                    capacity += cell.value.capacity();
                    continue;
                }
            }
            let len = usize::try_from(get(r)?)?;
            ensure!(
                len <= MAX_CELL && len <= MAX_ROW - size,
                "invalid segment cell"
            );
            size += len;
            let available = r.fill_buf()?;
            if available.len() >= len {
                std::str::from_utf8(&available[..len])?.clone_into(&mut cell.value);
                r.consume(len);
            } else {
                let mut bytes = std::mem::take(&mut cell.value).into_bytes();
                bytes.resize(len, 0);
                r.read_exact(&mut bytes)?;
                cell.value = String::from_utf8(bytes)?;
            }
            capacity += cell.value.capacity();
        }
        row.number = number;
        row.line_start = line_start;
        row.line_end = line_end;
        row.width = width;
        row.sparse = flags & 1 == 1;
        visit(&mut row)?;
        // Values can be wide in different columns on successive rows. Keep
        // reusable allocations within one row's existing memory budget.
        if capacity > MAX_ROW {
            row.cells.clear();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{detect, SourceRule};
    use std::io::Seek;

    #[test]
    fn missing_reasons_round_trip_and_bad_codes_fail() -> Result<()> {
        let mut row = Row {
            width: MISSING_REASONS.len() + 1,
            cells: MISSING_REASONS
                .iter()
                .enumerate()
                .map(|(col, reason)| Cell {
                    col,
                    kind: Kind::Missing,
                    value: (*reason).into(),
                })
                .collect(),
            ..Row::default()
        };
        let mut data = MAGIC.to_vec();
        append(&mut data, &row)?;
        // Every known reason fits in one byte alongside a one-byte column tag.
        assert_eq!(data.len(), MAGIC.len() + 5 + 2 * MISSING_REASONS.len());
        let last_code = data.len() - 1;
        row.cells[0].value = "future_reason".into();
        append(&mut data, &row)?;
        let mut seen = 0;
        replay(&mut data.as_slice(), |r| {
            if seen == 0 {
                for (cell, &reason) in r.cells.iter().zip(MISSING_REASONS) {
                    assert_eq!(cell.kind, Kind::Missing);
                    assert_eq!(cell.value, reason);
                }
            } else {
                assert_eq!(r.cells[0].value, "future_reason");
            }
            seen += 1;
            Ok(())
        })?;
        assert_eq!(seen, 2);
        data[last_code] = 127;
        assert!(replay(&mut data.as_slice(), |_| unreachable!()).is_err());
        Ok(())
    }

    #[test]
    fn missing_metadata_does_not_reject_a_valid_near_limit_csv_row() -> Result<()> {
        let mut input = tempfile::tempfile()?;
        let field = vec![b'x'; MAX_CELL - 2];
        for _ in 0..16 {
            input.write_all(&field)?;
            input.write_all(b",")?;
        }
        input.write_all(&[b','; 15])?;
        assert_eq!(input.stream_position()?, (MAX_ROW - 1) as u64);
        input.rewind()?;
        let mut rule = SourceRule::default();
        rule.headerless = true;
        let mut data = MAGIC.to_vec();
        crate::delimited::read(input, b',', None, |event| {
            let Event::Row(row) = event else {
                panic!("legal CSV record rejected");
            };
            let layout = detect(std::slice::from_ref(&row), &rule)?;
            let clean = layout.clean(row, &rule, &mut |_| unreachable!())?.unwrap();
            append(&mut data, &clean)?;
            Ok(true)
        })?;
        let mut seen = 0;
        replay(&mut data.as_slice(), |row| {
            assert_eq!(row.width, 32);
            assert_eq!(row.cells.len(), 32);
            for c in &row.cells[..16] {
                assert_eq!(c.value.as_bytes(), field);
            }
            for c in &row.cells[16..] {
                assert_eq!(c.kind, Kind::Missing);
                assert_eq!(c.value, "empty_cell");
            }
            seen += 1;
            Ok(())
        })?;
        assert_eq!(seen, 1);
        Ok(())
    }
}
