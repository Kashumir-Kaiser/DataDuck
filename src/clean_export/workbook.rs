//! Stream SpreadsheetML into the staged file. Inline strings avoid an in-memory
//! dictionary of all exported values and never evaluate user text as formulas.
use crate::clean::Plan;
use crate::dashboard::Phase;
use crate::model::Kind;
use crate::{resource, Group};
use anyhow::{Context, Result};
use quick_xml::escape::partial_escape;
use std::io::{self, BufReader, BufWriter, Seek, Write};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

const SHEET_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PACKAGE_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml";

pub(super) fn write<W: Write + Seek>(
    target: W,
    groups: &[Group],
    plan: &Plan,
    progress: &dyn Fn(Phase),
) -> Result<()> {
    resource::check_cancel()?;
    let mut zip = ZipWriter::new(target);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(3));
    zip.start_file("[Content_Types].xml", options)?;
    write!(
        zip,
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
        <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
        <Default Extension="xml" ContentType="application/xml"/>
        <Override PartName="/xl/workbook.xml" ContentType="{MIME}.sheet.main+xml"/>
        <Override PartName="/xl/styles.xml" ContentType="{MIME}.styles+xml"/>"#
    )?;
    for n in 1..=groups.len() {
        write!(
            zip,
            r#"<Override PartName="/xl/worksheets/sheet{n}.xml" ContentType="{MIME}.worksheet+xml"/>"#
        )?;
    }
    zip.write_all(b"</Types>")?;
    zip.start_file("_rels/.rels", options)?;
    write!(
        zip,
        r#"<Relationships xmlns="{PACKAGE_NS}">
        <Relationship Id="book" Type="{REL_NS}/officeDocument" Target="xl/workbook.xml"/>
        </Relationships>"#
    )?;
    zip.start_file("xl/_rels/workbook.xml.rels", options)?;
    write!(
        zip,
        r#"<Relationships xmlns="{PACKAGE_NS}">
        <Relationship Id="styles" Type="{REL_NS}/styles" Target="styles.xml"/>"#
    )?;
    for n in 1..=groups.len() {
        write!(
            zip,
            r#"<Relationship Id="s{n}" Type="{REL_NS}/worksheet" Target="worksheets/sheet{n}.xml"/>"#
        )?;
    }
    zip.write_all(b"</Relationships>")?;
    zip.start_file("xl/workbook.xml", options)?;
    write!(
        zip,
        r#"<workbook xmlns="{SHEET_NS}" xmlns:r="{REL_NS}">
        <bookViews><workbookView/></bookViews><sheets>"#
    )?;
    for n in 1..=groups.len() {
        write!(
            zip,
            r#"<sheet name="Table {n}" sheetId="{n}" r:id="s{n}"/>"#
        )?;
    }
    zip.write_all(b"</sheets></workbook>")?;
    zip.start_file("xl/styles.xml", options)?;
    write!(
        zip,
        r#"<styleSheet xmlns="{SHEET_NS}">
        <fonts count="2">
          <font><sz val="11"/><name val="Calibri"/></font>
          <font><b/><color rgb="FFFFFFFF"/><sz val="11"/><name val="Calibri"/></font>
        </fonts>
        <fills count="3">
          <fill><patternFill patternType="none"/></fill>
          <fill><patternFill patternType="gray125"/></fill>
          <fill><patternFill patternType="solid"><fgColor rgb="FF215546"/><bgColor indexed="64"/></patternFill></fill>
        </fills>
        <borders count="1"><border/></borders>
        <cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>
        <cellXfs count="2">
          <xf xfId="0" numFmtId="0" fontId="0" fillId="0" borderId="0"/>
          <xf xfId="0" numFmtId="0" fontId="1" fillId="2" borderId="0" applyFont="1" applyFill="1"/>
        </cellXfs>
        <cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles>
        </styleSheet>"#
    )?;

    for (index, group) in groups.iter().enumerate() {
        let n = index + 1;
        progress(Phase::WritingClean(n, groups.len()));
        resource::check_cancel()?;
        zip.start_file(format!("xl/worksheets/sheet{n}.xml"), options)?;
        let mut out = BufWriter::with_capacity(128 << 10, &mut zip);
        worksheet(&mut out, index, group, plan)
            .with_context(|| format!("Cannot write Table {n} as XLSX. Try CSV instead."))?;
    }
    resource::check_cancel()?;
    zip.finish()?.flush()?;
    Ok(())
}

fn worksheet(out: &mut impl Write, index: usize, group: &Group, plan: &Plan) -> Result<()> {
    let headers: Vec<String> = serde_json::from_reader(BufReader::new(group.headers.open()?))?;
    let columns: Vec<_> = (0..headers.len()).map(column).collect();
    let last = columns.last().context("missing worksheet columns")?;
    write!(
        out,
        r#"<worksheet xmlns="{SHEET_NS}">
        <sheetViews><sheetView workbookViewId="0">
          <pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/>
        </sheetView></sheetViews>
        <sheetFormatPr defaultRowHeight="15" defaultColWidth="18"/>
        <sheetData><row r="1" ht="23" customHeight="1">"#
    )?;
    for (col, header) in columns.iter().zip(headers) {
        write!(out, r#"<c r="{col}1" s="1""#)?;
        inline_string(out, &header)?;
    }
    out.write_all(b"</row>")?;

    let mut number = 1u64;
    plan.replay(index, group, |row| {
        number += 1;
        write!(out, r#"<row r="{number}">"#)?;
        for cell in &row.cells {
            let col = &columns[cell.col];
            write!(out, r#"<c r="{col}{number}""#)?;
            let value = cell.value.as_str();
            if matches!(cell.kind, Kind::Number | Kind::Auto) && plain_number(value) {
                write!(out, "><v>{value}</v></c>")?;
            } else if matches!(cell.kind, Kind::Bool | Kind::Auto)
                && (value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false"))
            {
                let bit = u8::from(value.eq_ignore_ascii_case("true"));
                write!(out, r#" t="b"><v>{bit}</v></c>"#)?;
            } else {
                inline_string(out, value)?;
            }
        }
        out.write_all(b"</row>")?;
        Ok(())
    })?;
    write!(
        out,
        r#"</sheetData><autoFilter ref="A1:{last}{number}"/></worksheet>"#
    )?;
    out.flush()?;
    Ok(())
}

fn column(mut index: usize) -> String {
    let mut label = String::with_capacity(3);
    loop {
        label.insert(0, char::from(b'A' + (index % 26) as u8));
        if index < 26 {
            return label;
        }
        index = index / 26 - 1;
    }
}

// Keep padded IDs, leading plus signs, scientific notation and values
// beyond Excel's 15-digit precision as written.
fn plain_number(value: &str) -> bool {
    let s = value.strip_prefix('-').unwrap_or(value);
    let (integer, fraction) = s.split_once('.').unwrap_or((s, ""));
    !integer.is_empty()
        && !s.ends_with('.')
        && (integer.len() == 1 || !integer.starts_with('0'))
        && integer.len() + fraction.len() <= 15
        && integer
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
}

fn escape_control(ch: char) -> bool {
    matches!(ch, '\0'..='\x08' | '\x0b'..='\x1f' | '\u{fffe}' | '\u{ffff}')
}

fn inline_string(out: &mut impl Write, text: &str) -> io::Result<()> {
    out.write_all(br#" t="inlineStr"><is><t xml:space="preserve">"#)?;
    // SpreadsheetML ST_Xstring uses _xNNNN_ for XML-forbidden controls.
    // Protect literal escape sequences, and preserve CR through XML parsing.
    let escaped = partial_escape(text);
    let bytes = escaped.as_bytes();
    let mut start = 0;
    for (i, ch) in escaped.char_indices() {
        // Encoding a following control can supply the closing underscore too.
        let literal = ch == '_'
            && bytes[i..]
                .get(..6)
                .is_some_and(|s| s[1] == b'x' && s[2..].iter().all(u8::is_ascii_hexdigit))
            && escaped[i + 6..]
                .chars()
                .next()
                .is_some_and(|c| c == '_' || escape_control(c));
        if literal || escape_control(ch) {
            out.write_all(&bytes[start..i])?;
            write!(out, "_x{:04X}_", ch as u32)?;
            start = i + ch.len_utf8();
        }
    }
    out.write_all(&bytes[start..])?;
    out.write_all(b"</t></is></c>")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Event;
    use std::fs::File;
    use std::io::Read;

    #[test]
    fn coordinates_and_lossless_numeric_boundary() {
        assert_eq!(
            [0, 25, 26, 701, 702, 16_383].map(column),
            ["A", "Z", "AA", "ZZ", "AAA", "XFD"]
        );
        for s in ["0", "-0.1", "123456789012345", "12.34"] {
            assert!(plain_number(s), "{s}");
        }
        for s in [
            "1.234567890123456",
            "1234567890123456",
            "-001",
            "+44",
            "1E10",
            "1.",
            "1.2.3",
            "-1+1",
            "0</v>",
        ] {
            assert!(!plain_number(s), "{s}");
        }
    }

    #[test]
    fn workbook_round_trips_sparse_rows_text_and_escaped_controls() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let scratch = resource::Scratch::new(Some(folder.path()), 16 << 20)?;
        let first = folder.path().join("a.csv");
        let second = folder.path().join("b.csv");
        let special = "🦆 & <test>\u{01}_x0041_ / _x0042\r\nend";
        std::fs::write(
            &first,
            format!(
                "=Header,ID,Long,Notes,Flag,Empty,Formula,Amount\n\
             @name,0002,1234567890123456,\"{special}\",TRUE,NULL,=1+1,-3.25\n"
            ),
        )?;
        std::fs::write(&second, "Other\nNULL\n")?;
        let inputs = crate::discover(&[first, second], false, scratch.path())?;
        let data = crate::ingest(
            inputs,
            &crate::Config::default(),
            &scratch,
            true,
            &mut None,
            &|_| {},
        )?;
        let plan = crate::clean::prepare(&data.groups, &scratch, &|_| {})?;
        let path = folder.path().join("cleaned.xlsx");
        write(File::create(&path)?, &data.groups, &plan, &|_| {})?;

        let mut book = crate::xlsx::Workbook::open(&path, &scratch)?;
        assert_eq!(
            book.sheets()
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            ["Table 1", "Table 2"]
        );
        let mut rows = Vec::new();
        for sheet in 0..2 {
            book.read(sheet, |e| {
                match e {
                    Event::Row(r) => rows.push(r),
                    Event::Issue(i) => panic!("unexpected XLSX issue {i:?}"),
                }
                Ok(true)
            })?;
        }
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].cells[0].value, "=Header");
        assert_eq!(rows[2].cells[0].value, "Other");
        assert_eq!(
            rows[1]
                .cells
                .iter()
                .map(|c| (c.col, c.kind, c.value.as_str()))
                .collect::<Vec<_>>(),
            [
                (0, Kind::Text, "@name"),
                (1, Kind::Text, "0002"),
                (2, Kind::Text, "1234567890123456"),
                (3, Kind::Text, special),
                (4, Kind::Bool, "true"),
                (6, Kind::Text, "=1+1"),
                (7, Kind::Number, "-3.25"),
            ]
        );
        let mut zip = zip::ZipArchive::new(File::open(&path)?)?;
        let mut xml = String::new();
        zip.by_name("xl/worksheets/sheet1.xml")?
            .read_to_string(&mut xml)?;
        assert!(!xml.contains("<f>"));
        assert!(xml.contains(r#"state="frozen""#));
        assert!(xml.contains(r#"<autoFilter ref="A1:H2"/>"#));
        Ok(())
    }
}
