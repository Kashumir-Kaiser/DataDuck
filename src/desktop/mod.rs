mod memory;
mod native;

use crate::dashboard::{self, Phase, ReportSession};
use crate::discovery::SelectionManifest;
use crate::{gui_scratch, naming, resource};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{atomic::Ordering, Arc, Mutex};
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

type Reply<T> = std::result::Result<T, String>;
fn error(e: impl std::fmt::Display) -> String {
    let mut message = format!("{e:#}");
    crate::trim_bytes(&mut message, 2048);
    message
}
#[derive(Default)]
enum Mode {
    #[default]
    Selection,
    Picking,
    BuildingHtml,
    Ready(Box<ReportSession>),
    BuildingProject,
    Complete,
}
#[derive(Clone, Serialize)]
struct Published {
    name: String,
    rows: u64,
    skipped: usize,
    partial: bool,
    rejected_rows: u64,
    unavailable: Option<String>,
    project_name: String,
    project: Option<PathBuf>,
}
#[derive(Default)]
struct Session {
    mode: Mode,
    files: Arc<Mutex<SelectionManifest>>,
    summary: Selection,
    folder: Option<PathBuf>,
    html: Option<PathBuf>,
    result: Option<Published>,
    phase: Option<Phase>,
    closing: bool,
}
struct Launcher {
    session: Mutex<Session>,
    scratch: PathBuf,
}
#[derive(Clone, Default, Serialize)]
struct Selection {
    count: usize,
    preview: Vec<String>,
    automatic: String,
    #[serde(serialize_with = "serialize_folder")]
    folder: PathBuf,
}

fn serialize_folder<S: serde::Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&display_path(path))
}

impl Selection {
    fn from_manifest(files: &SelectionManifest) -> Self {
        let Some(first) = files.first_files().next() else {
            return Self::default();
        };
        Self {
            count: files.len(),
            preview: files
                .first_files()
                .take(3)
                .map(|f| crate::basename(&f.path))
                .collect(),
            automatic: naming::default_html(&first.path, files.len()),
            folder: crate::parent(&first.path).to_owned(),
        }
    }
}

impl Session {
    fn selection(&self) -> Selection {
        let mut summary = self.summary.clone();
        if let Some(folder) = &self.folder {
            summary.folder.clone_from(folder);
        }
        summary
    }

    // Only inspect cached Rust state under this lock, including for a UNC destination.
    fn destination(&self, entered: &str) -> Result<PathBuf> {
        ensure!(
            matches!(self.mode, Mode::Selection),
            "Finish the current operation first."
        );
        ensure!(self.summary.count > 0, "Choose at least one input file.");
        let folder = self.folder.as_ref().unwrap_or(&self.summary.folder);
        Ok(folder.join(naming::html_name(entered, &self.summary.automatic)?))
    }
}
fn display_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        path.trim_start_matches(r"\\?\").to_owned()
    }
}
#[tauri::command]
async fn choose(app: AppHandle, window: WebviewWindow, folder: bool) -> Reply<Selection> {
    let owner = window.hwnd().map_err(error)?.0 as isize;
    let launcher = app.state::<Launcher>();
    let files = {
        let mut session = launcher.session.lock().unwrap();
        if !matches!(session.mode, Mode::Selection) {
            return Err("Finish the current operation first.".into());
        }
        session.mode = Mode::Picking;
        Arc::clone(&session.files)
    };
    let picked = tauri::async_runtime::spawn_blocking(move || -> Result<_> {
        let picked = native::choose(owner, folder)?;
        if picked.is_empty() {
            return Ok((None, None));
        }
        if folder {
            return Ok((None, picked.into_iter().next()));
        }
        let mut manifest = files.lock().unwrap();
        manifest.add(&picked)?;
        Ok((Some(Selection::from_manifest(&manifest)), None))
    })
    .await;
    let mut session = launcher.session.lock().unwrap();
    session.mode = Mode::Selection;
    let (summary, folder) = picked.map_err(error)?.map_err(error)?;
    if let Some(summary) = summary {
        session.summary = summary;
    }
    if let Some(folder) = folder {
        session.folder = Some(folder);
    }
    Ok(session.selection())
}
#[tauri::command]
async fn reset(app: AppHandle) -> Reply<Selection> {
    tauri::async_runtime::spawn_blocking(move || {
        let launcher = app.state::<Launcher>();
        let mut s = launcher.session.lock().unwrap();
        if !matches!(s.mode, Mode::Selection | Mode::Ready(_) | Mode::Complete) {
            return Err("Finish the current operation first.".into());
        }
        let old = std::mem::take(&mut *s);
        drop(s);
        drop(old);
        Ok(Selection::default())
    })
    .await
    .map_err(error)?
}
#[tauri::command]
async fn validate(launcher: State<'_, Launcher>, name: String) -> Reply<()> {
    let dest = launcher
        .session
        .lock()
        .unwrap()
        .destination(&name)
        .map_err(error)?;
    tauri::async_runtime::spawn_blocking(move || naming::check_available(&dest))
        .await
        .map_err(error)?
        .map_err(error)
}
fn progress(app: &AppHandle, phase: Phase) {
    app.state::<Launcher>().session.lock().unwrap().phase = Some(phase);
}
#[tauri::command]
fn phase(launcher: State<Launcher>) -> Option<Phase> {
    launcher.session.lock().unwrap().phase
}
#[tauri::command]
fn cancel(launcher: State<Launcher>) {
    let s = launcher.session.lock().unwrap();
    if matches!(s.mode, Mode::BuildingHtml | Mode::BuildingProject) {
        resource::CANCELLED.store(true, Ordering::Relaxed);
    }
}
#[tauri::command]
async fn create(app: AppHandle, name: String) -> Reply<Published> {
    let launcher = app.state::<Launcher>();
    let (files, path) = {
        let mut s = launcher.session.lock().unwrap();
        let path = s.destination(&name).map_err(error)?;
        s.mode = Mode::BuildingHtml;
        resource::CANCELLED.store(false, Ordering::Relaxed);
        (Arc::clone(&s.files), path)
    };
    let worker_app = app.clone();
    let root = launcher.scratch.clone();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        naming::check_available(&path)?;
        let inputs = files.lock().unwrap().inputs()?;
        dashboard::create(inputs, path, &root, &|p| progress(&worker_app, p))
    })
    .await
    .map_err(error)
    .and_then(|r| r.map_err(error));
    let mut s = launcher.session.lock().unwrap();
    s.phase = None;
    s.mode = Mode::Selection;
    if s.closing {
        drop(s);
        drop(outcome);
        app.exit(0);
        return Err("Closing DataDuck.".into());
    }
    let report = outcome?;
    let result = Published {
        name: crate::basename(&report.html),
        rows: report.rows,
        skipped: report.skipped,
        partial: report.partial,
        rejected_rows: report.rejected_rows,
        unavailable: report.incompatibility().map(error),
        project_name: naming::default_project(&report.html),
        project: None,
    };
    s.html = Some(report.html.clone());
    s.result = Some(result.clone());
    s.files = Default::default();
    s.summary = Selection::default();
    s.mode = Mode::Ready(Box::new(report));
    Ok(result)
}
#[tauri::command]
async fn project(app: AppHandle, name: String) -> Reply<Published> {
    let launcher = app.state::<Launcher>();
    let (mut report, dest) = {
        let mut s = launcher.session.lock().unwrap();
        let Mode::Ready(report) = &s.mode else {
            return Err("Create a dashboard first.".into());
        };
        if let Some(reason) = report.incompatibility() {
            return Err(error(reason));
        }
        if !naming::valid_project_name(&name) {
            return Err("Enter a valid Windows project folder name.".into());
        }
        let dest = crate::parent(&report.html).join(&name);
        let Mode::Ready(report) = std::mem::replace(&mut s.mode, Mode::BuildingProject) else {
            unreachable!()
        };
        resource::CANCELLED.store(false, Ordering::Relaxed);
        (report, dest)
    };
    let worker_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            naming::check_available(&dest)?;
            report.export_project(&dest, &|p| progress(&worker_app, p))
        }))
        .map_err(|_| anyhow::anyhow!("Power BI export was interrupted."))
        .and_then(|result| result);
        let launcher = worker_app.state::<Launcher>();
        let mut s = launcher.session.lock().unwrap();
        s.phase = None;
        if s.closing {
            drop(s);
            drop(report);
            worker_app.exit(0);
            return Err("Closing DataDuck.".into());
        }
        match outcome {
            Ok(path) => {
                s.mode = Mode::Complete;
                let result = s.result.as_mut().unwrap();
                result.project = Some(path);
                result.project_name = name;
                Ok(result.clone())
            }
            Err(_) if report.incompatibility().is_some() => {
                s.mode = Mode::Complete;
                let result = s.result.as_mut().unwrap();
                result.unavailable = report.incompatibility().map(error);
                Ok(result.clone())
            }
            Err(e) => {
                s.mode = Mode::Ready(report);
                Err(error(e))
            }
        }
    })
    .await
    .map_err(error)?
}
#[tauri::command]
async fn open(app: AppHandle, target: String) -> Reply<()> {
    let path = {
        let launcher = app.state::<Launcher>();
        let s = launcher.session.lock().unwrap();
        let project = s.result.as_ref().and_then(|r| r.project.as_deref());
        match target.as_str() {
            "dashboard" => s.html.as_deref(),
            "project" => project,
            "folder" => project.and_then(Path::parent),
            _ => None,
        }
        .context("Publish the file first.")
        .map_err(error)?
        .to_owned()
    };
    tauri::async_runtime::spawn_blocking(move || native::open_external(&path))
        .await
        .map_err(error)?
        .map_err(error)
}

pub fn launch() -> Result<()> {
    // Preserve the console subsystem and inherited handles on every CLI path.
    unsafe {
        windows_sys::Win32::System::Console::FreeConsole();
    }
    let result = run();
    if let Err(e) = &result {
        native::message(&format!("{e:#}"));
    }
    result
}
fn run() -> Result<()> {
    let job = Arc::new(resource::MemoryGuard::for_launcher()?);
    native::check_runtime()?;
    let app = tauri::Builder::default()
        .setup(move |app| {
            let base = app.path().app_local_data_dir()?;
            let root = base.join("sessions");
            gui_scratch::recover(&root)?;
            app.manage(Launcher {
                session: Mutex::new(Session::default()),
                scratch: root,
            });
            let window =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                    .title("DataDuck")
                    .inner_size(552.0, 482.0)
                    .min_inner_size(410.0, 420.0)
                    .data_directory(base.join("WebView2"))
                    .disable_drag_drop_handler()
                    .build()?;
            let handle = app.handle().clone();
            window.with_webview(move |webview| {
                if let Err(e) = memory::monitor(webview.environment(), job, handle.clone()) {
                    native::message(&format!("Cannot verify WebView2 memory accounting.\n{e:#}"));
                    handle.exit(1);
                }
            })?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            choose, reset, validate, phase, cancel, create, project, open
        ])
        .on_window_event(|w, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let launcher = w.state::<Launcher>();
                let mut s = launcher.session.lock().unwrap();
                if matches!(s.mode, Mode::BuildingHtml | Mode::BuildingProject) {
                    s.closing = true;
                    resource::CANCELLED.store(true, Ordering::Relaxed);
                    api.prevent_close();
                } else {
                    *s = Session::default();
                }
            }
        })
        .build(dataduck_desktop::context())?;
    app.run(|app, event| {
        if matches!(event, tauri::RunEvent::Exit) {
            if let Some(launcher) = app.try_state::<Launcher>() {
                *launcher.session.lock().unwrap() = Session::default();
            }
        }
    });
    Ok(())
}
