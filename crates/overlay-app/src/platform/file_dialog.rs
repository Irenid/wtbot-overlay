//! Async native OS file chooser dialogs (never called on the GPU render thread).
//!
//! - **Linux:** XDG Desktop Portal `FileChooser` (`ashpd`) with `.wtov.json` / `.json` filter.
//! - **Windows:** native `IFileOpenDialog` / `IFileSaveDialog` COM dialogs (`Win32_UI_Shell`)
//!   with zero PowerShell invocations.

use std::path::PathBuf;

/// Opens a native file picker for importing `.wtov.json` or `settings.json` files.
pub(crate) async fn pick_import_file() -> Result<Option<PathBuf>, String> {
    #[cfg(target_os = "linux")]
    {
        pick_linux_open_file().await
    }
    #[cfg(target_os = "windows")]
    {
        tokio::task::spawn_blocking(pick_windows_open_file)
            .await
            .map_err(|err| format!("file dialog task failed: {err}"))?
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        Err(
            "Native file picker is not available on this OS; paste JSON/wtov1 code instead."
                .to_owned(),
        )
    }
}

/// Opens a native save dialog for exporting a `.wtov.json` file.
pub(crate) async fn pick_export_file(suggested_name: String) -> Result<Option<PathBuf>, String> {
    #[cfg(target_os = "linux")]
    {
        pick_linux_save_file(suggested_name).await
    }
    #[cfg(target_os = "windows")]
    {
        tokio::task::spawn_blocking(move || pick_windows_save_file(&suggested_name))
            .await
            .map_err(|err| format!("save dialog task failed: {err}"))?
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = suggested_name;
        Err("Native file dialog is not available on this OS.".to_owned())
    }
}

#[cfg(target_os = "linux")]
async fn pick_linux_open_file() -> Result<Option<PathBuf>, String> {
    use ashpd::desktop::file_chooser::{FileFilter, OpenFileRequest};

    let filter = FileFilter::new("WTBot Overlay Config (*.wtov.json, *.json)")
        .glob("*.wtov.json")
        .glob("*.json");
    let response = OpenFileRequest::default()
        .title("Import WTBot Overlay Settings or Fragment")
        .accept_label("Import")
        .multiple(false)
        .filter(filter)
        .send()
        .await
        .map_err(|err| format!("portal file dialog unavailable: {err}"))?
        .response();

    match response {
        Ok(files) => Ok(files.uris().first().and_then(|uri| uri.to_file_path().ok())),
        Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) => Ok(None),
        Err(err) => Err(format!("file dialog failed: {err}")),
    }
}

#[cfg(target_os = "linux")]
async fn pick_linux_save_file(suggested_name: String) -> Result<Option<PathBuf>, String> {
    use ashpd::desktop::file_chooser::{FileFilter, SaveFileRequest};

    let filter = FileFilter::new("WTBot Overlay Config (*.wtov.json, *.json)")
        .glob("*.wtov.json")
        .glob("*.json");
    let response = SaveFileRequest::default()
        .title("Export WTBot Overlay Settings")
        .accept_label("Export")
        .current_name(suggested_name.as_str())
        .filter(filter)
        .send()
        .await
        .map_err(|err| format!("portal save dialog unavailable: {err}"))?
        .response();

    match response {
        Ok(files) => Ok(files.uris().first().and_then(|uri| uri.to_file_path().ok())),
        Err(ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled)) => Ok(None),
        Err(err) => Err(format!("save dialog failed: {err}")),
    }
}

#[cfg(target_os = "windows")]
fn pick_windows_open_file() -> Result<Option<PathBuf>, String> {
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH,
    };
    use windows::core::{IUnknown, w};

    // SAFETY: Standard STA COM lifetime for `IFileOpenDialog` on a dedicated blocking thread;
    // `CoUninitialize` balances `CoInitializeEx` and `CoTaskMemFree` frees `GetDisplayName`.
    unsafe {
        let init_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let did_init = init_hr.is_ok();
        let res = (|| -> Result<Option<PathBuf>, String> {
            let dialog: IFileOpenDialog =
                CoCreateInstance(&FileOpenDialog, None::<&IUnknown>, CLSCTX_ALL)
                    .map_err(|e| format!("failed to create FileOpenDialog: {e}"))?;
            let specs = [
                COMDLG_FILTERSPEC {
                    pszName: w!("WTBot Overlay Config (*.wtov.json; *.json)"),
                    pszSpec: w!("*.wtov.json;*.json"),
                },
                COMDLG_FILTERSPEC {
                    pszName: w!("All Files (*.*)"),
                    pszSpec: w!("*.*"),
                },
            ];
            let _ = dialog.SetFileTypes(&specs);
            let _ = dialog.SetOptions(FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST);
            match dialog.Show(HWND::default()) {
                Ok(()) => {}
                Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
                Err(e) => return Err(format!("open dialog failed: {e}")),
            }
            let item = dialog
                .GetResult()
                .map_err(|e| format!("GetResult failed: {e}"))?;
            let pwstr = item
                .GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(|e| format!("GetDisplayName failed: {e}"))?;
            let path_str = pwstr
                .to_string()
                .map_err(|e| format!("invalid path encoding: {e}"))?;
            CoTaskMemFree(Some(pwstr.0.cast()));
            Ok(Some(PathBuf::from(path_str)))
        })();
        if did_init {
            CoUninitialize();
        }
        res
    }
}

#[cfg(target_os = "windows")]
fn pick_windows_save_file(suggested_name: &str) -> Result<Option<PathBuf>, String> {
    use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    };
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FileSaveDialog, IFileSaveDialog,
        SIGDN_FILESYSPATH,
    };
    use windows::core::{IUnknown, PCWSTR, w};

    let wide_name: Vec<u16> = suggested_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: Standard STA COM lifetime for `IFileSaveDialog` on a dedicated blocking thread;
    // `wide_name` stays alive across `SetFileName` and `CoTaskMemFree` frees `GetDisplayName`.
    unsafe {
        let init_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let did_init = init_hr.is_ok();
        let res = (|| -> Result<Option<PathBuf>, String> {
            let dialog: IFileSaveDialog =
                CoCreateInstance(&FileSaveDialog, None::<&IUnknown>, CLSCTX_ALL)
                    .map_err(|e| format!("failed to create FileSaveDialog: {e}"))?;
            let specs = [
                COMDLG_FILTERSPEC {
                    pszName: w!("WTBot Overlay Config (*.wtov.json)"),
                    pszSpec: w!("*.wtov.json"),
                },
                COMDLG_FILTERSPEC {
                    pszName: w!("JSON (*.json)"),
                    pszSpec: w!("*.json"),
                },
            ];
            let _ = dialog.SetFileTypes(&specs);
            let _ = dialog.SetDefaultExtension(w!("wtov.json"));
            let _ = dialog.SetFileName(PCWSTR(wide_name.as_ptr()));
            let _ = dialog.SetOptions(FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT);
            match dialog.Show(HWND::default()) {
                Ok(()) => {}
                Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
                Err(e) => return Err(format!("save dialog failed: {e}")),
            }
            let item = dialog
                .GetResult()
                .map_err(|e| format!("GetResult failed: {e}"))?;
            let pwstr = item
                .GetDisplayName(SIGDN_FILESYSPATH)
                .map_err(|e| format!("GetDisplayName failed: {e}"))?;
            let path_str = pwstr
                .to_string()
                .map_err(|e| format!("invalid path encoding: {e}"))?;
            CoTaskMemFree(Some(pwstr.0.cast()));
            Ok(Some(PathBuf::from(path_str)))
        })();
        if did_init {
            CoUninitialize();
        }
        res
    }
}
