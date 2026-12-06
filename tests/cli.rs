//! Exercise the real executable, its published artifacts, and its failure boundaries.
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;
use zip::write::SimpleFileOptions;

fn command(work: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_dataduck"));
    cmd.current_dir(work);
    cmd
}

fn cli(work: &Path, args: &[&str], exit: i32) -> Output {
    let out = command(work).args(args).output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(exit),
        "args {args:?}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn report(path: &Path) -> Value {
    let html = fs::read_to_string(path).unwrap();
    let (_, body) = html
        .split_once(r#"id="report-data">"#)
        .expect("report data");
    let (data, _) = body.split_once("</script>").unwrap();
    let mut manifest: Value = serde_json::from_str(data).unwrap();
    for table in manifest["tables"].as_array_mut().unwrap() {
        if let Some(id) = table["profile_id"].as_str() {
            let marker = format!(r#"id="{id}">"#);
            let section = html
                .split_once(&marker)
                .unwrap()
                .1
                .split_once("</script>")
                .unwrap()
                .0;
            table["profile"] = serde_json::from_str(section).unwrap();
        }
    }
    manifest
}

fn analytical_profiles(doc: &Value) -> Vec<&Value> {
    doc["tables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| &t["profile"])
        .collect()
}

fn column<'a>(profile: &'a Value, name: &str) -> &'a Value {
    profile["columns"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == name)
        .expect("column in published report")
}

const PKG: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const DOC: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const SHEET: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

fn write_workbook(path: &Path, damage_second_sheet: bool) {
    workbook(path, damage_second_sheet, None);
}

fn workbook(path: &Path, damage_second_sheet: bool, custom_sheet: Option<&str>) {
    let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
    let mut part = |name: &str, xml: &str| {
        zip.start_file(
            name,
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(xml.as_bytes()).unwrap();
    };
    part(
        "[Content_Types].xml",
        r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/s1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/worksheets/s2.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/></Types>"#,
    );
    part(
        "_rels/.rels",
        &format!(
            r#"<Relationships xmlns="{PKG}"><Relationship Id="book" Type="{DOC}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
        ),
    );
    part(
        "xl/workbook.xml",
        &format!(
            r#"<workbook xmlns="{SHEET}" xmlns:r="{DOC}"><sheets><sheet name="Orders" sheetId="1" r:id="first"/><sheet name="Aux" sheetId="2" r:id="second"/></sheets></workbook>"#
        ),
    );
    part(
        "xl/_rels/workbook.xml.rels",
        &format!(
            r#"<Relationships xmlns="{PKG}"><Relationship Id="first" Type="{DOC}/worksheet" Target="worksheets/s1.xml"/><Relationship Id="second" Type="{DOC}/worksheet" Target="worksheets/s2.xml"/><Relationship Id="strings" Type="{DOC}/sharedStrings" Target="sharedStrings.xml"/><Relationship Id="styles" Type="{DOC}/styles" Target="styles.xml"/></Relationships>"#
        ),
    );
    part(
        "xl/sharedStrings.xml",
        &format!(
            r#"<sst xmlns="{SHEET}" count="3" uniqueCount="3"><si><t>ID</t></si><si><t>Region</t></si><si><r><t>We</t></r><r><t>st</t></r></si></sst>"#
        ),
    );
    part(
        "xl/worksheets/s1.xml",
        &format!(
            r#"<worksheet xmlns="{SHEET}"><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>0007</t></is></c><c r="B2" t="s"><v>2</v></c></row></sheetData></worksheet>"#
        ),
    );
    let mut second = format!(
        r#"<worksheet xmlns="{SHEET}"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Quantity</t></is></c></row><row r="2"><c r="A2"><v>91</v></c></row>"#
    );
    if !damage_second_sheet {
        second.push_str("</sheetData></worksheet>");
    }
    part(
        "xl/styles.xml",
        r#"<styleSheet><numFmts><numFmt numFmtId="164" formatCode="yyyy-mm-dd;@"/><numFmt numFmtId="165" formatCode="yyyy&quot;;&quot;mm-dd"/><numFmt numFmtId="166" formatCode="0.00;[Red](0.00);0"/></numFmts><cellXfs><xf numFmtId="0"/><xf numFmtId="164"/><xf numFmtId="165"/><xf numFmtId="166"/></cellXfs></styleSheet>"#,
    );
    part("xl/worksheets/s2.xml", custom_sheet.unwrap_or(&second));
    zip.finish().unwrap();
}

#[test]
fn local_workbook_and_reordered_csv_group_and_publish_exact_profiles_and_cleaned_records() {
    let temp = tempdir().unwrap();
    let w = temp.path();
    write_workbook(&w.join("a.xlsx"), false);
    fs::write(w.join("b.csv"), "Region,ID\nEast,0008\nWest,0009\n,0007\n").unwrap();
    cli(
        w,
        &[
            "build",
            "b.csv",
            "a.xlsx",
            "-o",
            "one.html",
            "--clean-dir",
            "clean",
        ],
        0,
    );
    cli(w, &["build", "a.xlsx", "b.csv", "-o", "two.html"], 0);
    let (first, second) = (report(&w.join("one.html")), report(&w.join("two.html")));
    assert_eq!(
        analytical_profiles(&first),
        analytical_profiles(&second),
        "argument order changed the profile or sample"
    );
    let tables = first["tables"].as_array().unwrap();
    assert_eq!(tables.len(), 2);
    let table = tables.iter().find(|t| t["rows"] == 4).unwrap();
    assert!(w
        .join("clean")
        .join(table["clean_file"].as_str().unwrap())
        .is_file());
    let id = column(&table["profile"], "ID");
    assert_eq!(id["kind"], "text");
    assert_eq!(id["distinct"], 3);
    assert_eq!(id["top"][0], json!({"value":"0007","count":2}));
    let region = column(&table["profile"], "Region");
    assert_eq!(region["valid"], 3);
    assert_eq!(region["missing"], 1);
    assert_eq!(region["missing_reasons"]["empty_cell"], 1);
    assert_eq!(region["distinct"], 2);
    assert_eq!(region["other"], 0);
    assert_eq!(
        region["top"],
        json!([{"value":"West","count":2},{"value":"East","count":1}])
    );
    let quantity_table = tables.iter().find(|t| t["rows"] == 1).unwrap();
    let quantity = column(&quantity_table["profile"], "Quantity");
    assert_eq!(quantity["bins"][0]["count"], 1);
    let mut exported = Vec::new();
    for entry in fs::read_dir(w.join("clean")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|v| v.to_str()) == Some("csv") {
            let mut csv = csv::Reader::from_path(path).unwrap();
            if csv.headers().unwrap().get(0) == Some("ID") {
                for record in csv.records() {
                    exported.push(
                        record
                            .unwrap()
                            .iter()
                            .map(str::to_owned)
                            .collect::<Vec<_>>(),
                    );
                }
            }
        }
    }
    assert_eq!(
        json!(exported),
        json!([
            ["0007", "West"],
            ["0008", "East"],
            ["0009", "West"],
            ["0007", ""]
        ])
    );
    // Re-importing this directory must not ingest DataDuck's own exported CSVs.
    cli(w, &["build", ".", "--recursive", "-o", "three.html"], 0);
    assert_eq!(
        analytical_profiles(&report(&w.join("three.html"))),
        analytical_profiles(&first)
    );
}

#[test]
fn partial_dashboard_drops_corrupt_sources_and_quarantines_known_rows() {
    let t = tempdir().unwrap();
    let w = t.path();
    write_workbook(&w.join("damaged.xlsx"), true);
    fs::write(w.join("broken.csv"), "ID,Region\nBAD,Poison\n1,\"truncated").unwrap();
    fs::write(
        w.join("valid.csv"),
        b"ID,Region\nabc,West\n\xff,x\nxyz,East\n",
    )
    .unwrap();
    cli(
        w,
        &[
            "build",
            ".",
            "-o",
            "report.html",
            "--issues",
            "audit.ndjson",
        ],
        2,
    );
    let result = report(&w.join("report.html"));
    let tables = result["tables"].as_array().unwrap();
    assert_eq!(tables.len(), 1, "{tables:?}");
    assert_eq!(tables[0]["rows"], 3);
    assert_eq!(column(&tables[0]["profile"], "Region")["distinct"], 2);
    let sources = result["sources"].as_array().unwrap();
    assert!(sources
        .iter()
        .any(|s| s["sheet"] == "Aux" && s["rows"] == 0));
    assert!(sources
        .iter()
        .any(|s| s["path"].as_str().unwrap().ends_with("broken.csv") && s["rows"] == 0));
    let audit = fs::read_to_string(w.join("audit.ndjson")).unwrap();
    let entries: Vec<Value> = audit
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(entries
        .iter()
        .any(|entry| entry.to_string().contains("invalid_encoding")));
}

#[test]
fn fatal_build_preserves_previous_output_and_optional_exports() {
    let t = tempdir().unwrap();
    let w = t.path();
    fs::write(w.join("old.html"), b"old dashboard").unwrap();
    fs::write(w.join("broken.csv"), b"Id,Label\n1,\"open").unwrap();
    cli(
        w,
        &[
            "build",
            "broken.csv",
            "-o",
            "old.html",
            "--overwrite",
            "--clean-dir",
            "clean",
            "--issues",
            "issues.ndjson",
            "--temp-dir",
            "scratch",
        ],
        1,
    );
    assert_eq!(fs::read(w.join("old.html")).unwrap(), b"old dashboard");
    assert!(!w.join("clean").exists());
    assert!(!w.join("issues.ndjson").exists());
    assert_eq!(fs::read_dir(w.join("scratch")).unwrap().count(), 0);
}

#[test]
fn inspect_can_preview_an_explicit_sheet() {
    let t = tempdir().unwrap();
    write_workbook(&t.path().join("sheet.xlsx"), false);
    let result = cli(
        t.path(),
        &["inspect", "sheet.xlsx", "--sheet", "Orders", "--rows", "2"],
        0,
    );
    let preview = String::from_utf8(result.stdout).unwrap();
    assert!(
        preview.contains("Orders") && preview.contains("0007") && preview.contains("West"),
        "{preview}"
    );
}

#[cfg(unix)]
#[test]
fn interrupt_during_build_removes_scratch_and_preserves_previous_report() {
    use std::process::Stdio;
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    let t = tempdir().unwrap();
    let w = t.path();
    // A sparse, very large field makes the child stay in ingestion until signalled.
    let mut input = File::create(w.join("large.csv")).unwrap();
    input.write_all(b"Id,Value\n1,").unwrap();
    input.set_len(1_100_000_000).unwrap();
    drop(input);
    fs::write(w.join("old.html"), b"previous report").unwrap();
    fs::create_dir(w.join("scratch")).unwrap();
    let mut child = command(w)
        .args([
            "build",
            "large.csv",
            "--temp-dir",
            "scratch",
            "--output",
            "old.html",
            "--overwrite",
            "--issues",
            "issues.ndjson",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    while fs::read_dir(w.join("scratch")).unwrap().next().is_none() {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("child exited before interruption: {status}");
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            panic!("child never initialized scratch");
        }
        sleep(Duration::from_millis(3));
    }
    assert!(Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap()
        .success());
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert_eq!(status.code(), Some(1));
            break;
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            panic!("child did not finish cancellation");
        }
        sleep(Duration::from_millis(10));
    }
    assert_eq!(fs::read(w.join("old.html")).unwrap(), b"previous report");
    assert!(!w.join("issues.ndjson").exists());
    assert_eq!(fs::read_dir(w.join("scratch")).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn hundreds_of_inputs_work_with_a_low_descriptor_limit() {
    let t = tempdir().unwrap();
    for n in 0..160 {
        fs::write(t.path().join(format!("{n:04}.csv")), b"ID,Flag\n01,yes\n").unwrap();
    }
    let out = Command::new("sh")
        .current_dir(t.path())
        .arg("-c")
        .arg("ulimit -n 64 && exec \"$@\"")
        .arg("limit-fds")
        .arg(env!("CARGO_BIN_EXE_dataduck"))
        .args(["build", ".", "--quiet", "-o", "result.html"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v = report(&t.path().join("result.html"));
    assert_eq!(v["sources"].as_array().unwrap().len(), 160);
    assert_eq!(v["tables"][0]["rows"], 160);
}

#[test]
fn output_cannot_replace_recipe_or_its_alias() {
    let t = tempdir().unwrap();
    let w = t.path();
    let recipe = b"version = 1\n# preserve these bytes\n";
    fs::write(w.join("recipe.toml"), recipe).unwrap();
    fs::hard_link(w.join("recipe.toml"), w.join("alias.html")).unwrap();
    fs::write(w.join("sales.csv"), "Account\n1\n").unwrap();
    for dest in ["recipe.toml", "alias.html"] {
        cli(
            w,
            &[
                "build",
                "sales.csv",
                "--config",
                "recipe.toml",
                "--overwrite",
                "-o",
                dest,
            ],
            1,
        );
        assert_eq!(fs::read(w.join(dest)).unwrap(), recipe);
    }
}

#[test]
fn unrelated_duplicate_names_preserve_source_rules() {
    let t = tempdir().unwrap();
    let w = t.path();
    for dir in ["sales", "north", "south"] {
        fs::create_dir(w.join(dir)).unwrap();
    }
    fs::write(w.join("sales/sales.csv"), "Account\n123\n").unwrap();
    for p in ["north/extra.csv", "south/extra.csv"] {
        fs::write(w.join(p), "Product\nDuck\n").unwrap();
    }
    fs::write(
        w.join("recipe.toml"),
        "version=1\n[[source]]\npath='sales.csv'\n[source.columns.Account]\ntype='text'\n",
    )
    .unwrap();
    for extras in [&[][..], &["north/extra.csv", "south/extra.csv"][..]] {
        let mut args = vec![
            "build",
            "sales/sales.csv",
            "--config",
            "recipe.toml",
            "-o",
            "out.html",
            "--overwrite",
        ];
        args.extend(extras);
        cli(w, &args, 0);
        let data = report(&w.join("out.html"));
        let sale = data["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["path"] == "sales.csv")
            .unwrap();
        assert_eq!(sale["rules"]["columns"]["Account"]["type"], "text");
        let table = data["tables"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == sale["table"])
            .unwrap();
        assert_eq!(column(&table["profile"], "Account")["kind"], "text");
    }
}

#[test]
fn excel_format_sections_and_selected_cell_diagnostics() {
    let t = tempdir().unwrap();
    let w = t.path();
    let sheet = r#"<worksheet><sheetData>
<row r="1"><c r="A1" t="inlineStr"><is><t>Day</t></is></c><c r="B1" t="inlineStr"><is><t>Quoted</t></is></c><c r="C1" t="inlineStr"><is><t>Amount</t></is></c></row>
<row r="2"><c r="A2" s="1"><v>45658</v></c><c r="B2" s="2"><v>45658</v></c><c r="C2" s="3"><v>-12</v></c><c r="D2"><f>1</f></c></row>
<row r="3"><c r="A3" s="1"><v>45659</v></c><c r="B3" s="2"><v>45659</v></c><c r="C3" s="3"><v>0</v></c></row>
<row r="4"><c r="A4"><f>1</f></c></row></sheetData></worksheet>"#;
    workbook(&w.join("days.xlsx"), false, Some(sheet));
    fs::write(w.join("recipe.toml"), "version=1\n[[source]]\npath='days.xlsx'\nsheet='Aux'\nheader_rows=[1]\ndata_end_row=3\ncolumn_range=[1,3]\n").unwrap();
    cli(
        w,
        &[
            "build",
            "days.xlsx",
            "--config",
            "recipe.toml",
            "-o",
            "out.html",
        ],
        0,
    );
    let data = report(&w.join("out.html"));
    let table = data["tables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["columns"] == 3)
        .unwrap();
    for name in ["Day", "Quoted"] {
        let day = column(&table["profile"], name);
        assert_eq!(day["kind"], "date");
        assert_eq!(day["min"], "2025-01-01");
        assert_eq!(day["max"], "2025-01-02");
    }
    assert_eq!(column(&table["profile"], "Amount")["kind"], "integer");
}

#[test]
fn probe_ignores_blanks_and_configured_preamble() {
    let t = tempdir().unwrap();
    let w = t.path();
    for (recipe, input, expected, audit, count) in [
        (
            "",
            format!("Name,Cost\n{}Duck,2\n", "\n".repeat(31)),
            "Name | Cost",
            "blank_row",
            31,
        ),
        (
            "headerless=true\ndata_start_row=50",
            format!("{}Duck,2\n", "preamble\n".repeat(49)),
            "column_1 | column_2",
            "preamble",
            49,
        ),
    ] {
        fs::write(w.join("data.csv"), input).unwrap();
        fs::write(
            w.join("recipe.toml"),
            format!("version=1\n[[source]]\npath='data.csv'\n{recipe}\n"),
        )
        .unwrap();
        let out = cli(w, &["inspect", "data.csv", "--config", "recipe.toml"], 0);
        assert!(String::from_utf8_lossy(&out.stdout).contains(expected));
        cli(
            w,
            &[
                "build",
                "data.csv",
                "-o",
                "out.html",
                "--overwrite",
                "--config",
                "recipe.toml",
            ],
            0,
        );
        let data = report(&w.join("out.html"));
        assert_eq!(data["sources"][0]["issues"][audit], count);
        assert_eq!(data["tables"][0]["rows"], 1);
    }
}

#[test]
fn unknown_encoding_is_a_configuration_error() {
    let t = tempdir().unwrap();
    let w = t.path();
    for name in ["good.csv", "bad.csv"] {
        fs::write(w.join(name), "Name\nDuck\n").unwrap();
    }
    fs::write(
        w.join("recipe.toml"),
        "version=1\n[[source]]\npath='bad.csv'\nencoding='utf-88'\n",
    )
    .unwrap();
    cli(
        w,
        &["build", ".", "--config", "recipe.toml", "-o", "out.html"],
        64,
    );
    assert!(!w.join("out.html").exists());
}

#[test]
fn dates_promote_to_local_midnight_across_sources() {
    let t = tempdir().unwrap();
    let w = t.path();
    fs::write(w.join("a.csv"), "When\n2025-01-01\n").unwrap();
    fs::write(
        w.join("b.csv"),
        "When\n2025-01-01T00:00:00\n2025-01-02T12:00:00\n",
    )
    .unwrap();
    cli(w, &["build", "a.csv", "b.csv", "-o", "when.html"], 0);
    let data = report(&w.join("when.html"));
    let col = column(&data["tables"][0]["profile"], "When");
    assert_eq!(col["kind"], "datetime");
    assert_eq!(col["distinct"], 2);
    assert_eq!(col["min"], "2025-01-01T00:00:00");
    assert_eq!(col["max"], "2025-01-02T12:00:00");
    assert_eq!(
        col["bins"]
            .as_array()
            .unwrap()
            .iter()
            .map(|bin| bin["count"].as_u64().unwrap())
            .sum::<u64>(),
        3
    );
}

#[test]
fn rejected_csv_record_survives_column_projection() {
    let dir = tempdir().unwrap();
    let w = dir.path();
    fs::write(
        w.join("source.csv"),
        "Name,Amount\nDuck,1\nGoose,\"2\"bad\n",
    )
    .unwrap();
    for (selection, exit) in [
        ("", 2),
        ("column_range=[1,1]", 2),
        ("column_range=[1,1]\ndata_end_row=2", 0),
    ] {
        fs::write(
            w.join("recipe.toml"),
            format!("version=1\n[[source]]\npath='source.csv'\n{selection}\n"),
        )
        .unwrap();
        cli(
            w,
            &[
                "build",
                "source.csv",
                "--config",
                "recipe.toml",
                "-o",
                "out.html",
                "--overwrite",
            ],
            exit,
        );
        let doc = report(&w.join("out.html"));
        let s = &doc["sources"][0];
        assert_eq!(s["rows"], 1);
        assert_eq!(s["rejected_rows"], u64::from(exit == 2));
        assert_eq!(s["status"], if exit == 2 { "partial" } else { "complete" });
        if exit == 2 {
            assert_eq!(s["issues"]["trailing_quoted_data"], 1);
            assert!(s["examples"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["row"] == 3 && e["col"] == 1));
        }
    }
}

#[test]
fn automatic_header_probe_reads_past_one_oversized_header() {
    let t = tempdir().unwrap();
    let w = t.path();
    let labels = ["A", "B", "C"].map(|s| s.repeat(720 * 1024));
    for title in ["", "Annual report\n"] {
        fs::write(
            w.join("wide.csv"),
            format!("{title}{}\n\n1,2,3\n", labels.join(",")),
        )
        .unwrap();
        cli(
            w,
            &["build", "wide.csv", "-o", "wide.html", "--overwrite"],
            0,
        );
        let doc = report(&w.join("wide.html"));
        assert_eq!(doc["tables"][0]["rows"], 1);
        assert_eq!(doc["tables"][0]["profile"]["columns"][2]["name"], labels[2]);
    }
    let inspect = cli(w, &["inspect", "wide.csv", "--rows", "1"], 0);
    assert!(String::from_utf8(inspect.stdout)
        .unwrap()
        .contains("Columns: "));
}
