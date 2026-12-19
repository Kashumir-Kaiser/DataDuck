//! Typed HTML-first engine entry points shared by the terminal and Windows launcher.
use super::*;

#[derive(Clone, Copy, serde::Serialize)]
#[serde(tag = "phase", content = "counts")]
pub(crate) enum Phase {
    ReadingWorkbook(usize, usize),
    ReadingText(usize, usize),
    Profiling(usize, usize),
    WritingHtml,
    #[cfg(any(windows, test))]
    PlanningProject,
    #[cfg(any(windows, test))]
    WritingFacts(usize, usize),
    #[cfg(any(windows, test))]
    PublishingProject,
    #[cfg(any(windows, test))]
    Cleaning(usize, usize),
    #[cfg(any(windows, test))]
    WritingClean(usize, usize),
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) struct ReportSession {
    pub html: PathBuf,
    pub rows: u64,
    pub skipped: usize,
    pub partial: bool,
    pub rejected_rows: u64,
    data: ProjectData,
    project_error: Option<String>,
    #[cfg(any(windows, test))]
    cleaning: Option<clean::Plan>,
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) struct ProjectData {
    pub sources: manifest::Catalog,
    pub groups: Vec<Group>,
    pub summaries: Vec<profile::Profile>,
    pub scratch: Scratch,
}

#[cfg(any(windows, test))]
impl ReportSession {
    pub fn export_project(&mut self, dest: &Path, progress: &dyn Fn(Phase)) -> Result<PathBuf> {
        let result = powerbi::write_session(self.project_data()?, dest, progress);
        match &result {
            Ok(_) => self.data.summaries.clear(),
            Err(e) if e.is::<powerbi::ModelLimit>() => {
                self.project_error = Some(e.to_string());
                self.data.summaries.clear();
            }
            Err(_) => {}
        }
        result
    }

    pub fn incompatibility(&self) -> Option<&str> {
        self.project_error.as_deref()
    }

    pub fn project_data(&self) -> Result<&ProjectData> {
        if let Some(reason) = self.incompatibility() {
            anyhow::bail!("{reason}");
        }
        ensure!(
            self.data.summaries.len() == self.data.groups.len(),
            "Power BI project already created."
        );
        Ok(&self.data)
    }

    pub fn prepare_clean(&mut self, progress: &dyn Fn(Phase)) -> Result<clean::Summary> {
        if let Some(plan) = &self.cleaning {
            return Ok(plan.summary.clone());
        }
        let attempt = self.data.scratch.attempt();
        let plan = clean::prepare(&self.data.groups, &attempt, progress)?;
        Ok(self.cleaning.insert(plan).summary.clone())
    }

    pub fn save_clean(
        &self,
        format: clean_export::Format,
        name: &str,
        progress: &dyn Fn(Phase),
    ) -> Result<PathBuf> {
        let plan = self
            .cleaning
            .as_ref()
            .context("Preview the cleaned data first.")?;
        clean_export::save(
            parent(&self.html),
            name,
            format,
            &self.data.groups,
            plan,
            progress,
        )
    }
}

struct BuildResult {
    partial: bool,
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    session: Option<ReportSession>,
}

pub(super) fn build(o: Build, guard: &resource::MemoryGuard) -> Result<bool> {
    let cfg = config(&o.common)?;
    let scratch = scratch(&o.common, &cfg)?;
    let files = discover(&o.inputs, o.recursive, scratch.path())?;
    Ok(render(o, files, cfg, scratch, Some(guard), &|_| {})?.partial)
}

#[cfg(any(windows, test))]
pub(crate) fn create(
    files: Vec<Input>,
    output: PathBuf,
    session_root: &Path,
    progress: &dyn Fn(Phase),
) -> Result<ReportSession> {
    let lock = gui_scratch::coordinate(session_root)?;
    let scratch = Scratch::new(Some(session_root), resource::DEFAULT_SCRATCH_GIB << 30)?;
    drop(lock);
    create_with_scratch(files, output, scratch, progress)
}

#[cfg(any(windows, test))]
fn create_with_scratch(
    files: Vec<Input>,
    output: PathBuf,
    scratch: Scratch,
    progress: &dyn Fn(Phase),
) -> Result<ReportSession> {
    let options = Build {
        output,
        inputs: vec![],
        recursive: false,
        overwrite: false,
        quiet: true,
        clean_dir: None,
        issues: None,
        max_html_mib: None,
        common: Common {
            config: None,
            temp_dir: Some(parent(scratch.path()).into()),
            temp_limit_gib: None,
        },
    };
    render(options, files, Config::default(), scratch, None, progress)?
        .session
        .context("missing retained dashboard")
}
fn render(
    o: Build,
    files: Vec<Input>,
    cfg: Config,
    s: Scratch,
    mem: Option<&resource::MemoryGuard>,
    progress: &dyn Fn(Phase),
) -> Result<BuildResult> {
    let retain = mem.is_none();
    let start = std::time::Instant::now();
    let limit_mib = o.max_html_mib.or(cfg.max_html_mib).unwrap_or(32);
    ensure!(limit_mib > 0, "--max-html-mib must be positive");
    let limit = usize::try_from(
        limit_mib
            .checked_mul(1 << 20)
            .context("HTML limit too large")?,
    )?;
    let paths = OutputPaths::validate(&o, &files)?;
    if let Some(root) = o.common.temp_dir.as_ref().filter(|_| retain) {
        ensure!(
            !paths.html.starts_with(root.canonicalize()?),
            "Choose a save folder outside DataDuck’s temporary session directory."
        );
    }
    let mut html = NamedTempFile::new_in(parent(&paths.html))
        .with_context(|| format!("Cannot write to {}", parent(&paths.html).display()))?;
    let mut issues = paths
        .issues
        .as_ref()
        .map(|p| {
            NamedTempFile::new_in(parent(p)).map(|inner| {
                BufWriter::new(VolumeWriter {
                    inner,
                    dir: parent(p).into(),
                    until: 0,
                })
            })
        })
        .transpose()?;
    let clean = paths
        .clean
        .as_ref()
        .map(|p| {
            tempfile::Builder::new()
                .prefix(".dataduck-export-")
                .tempdir_in(parent(p))
        })
        .transpose()?;
    if let Some(d) = &clean {
        File::create(d.path().join(".dataduck-export"))?;
    }
    if !o.quiet {
        eprintln!(
            "Scratch {} ({} GiB limit); {} input files",
            s.path().display(),
            o.common
                .temp_limit_gib
                .or(cfg.temp_limit_gib)
                .unwrap_or(resource::DEFAULT_SCRATCH_GIB),
            files.len()
        );
    }
    let data = ingest(files, &cfg, &s, o.quiet, &mut issues, progress)?;
    let mut profiles = Vec::new();
    let mut sections = Vec::new();
    let mut retained = Vec::new();
    let mut summaries = Vec::new();
    let mut incompatibility = None;
    let mut minimum_size = powerbi::ModelSize::new();
    let total = data.groups.len();
    for (gi, mut g) in data.groups.into_iter().enumerate() {
        progress(Phase::Profiling(gi + 1, total));
        let headers: Vec<String> = serde_json::from_reader(BufReader::new(g.headers.open()?))?;
        s.check()?;
        if !o.quiet {
            eprintln!(
                "Profiling {} ({} columns, {} sources)",
                g.name,
                headers.len(),
                g.parts.len()
            );
        }
        let inf = g.inference(headers.len(), None)?;
        let mut profiler = Profiler::new(&headers, inf, &s)?;
        if retain && incompatibility.is_none() {
            match minimum_size.add_headers(&headers).and_then(|()| {
                headers
                    .iter()
                    .try_for_each(|name| powerbi::validate_profile_names(&g.name, name))
            }) {
                Ok(()) => profiler.defer_powerbi(),
                Err(e) => {
                    incompatibility = Some(e.to_string());
                    summaries.clear();
                }
            }
        }
        let mut csv = if let Some(d) = &clean {
            let f = File::create(d.path().join(format!("table-{:04}.csv", gi + 1)))?;
            let mut wr = csv::WriterBuilder::new()
                .buffer_capacity(256 << 10)
                .from_writer(VolumeWriter {
                    inner: f,
                    dir: d.path().into(),
                    until: 0,
                });
            wr.write_record(&headers)?;
            Some(wr)
        } else {
            None
        };
        for mut part in std::mem::take(&mut g.parts) {
            part.replay(None, |r| {
                profiler.observe(r, &part.source)?;
                if let Some(reason) = profiler.incompatibility.take() {
                    incompatibility = Some(reason);
                    // The cleaned download still needs every accepted row.
                    summaries.clear();
                }
                if let Some(w) = &mut csv {
                    write_csv(w, r)?;
                }
                Ok(())
            })?;
            if retain {
                // Only the column order is needed on the next replay.
                let (map, _): (Vec<usize>, serde::de::IgnoredAny) =
                    serde_json::from_reader(BufReader::new(part.hints.open()?))?;
                part.hints = store_json(&s, &(map, ()))?;
                g.parts.push(part);
            }
        }
        if let Some(mut w) = csv {
            w.flush()?;
            w.get_ref().inner.sync_all()?;
        }
        let mut p = profiler.finish()?;
        let mut file = BufWriter::with_capacity(128 << 10, s.create()?);
        serde_json::to_writer(&mut file, &p)?;
        file.flush()?;
        let file = file.into_inner().map_err(|e| e.into_error())?.park()?;
        sections.push(report::TableSection {
            name: g.name.clone(),
            columns: headers.len(),
            clean_file: clean.as_ref().map(|_| format!("table-{:04}.csv", gi + 1)),
            rows: p.rows,
            profile: file.path().into(),
        });
        profiles.push(file);
        if retain {
            retained.push(g);
            if incompatibility.is_none() {
                p.sample = Vec::new();
                summaries.push(p);
            }
        }
    }
    let partial = data.sources.partial;
    progress(Phase::WritingHtml);
    {
        let mut out = BufWriter::new(VolumeWriter {
            inner: html.as_file_mut(),
            dir: parent(&paths.html).into(),
            until: 0,
        });
        report::write_report(&mut out, &data.sources, &sections, limit)?;
        out.flush()?;
    }
    html.as_file().sync_all()?;
    s.check()?;
    let issues = issues
        .map(|mut w| -> Result<_> {
            w.flush()?;
            w.get_ref().inner.as_file().sync_all()?;
            Ok(w.into_inner().map_err(|e| e.into_error())?.inner)
        })
        .transpose()?;
    publish(&paths, html, issues, clean, o.overwrite)?;
    if !o.quiet {
        eprintln!(
            "{} accepted rows; peak scratch {} bytes; {}; {:.2}s",
            data.sources.rows,
            s.peak(),
            mem.map(|m| m.stats()).unwrap_or_default(),
            start.elapsed().as_secs_f64()
        );
    }
    eprintln!(
        "{}{}",
        paths.html.display(),
        if partial { " (partial report)" } else { "" }
    );
    if retain {
        // A caller with redirected stderr can collect the quota high-water mark.
        let _ = writeln!(io::stderr(), "Peak session scratch: {} bytes", s.peak());
    }
    Ok(BuildResult {
        partial,
        session: retain.then(|| ReportSession {
            html: paths.html,
            rows: data.sources.rows,
            skipped: data.sources.skipped,
            partial,
            rejected_rows: data.sources.rejected_rows,
            data: ProjectData {
                sources: data.sources,
                groups: retained,
                summaries,
                scratch: s,
            },
            project_error: incompatibility,
            #[cfg(any(windows, test))]
            cleaning: None,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clean_export::Format;
    use std::ffi::OsString;

    fn input_files(inputs: &[PathBuf], root: &Path) -> Result<Vec<Input>> {
        discover(inputs, false, root)
    }

    #[test]
    fn source_move_collision_retry_and_cli_parity() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let inputs = [dir.join("sales.csv"), dir.join("damaged.xlsx")];
        fs::write(&inputs[0], "Make,Price,Day,Serial\nA,10.25,2025-01-01,0001\nB,20.75,2025-02-05,0002\nA,30,2025-03-09,0003\n")?;
        fs::write(&inputs[1], "invalid zip")?;
        let reference = dir.join("cli.html");
        let guard = resource::MemoryGuard::install()?;
        let cli = |command: &str, extra: &[&str], output: &Path| -> Result<bool> {
            let mut args: Vec<OsString> = vec!["dataduck".into(), command.into()];
            args.extend(extra.iter().map(OsString::from));
            args.extend(inputs.iter().map(|p| p.as_os_str().to_owned()));
            args.push("-o".into());
            args.push(output.into());
            run_command(Cli::try_parse_from(args)?, &guard)
        };
        assert!(cli("build", &[], &reference)?);
        let fresh = dir.join("fresh");
        assert!(cli("powerbi", &["export"], &fresh)?);
        let root = dir.join("sessions");
        let mut report = create(
            input_files(&inputs, &root)?,
            dir.join("gui.html"),
            &root,
            &|_| {},
        )?;
        assert_eq!(report.rows, 3);
        assert_eq!(report.skipped, 1);
        assert_eq!(fs::read(&report.html)?, fs::read(&reference)?);
        for p in &inputs {
            fs::rename(p, p.with_extension("moved"))?;
        }
        let before = crate::sort::PROFILE_SORTS.get();
        assert!(report.export_project(&fresh, &|_| {}).is_err());
        let dest = dir.join("PricesBI");
        let pbip = report.export_project(&dest, &|_| {})?;
        assert!(pbip.is_file());
        assert_eq!(crate::sort::PROFILE_SORTS.get(), before);
        for relative in ["DataDuck/contract.json", "DataDuck/snapshots"] {
            let a = fresh.join(relative);
            if a.is_file() {
                assert_eq!(fs::read(&a)?, fs::read(dest.join(relative))?);
            } else {
                for entry in walkdir::WalkDir::new(&a) {
                    let entry = entry?;
                    if entry.file_type().is_file() {
                        assert_eq!(
                            fs::read(entry.path())?,
                            fs::read(dest.join(entry.path().strip_prefix(&fresh)?))?
                        );
                    }
                }
            }
        }
        let run_dir = report.data.scratch.path().to_owned();
        assert!(report.data.summaries.is_empty());
        assert_eq!(report.prepare_clean(&|_| {})?.cleaned, 3);
        let csv = report.save_clean(Format::Csv, "sales-cleaned", &|_| {})?;
        assert_eq!(csv::Reader::from_path(csv)?.records().count(), 3);
        drop(report);
        assert!(!run_dir.exists());
        Ok(())
    }

    #[test]
    fn preview_retry_and_downloads_leave_dashboard_and_bi_rows_intact() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let input = dir.join("source.csv");
        let raw = concat!(
            "ID,Note,Status\n",
            "0001,\" a, \"\"duck\"\"\n🦆 \", NULL \n",
            "0002,=1+1,NA\n",
            "0001,\"a, \"\"duck\"\"\n🦆\",\n",
            "null,NULL,null\n",
            "broken,\"text\"x,bad\n"
        );
        fs::write(&input, raw)?;
        let root = dir.join("sessions");
        let limit = 1 << 20;
        let scratch = Scratch::new(Some(&root), limit)?;
        let mut report = create_with_scratch(
            input_files(std::slice::from_ref(&input), &root)?,
            dir.join("report.html"),
            scratch,
            &|_| {},
        )?;
        let html = fs::read(&report.html)?;
        assert_eq!((report.rows, report.rejected_rows), (4, 1));
        assert!(report.save_clean(Format::Csv, "early", &|_| {}).is_err());

        // Leave no space for the duplicate index on the first attempt.
        let scratch = &report.data.scratch;
        let used = scratch.live_bytes();
        let mut filler = scratch.create()?;
        filler.write_all(&vec![0; (limit - used) as usize])?;
        let failed = report.prepare_clean(&|_| {}).err().unwrap();
        assert!(format!("{failed:#}").contains("scratch limit exceeded"));
        drop(filler);
        let preview = report.prepare_clean(&|_| {})?;
        assert_eq!(
            (preview.duplicates, preview.empty, preview.cleaned),
            (1, 1, 2)
        );
        assert_eq!(
            (preview.nulls, preview.trimmed, preview.ambiguous),
            (4, 2, 1)
        );
        report.prepare_clean(&|_| panic!("must reuse cached preview"))?;

        for name in ["", "../escape", "NUL", "trailing.", "source"] {
            assert!(report.save_clean(Format::Csv, name, &|_| {}).is_err());
        }
        let collision = dir.join("taken.csv");
        assert!(report
            .save_clean(Format::Csv, "taken", &|_| {
                fs::write(&collision, "already here").unwrap()
            })
            .is_err());
        assert_eq!(fs::read_to_string(collision)?, "already here");
        let csv = report.save_clean(Format::Csv, "cleaned", &|_| {})?;
        assert_eq!(
            fs::read_to_string(csv)?,
            "ID,Note,Status\r\n0001,\"a, \"\"duck\"\"\n🦆\",\r\n0002,=1+1,NA\r\n"
        );
        let project = dir.join("ReportBI");
        report.export_project(&project, &|_| {})?;
        let snapshot = fs::read_dir(project.join("DataDuck/snapshots"))?
            .next()
            .unwrap()?
            .path();
        let fact = fs::read_dir(snapshot)?
            .flatten()
            .find(|f| f.file_name().to_string_lossy().starts_with("fact-"))
            .unwrap()
            .path();
        let facts = csv::Reader::from_path(fact)?
            .records()
            .collect::<csv::Result<Vec<_>>>()?;
        assert_eq!(facts.len(), 4);
        assert_eq!(&facts[0][2], " NULL ");
        assert_eq!(&facts[3][0], "null");
        assert!(report
            .save_clean(Format::Xlsx, "cleaned", &|_| {})?
            .is_file());
        assert_eq!(fs::read(&report.html)?, html);
        assert_eq!(fs::read_to_string(input)?, raw);
        Ok(())
    }

    #[test]
    fn partially_recovered_source_reports_rejected_rows_to_launcher() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let root = dir.join("sessions");
        let input = dir.join("source.csv");
        fs::write(&input, "Name,Value\nDuck,4\nGoose,\"5\"x\n")?;
        let report = create(
            input_files(&[input], &root)?,
            dir.join("out.html"),
            &root,
            &|_| {},
        )?;
        assert!(report.partial);
        assert_eq!(
            (report.rows, report.rejected_rows, report.skipped),
            (1, 1, 0)
        );
        Ok(())
    }

    #[test]
    fn replacement_hard_link_counts_once_in_dashboard_and_project() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let [a, b, c] = ["A.csv", "B.csv", "C.csv"].map(|name| dir.join(name));
        fs::write(&a, "Product,Cost\nOriginal,1\n")?;
        fs::write(&b, "Product,Cost\nReplacement,2\n")?;
        fs::write(&c, "Product,Cost\nThird,3\n")?;
        let mut selection = discovery::SelectionManifest::default();
        selection.add(&[a.clone(), b.clone()])?;
        fs::remove_file(&a)?;
        fs::hard_link(&b, &a)?;
        selection.add(&[c])?;
        let mut report = create(
            selection.inputs()?,
            dir.join("sales.html"),
            &dir.join("sessions"),
            &|_| {},
        )?;
        assert_eq!((report.rows, report.skipped), (2, 0));

        let project = dir.join("SalesBI");
        report.export_project(&project, &|_| {})?;
        let snapshot = fs::read_dir(project.join("DataDuck/snapshots"))?
            .next()
            .unwrap()?
            .path();
        let contract: powerbi::Contract =
            serde_json::from_reader(File::open(project.join("DataDuck/contract.json"))?)?;
        assert_eq!(contract.tables.len(), 1);
        let fact = snapshot.join(format!("fact-{}.csv", contract.tables[0].id));
        let rows = csv::Reader::from_path(fact)?
            .deserialize()
            .collect::<csv::Result<Vec<BTreeMap<String, String>>>>()?;
        let values: Vec<_> = rows
            .iter()
            .map(|row| (row["Source"].as_str(), row["F0001"].as_str()))
            .collect();
        assert_eq!(values, [("A.csv", "Replacement"), ("C.csv", "Third")]);
        Ok(())
    }

    #[test]
    fn oversized_model_keeps_rows_for_cleaning() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let input = dir.join("wide.csv");
        let headers: Vec<_> = (0..16_000).map(|i| format!("Field{i}")).collect();
        fs::write(
            &input,
            format!(
                "{}\n{}\n",
                headers.join(","),
                vec!["x"; headers.len()].join(",")
            ),
        )?;
        let root = dir.join("sessions");
        let scratch = Scratch::new(Some(&root), 1 << 28)?;
        let run = scratch.path().to_owned();
        let mut report = create_with_scratch(
            input_files(&[input], &root)?,
            dir.join("wide.html"),
            scratch,
            &|_| {},
        )?;
        assert_eq!(report.rows, 1);
        assert!(fs::read_to_string(&report.html)?.contains("Field15999"));
        assert!(report
            .incompatibility()
            .unwrap()
            .contains("16,000 columns and tables"));
        assert!(report.project_data().is_err());
        assert_eq!(report.prepare_clean(&|_| {})?.cleaned, 1);
        let csv = report.save_clean(Format::Csv, "wide-cleaned", &|_| {})?;
        assert_eq!(csv::Reader::from_path(csv)?.headers()?.len(), 16_000);
        drop(report);
        assert!(!run.exists());
        Ok(())
    }

    #[test]
    fn axis_limit_is_checked_before_any_deferred_facts() -> Result<()> {
        for width in [15_966, 15_967] {
            let temp = tempfile::tempdir()?;
            let dir = temp.path();
            let root = dir.join("sessions");
            let input = dir.join("wide.csv");
            let headers: Vec<_> = (0..width).map(|i| format!("Field{i}")).collect();
            let row = vec!["x"; width].join(",");
            fs::write(
                &input,
                format!("{}\n{row}\ny{}\n", headers.join(","), &row[1..]),
            )?;
            let mut report = create(
                input_files(&[input], &root)?,
                dir.join("wide.html"),
                &root,
                &|_| {},
            )?;
            let scratch = report.project_data()?.scratch.path().to_owned();
            let facts = std::cell::Cell::new(false);
            let dest = dir.join("WideBI");
            let export = report.export_project(&dest, &|phase| {
                if matches!(phase, Phase::WritingFacts(_, _)) {
                    facts.set(true);
                }
            });
            if width == 15_966 {
                assert!(export?.is_file() && facts.get());
                let contract: powerbi::Contract =
                    serde_json::from_reader(File::open(dest.join("DataDuck/contract.json"))?)?;
                assert_eq!(contract.tables[0].axes.len(), 1);
            } else {
                assert!(export.unwrap_err().is::<powerbi::ModelLimit>());
                assert!(report.incompatibility().unwrap().contains("16,000"));
                assert!(!facts.get() && !dest.exists() && scratch.exists());
            }
            assert!(report.data.summaries.is_empty());
            assert!(report.html.is_file());
            assert_eq!(report.prepare_clean(&|_| {})?.cleaned, 2);
            drop(report);
            assert!(!scratch.exists());
        }
        Ok(())
    }

    #[test]
    fn cumulative_field_names_release_only_bi_summaries() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let root = dir.join("sessions");
        let inputs: Vec<_> = (0..16).map(|i| dir.join(format!("names{i}.csv"))).collect();
        // Each table is below the name budget and each header fits the UTF-16 limit.
        let prefix = "h".repeat(16_384);
        for (i, path) in inputs.iter().enumerate() {
            let headers: Vec<_> = (0..64).map(|j| format!("{prefix}{i}-{j}")).collect();
            fs::write(
                path,
                format!("{}\n{}\n", headers.join(","), vec!["x"; 64].join(",")),
            )?;
        }
        let scratch = Scratch::new(Some(&root), 1 << 28)?;
        let run = scratch.path().to_owned();
        let report = create_with_scratch(
            input_files(&inputs, &root)?,
            dir.join("names.html"),
            scratch,
            &|_| {},
        )?;
        assert_eq!(report.rows, inputs.len() as u64);
        assert!(report.html.is_file() && run.exists());
        assert!(report.data.summaries.is_empty());
        assert!(report
            .incompatibility()
            .unwrap()
            .contains("field names exceed 16 MiB"));
        drop(report);
        assert!(!run.exists());
        Ok(())
    }

    #[test]
    fn header_limit_only_disables_power_bi() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let input = dir.join("source.csv");
        let root = dir.join("sessions");
        let at_limit = "🦆".repeat(16_000);
        for (ending, compatible) in [("", true), ("x", false)] {
            fs::write(&input, format!("{at_limit}{ending},Cost\nDuck,2\n"))?;
            let scratch = Scratch::new(Some(&root), 1 << 24)?;
            let run = scratch.path().to_owned();
            let mut report = create_with_scratch(
                input_files(std::slice::from_ref(&input), &root)?,
                dir.join(format!("header-{compatible}.html")),
                scratch,
                &|_| {},
            )?;
            assert!(report.html.is_file());
            assert_eq!((report.rows, report.skipped), (1, 0));
            assert!(run.exists());
            assert!(report.prepare_clean(&|_| {})?.xlsx_error.is_none());
            if compatible {
                assert!(report.incompatibility().is_none());
                report.export_project(&dir.join("ValidBI"), &|_| {})?;
            } else {
                let reason = report.incompatibility().unwrap();
                assert!(reason.contains("header longer than 32,000 UTF-16 units"));
                assert!(report.project_data().is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn incompatible_text_keeps_all_tables_and_blocks_lossy_xlsx() -> Result<()> {
        let t = tempfile::tempdir()?;
        let first = t.path().join("first.csv");
        let src = t.path().join("text.csv");
        let last = t.path().join("z.csv");
        let marker = "retained-row-segment/".repeat(1000);
        fs::write(&first, format!("Product,Cost\n{marker},8\n"))?;
        fs::write(&src, format!("Text,Value\n{},1\n", "🦆".repeat(16_001)))?;
        fs::write(&last, format!("Owner,Count\n{},2\n", "x".repeat(32_768)))?;
        let root = t.path().join("sessions");
        let scratch = Scratch::new(Some(&root), 1 << 24)?;
        let run = scratch.path().to_owned();
        let inputs = [first, src, last];
        let mut report = create_with_scratch(
            input_files(&inputs, &root)?,
            t.path().join("text.html"),
            scratch,
            &|_| {},
        )?;
        assert!(report.html.is_file());
        assert_eq!((report.rows, report.skipped), (3, 0));
        for input in inputs {
            fs::rename(&input, input.with_extension("moved"))?;
        }
        let reason = report.incompatibility().unwrap().to_owned();
        assert!(reason.contains("text.csv row 2") && reason.contains("Text"));
        let project = t.path().join("TextBI");
        assert_eq!(
            report
                .export_project(&project, &|_| {})
                .unwrap_err()
                .to_string(),
            reason
        );
        assert!(!project.exists());
        let preview = report.prepare_clean(&|_| {})?;
        assert_eq!(preview.tables, 3);
        assert!(preview.xlsx_error.is_some());
        assert!(report.save_clean(Format::Xlsx, "text", &|_| {}).is_err());
        assert!(!t.path().join("text.xlsx").exists());
        let folder = report.save_clean(Format::Csv, "text-cleaned", &|_| {})?;
        for (i, expected) in [marker, "🦆".repeat(16_001), "x".repeat(32_768)]
            .iter()
            .enumerate()
        {
            let path = folder.join(format!("table-{:04}.csv", i + 1));
            assert_eq!(
                &csv::Reader::from_path(path)?.records().next().unwrap()?[0],
                expected
            );
        }
        assert!(folder.join(".dataduck-export").is_file());
        drop(report);
        assert!(!run.exists());
        Ok(())
    }

    #[test]
    fn tiny_scratch_quota_aborts_before_publication() -> Result<()> {
        let t = tempfile::tempdir()?;
        let input = t.path().join("source.csv");
        fs::write(&input, "a,b\ncar,200\n")?;
        let out = t.path().join("cars.html");
        let root = t.path().join("sessions");
        let scratch = Scratch::new(Some(&root), 8)?;
        let run = scratch.path().to_owned();
        let error =
            create_with_scratch(input_files(&[input], &root)?, out.clone(), scratch, &|_| {})
                .err()
                .unwrap();
        assert!(format!("{error:#}").contains("scratch limit exceeded"));
        assert!(!run.exists() && !out.exists());
        Ok(())
    }

    // CANCELLED is process-wide, just as in a single running launcher. Run these
    // checks in a child so concurrent Rust tests cannot observe its cancellation.
    #[test]
    fn cancellation_in_all_stages() -> Result<()> {
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "dashboard::tests::cancelled_jobs_leave_session_consistent",
                "--ignored",
                "--nocapture",
            ])
            .output()?;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }
    #[test]
    #[ignore = "run in its own process by cancellation_in_all_stages"]
    fn cancelled_jobs_leave_session_consistent() -> Result<()> {
        use std::sync::atomic::Ordering;
        let t = tempfile::tempdir()?;
        let src = t.path().join("source.csv");
        fs::write(&src, "Year,Price\n2020,321\n2021,543\n")?;
        let root = t.path().join("sessions");
        let files = input_files(&[src], &root)?;
        let html = t.path().join("cars.html");
        let stop = |p| {
            if matches!(
                p,
                Phase::WritingHtml
                    | Phase::WritingFacts(_, _)
                    | Phase::Cleaning(_, _)
                    | Phase::WritingClean(_, _)
            ) {
                resource::CANCELLED.store(true, Ordering::Relaxed);
            }
        };
        assert!(create(files.clone(), html.clone(), &root, &stop).is_err());
        assert!(!html.exists());
        assert!(!root.read_dir()?.flatten().any(|e| e.path().is_dir()));
        resource::CANCELLED.store(false, Ordering::Relaxed);
        let mut report = create(files, html.clone(), &root, &|_| {})?;
        let bytes = fs::read(&html)?;
        assert!(report.prepare_clean(&stop).is_err());
        assert!(report.cleaning.is_none());
        resource::CANCELLED.store(false, Ordering::Relaxed);
        report.prepare_clean(&|_| {})?;
        for (kind, ext) in [(Format::Csv, "csv"), (Format::Xlsx, "xlsx")] {
            assert!(report.save_clean(kind, "cancelled", &stop).is_err());
            assert!(!t.path().join(format!("cancelled.{ext}")).exists());
            resource::CANCELLED.store(false, Ordering::Relaxed);
            assert!(report.save_clean(kind, "retry", &|_| {})?.is_file());
        }
        let dest = t.path().join("CarsBI");
        assert!(report.export_project(&dest, &stop).is_err());
        assert!(!dest.exists());
        assert_eq!(fs::read(html)?, bytes);
        assert!(report.project_data()?.scratch.path().exists());
        resource::CANCELLED.store(false, Ordering::Relaxed);
        assert!(report.export_project(&dest, &|_| {})?.is_file());
        Ok(())
    }
    // Opt-in fixture runner also leaves a deferred project for external Microsoft validators.
    #[test]
    #[ignore = "requires the original automobile workbook and a fresh output directory"]
    fn automobile_acceptance() -> Result<()> {
        let input = PathBuf::from(
            std::env::var_os("DATADUCK_AUTOMOBILE").context("set DATADUCK_AUTOMOBILE")?,
        );
        let output =
            PathBuf::from(std::env::var_os("DATADUCK_RESULTS").context("set DATADUCK_RESULTS")?);
        fs::create_dir(&output)?;
        let t = tempfile::tempdir()?;
        let copy = t.path().join("Automobile-Dataset.xlsx");
        fs::copy(&input, &copy)?;
        let root = t.path().join("sessions");
        let mut report = create(
            input_files(std::slice::from_ref(&copy), &root)?,
            output.join("Automobile-Dataset.html"),
            &root,
            &|_| {},
        )?;
        assert_eq!((report.rows, report.skipped), (5500, 2));
        let data = report.project_data()?;
        let mut missing = None;
        for profile in &data.summaries {
            profile.columns.try_for_each(|_, c| {
                if c.name
                    .replace(['_', ' '], "")
                    .eq_ignore_ascii_case("enginesize")
                {
                    missing = Some(c.missing);
                }
                Ok(())
            })?;
        }
        assert_eq!(missing, Some(844));
        data.sources.try_for_each(|s| {
            if s.status == "skipped" {
                println!("Skipped worksheet {:?}: {}", s.sheet, s.message);
            }
            Ok(())
        })?;
        fs::rename(&copy, copy.with_extension("moved"))?;
        let sorts = crate::sort::PROFILE_SORTS.get();
        report.export_project(&output.join("Automobile-DatasetBI"), &|_| {})?;
        assert_eq!(crate::sort::PROFILE_SORTS.get(), sorts);
        Ok(())
    }
}
