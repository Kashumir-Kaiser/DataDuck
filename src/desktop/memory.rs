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

fn verify(environment: &ICoreWebView2Environment8, job: &MemoryGuard) -> Result<()> {
    unsafe {
        let processes = environment.GetProcessInfos()?;
        let mut count = 0;
        processes.Count(&mut count)?;
        ensure!(count > 0, "WebView2 has not reported its browser process");
        for index in 0..count {
            let process = processes.GetValueAtIndex(index)?;
            let mut pid = 0;
            process.ProcessId(&mut pid)?;
            ensure!(
                pid > 0 && job.contains(pid as u32)?,
                "WebView2 process {pid} is outside the DataDuck memory job"
            );
        }
    }
    Ok(())
}

pub fn monitor(env: ICoreWebView2Environment, job: Arc<MemoryGuard>, app: AppHandle) -> Result<()> {
    let env: ICoreWebView2Environment8 = env.cast()?;
    verify(&env, &job)?;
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
