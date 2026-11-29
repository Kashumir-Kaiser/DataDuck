//! Explorer owns the modal picker. Its acceptance callback examines paths only.
use crate::{basename, supported};
use anyhow::{ensure, Result};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use windows::core::{implement, w, Error, Interface, Ref, BSTR, HSTRING, PCWSTR};
use windows::Win32::Foundation::{ERROR_CANCELLED, HWND, S_FALSE};
use windows::Win32::System::Com::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{Common::COMDLG_FILTERSPEC, *};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_ICONINFORMATION, MB_OK,
};

struct Apartment;
impl Apartment {
    fn start() -> windows::core::Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

pub fn message(text: &str) {
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            w!("DataDuck"),
            MB_ICONERROR | MB_OK,
        );
    }
}

fn path_of(item: &IShellItem) -> windows::core::Result<PathBuf> {
    unsafe {
        let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = OsString::from_wide(name.as_wide());
        CoTaskMemFree(Some(name.0.cast()));
        Ok(path.into())
    }
}

#[implement(IFileDialogEvents)]
struct FileEvents(HWND);
impl IFileDialogEvents_Impl for FileEvents_Impl {
    fn OnFileOk(&self, dialog: Ref<IFileDialog>) -> windows::core::Result<()> {
        let valid = (|| -> windows::core::Result<bool> {
            let open: IFileOpenDialog = dialog.ok()?.cast()?;
            unsafe {
                let items = open.GetResults()?;
                let count = items.GetCount()?;
                for i in 0..count {
                    let path = path_of(&items.GetItemAt(i)?)?;
                    if !supported(&path) || basename(&path).starts_with("~$") {
                        return Ok(false);
                    }
                }
                Ok(count > 0)
            }
        })();
        if valid == Ok(true) {
            return Ok(());
        }
        unsafe {
            MessageBoxW(Some(self.0), w!("Choose .xlsx, .csv or .tsv files. Excel temporary files beginning with ~$ cannot be selected."), w!("DataDuck"), MB_OK | MB_ICONINFORMATION);
        }
        Err(Error::from_hresult(S_FALSE))
    }
    fn OnFolderChanging(
        &self,
        _: Ref<IFileDialog>,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnFolderChange(&self, _: Ref<IFileDialog>) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnSelectionChange(&self, _: Ref<IFileDialog>) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnTypeChange(&self, _: Ref<IFileDialog>) -> windows::core::Result<()> {
        Ok(())
    }
    fn OnShareViolation(
        &self,
        _: Ref<IFileDialog>,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<FDE_SHAREVIOLATION_RESPONSE> {
        Ok(FDESVR_DEFAULT)
    }
    fn OnOverwrite(
        &self,
        _: Ref<IFileDialog>,
        _: Ref<IShellItem>,
    ) -> windows::core::Result<FDE_OVERWRITE_RESPONSE> {
        Ok(FDEOR_DEFAULT)
    }
}

pub fn choose(owner: isize, folder: bool) -> Result<Vec<PathBuf>> {
    let _apartment = Apartment::start()?;
    let owner = HWND(owner as _);
    unsafe {
        let open: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let options = FOS_FORCEFILESYSTEM
            | FOS_PATHMUSTEXIST
            | FOS_NOCHANGEDIR
            | if folder {
                FOS_PICKFOLDERS
            } else {
                FOS_FILEMUSTEXIST | FOS_ALLOWMULTISELECT
            };
        open.SetOptions(open.GetOptions()? | options)?;
        let mut cookie = None;
        if !folder {
            open.SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: w!("Excel, CSV and TSV"),
                pszSpec: w!("*.xlsx;*.csv;*.tsv"),
            }])?;
            let events: IFileDialogEvents = FileEvents(owner).into();
            cookie = Some(open.Advise(&events)?);
        }
        let result = open.Show(Some(owner));
        if let Some(cookie) = cookie {
            open.Unadvise(cookie)?;
        }
        if let Err(e) = result {
            if e.code() == ERROR_CANCELLED.to_hresult() {
                return Ok(vec![]);
            }
            return Err(e.into());
        }
        let items = open.GetResults()?;
        let mut paths = Vec::new();
        let mut bytes = 0usize;
        for i in 0..items.GetCount()? {
            let path = path_of(&items.GetItemAt(i)?)?;
            bytes = bytes.saturating_add(384 + path.capacity() * 3);
            ensure!(
                bytes <= crate::discovery::MANIFEST_BUDGET,
                "Input path manifest exceeds 48 MiB."
            );
            paths.push(path);
        }
        Ok(paths)
    }
}

/// Dispatch through the existing Explorer desktop process so the user's browser
/// or Power BI Desktop does not inherit the launcher's memory job.
pub fn open_external(path: &Path) -> Result<()> {
    let _apartment = Apartment::start()?;
    unsafe {
        let shell: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
        let empty = VARIANT::default();
        let desktop = shell.FindWindowSW(&empty, &empty, SWC_DESKTOP, &mut 0, SWFO_NEEDDISPATCH)?;
        let services: IServiceProvider = desktop.cast()?;
        let browser: IShellBrowser = services.QueryService(&SID_STopLevelBrowser)?;
        let view = browser.QueryActiveShellView()?;
        let background: IDispatch = view.GetItemObject(SVGIO_BACKGROUND)?;
        let folder: IShellFolderViewDual = background.cast()?;
        let dispatch: IShellDispatch2 = folder.Application()?.cast()?;
        let value = path.to_string_lossy();
        let value = if let Some(unc) = value.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else {
            value.trim_start_matches(r"\\?\").to_owned()
        };
        dispatch.ShellExecute(&BSTR::from(value), &empty, &empty, &empty, &empty)?;
    }
    Ok(())
}

pub fn check_runtime() -> Result<()> {
    use webview2_com::Microsoft::Web::WebView2::Win32::GetAvailableCoreWebView2BrowserVersionString;
    let mut version = windows::core::PWSTR::null();
    unsafe {
        if GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version).is_err() {
            anyhow::bail!("Install Microsoft Edge WebView2 Evergreen Runtime to open DataDuck.\n\nhttps://developer.microsoft.com/microsoft-edge/webview2/");
        }
        CoTaskMemFree(Some(version.0.cast()));
    }
    Ok(())
}
