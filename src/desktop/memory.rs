use super::native;
use crate::resource::MemoryGuard;
use anyhow::{ensure, Result};
use std::sync::Arc;
use tauri::AppHandle;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Environment, ICoreWebView2Environment8,
};
use webview2_com::ProcessInfosChangedEventHandler;
use windows::core::Interface;

fn process_ids(environment: &ICoreWebView2Environment8) -> Result<Vec<i32>> {
    unsafe {
        let processes = environment.GetProcessInfos()?;
        let mut count = 0;
        processes.Count(&mut count)?;
        (0..count)
            .map(|index| {
                let mut pid = 0;
                processes.GetValueAtIndex(index)?.ProcessId(&mut pid)?;
                ensure!(pid > 0, "WebView2 reported an invalid process ID");
                Ok(pid)
            })
            .collect()
    }
}

fn verify(environment: &ICoreWebView2Environment8, job: &MemoryGuard) -> Result<usize> {
    let pids = process_ids(environment)?;
    for &pid in &pids {
        match job.contains(pid as u32) {
            Ok(true) => (),
            Ok(false) => anyhow::bail!("WebView2 process {pid} is outside the DataDuck memory job"),
            // An exiting utility can disappear between enumeration and OpenProcess.
            Err(e) => {
                if process_ids(environment)?.contains(&pid) {
                    return Err(e);
                }
            }
        }
    }
    Ok(pids.len())
}

pub fn monitor(env: ICoreWebView2Environment, job: Arc<MemoryGuard>, app: AppHandle) -> Result<()> {
    let env: ICoreWebView2Environment8 = env.cast()?;
    ensure!(
        verify(&env, &job)? > 0,
        "WebView2 has not reported its browser process"
    );
    // Later notifications include an empty list when the last browser exits.
    let handler = ProcessInfosChangedEventHandler::create(Box::new(move |env, _| {
        if let Some(env) = env {
            let result = env
                .cast()
                .map_err(anyhow::Error::from)
                .and_then(|env| verify(&env, &job));
            if let Err(e) = result {
                native::message(&format!("Cannot verify WebView2 memory accounting.\n{e:#}"));
                app.exit(1);
            }
        }
        Ok(())
    }));
    unsafe {
        env.add_ProcessInfosChanged(&handler, &mut 0)?;
    }
    Ok(())
}
