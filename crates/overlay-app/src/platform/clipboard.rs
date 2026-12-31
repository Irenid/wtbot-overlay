//! Bounded, non-blocking OS clipboard helpers for explicit Copy/Paste buttons in Settings and HUD Studio.

/// Maximum clipboard bytes read when pasting a config bundle or share string (2 MiB).
const MAX_CLIPBOARD_READ_BYTES: usize = 2 * 1024 * 1024;

/// Reads UTF-8 text from the OS clipboard (bounded to 2 MiB to prevent `DoS` on huge clipboards).
pub(crate) fn read_text() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        read_linux_clipboard()
    }
    #[cfg(target_os = "windows")]
    {
        read_windows_clipboard()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        None
    }
}

/// Writes UTF-8 text to the OS clipboard cleanly in the background.
pub(crate) fn write_text(text: String) {
    if text.is_empty() {
        return;
    }
    #[cfg(target_os = "linux")]
    {
        write_linux_clipboard(text);
    }
    #[cfg(target_os = "windows")]
    {
        let _ = write_windows_clipboard(&text);
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = text;
    }
}

#[cfg(target_os = "linux")]
fn run_bounded_clipboard_cmd(program: &str, args: &[&str]) -> Option<String> {
    use std::io::Read as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout
            .by_ref()
            .take(MAX_CLIPBOARD_READ_BYTES as u64)
            .read_to_end(&mut buf);
        buf
    });

    let deadline = Instant::now() + Duration::from_millis(400);
    let exited_ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break false,
        }
    };
    let bytes = reader.join().ok()?;
    if !exited_ok || bytes.is_empty() {
        return None;
    }
    String::from_utf8(bytes).ok()
}

#[cfg(target_os = "linux")]
fn read_linux_clipboard() -> Option<String> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some()
        && let Some(text) = run_bounded_clipboard_cmd("wl-paste", &["--no-newline"])
    {
        return Some(text);
    }
    if let Some(text) = run_bounded_clipboard_cmd("xclip", &["-o", "-selection", "clipboard"]) {
        return Some(text);
    }
    run_bounded_clipboard_cmd("xsel", &["--clipboard", "--output"])
}

#[cfg(target_os = "linux")]
fn write_linux_clipboard(text: String) {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    let _ = std::thread::Builder::new()
        .name("overlay-clipboard-write".to_owned())
        .spawn(move || {
            let candidates: &[(&str, &[&str])] = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                &[
                    ("wl-copy", &[]),
                    ("xclip", &["-selection", "clipboard"]),
                    ("xsel", &["--clipboard", "--input"]),
                ]
            } else {
                &[
                    ("xclip", &["-selection", "clipboard"]),
                    ("xsel", &["--clipboard", "--input"]),
                    ("wl-copy", &[]),
                ]
            };
            for &(prog, args) in candidates {
                if let Ok(mut child) = Command::new(prog)
                    .args(args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(text.as_bytes());
                    }
                    let _ = child.wait();
                    return;
                }
            }
        });
}

#[cfg(target_os = "windows")]
fn read_windows_clipboard() -> Option<String> {
    use windows::Win32::Foundation::{HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    const CF_UNICODETEXT: u32 = 13;

    // SAFETY: Standard Win32 clipboard sequence; `CloseClipboard` is always called on open.
    unsafe {
        if OpenClipboard(HWND::default()).is_err() {
            return None;
        }
        let result = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
            let hglobal = HGLOBAL(handle.0);
            let byte_len = GlobalSize(hglobal).min(MAX_CLIPBOARD_READ_BYTES);
            if byte_len < 2 {
                return None;
            }
            let ptr = GlobalLock(hglobal).cast::<u16>();
            if ptr.is_null() {
                return None;
            }
            let u16_len = byte_len / 2;
            let slice = std::slice::from_raw_parts(ptr, u16_len);
            let nul_pos = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            let text = String::from_utf16_lossy(&slice[..nul_pos]);
            let _ = GlobalUnlock(hglobal);
            if text.is_empty() { None } else { Some(text) }
        })();
        let _ = CloseClipboard();
        result
    }
}

#[cfg(target_os = "windows")]
fn write_windows_clipboard(text: &str) -> Result<(), String> {
    use windows::Win32::Foundation::{HANDLE, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len().saturating_mul(2);

    // SAFETY: Standard Win32 `GlobalAlloc` + `SetClipboardData`; ownership transfers to OS on success.
    unsafe {
        OpenClipboard(HWND::default()).map_err(|e| format!("OpenClipboard failed: {e}"))?;
        let res = (|| {
            let _ = EmptyClipboard();
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len)
                .map_err(|e| format!("GlobalAlloc failed: {e}"))?;
            let ptr = GlobalLock(hmem).cast::<u16>();
            if ptr.is_null() {
                return Err("GlobalLock returned null".to_owned());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(hmem);
            SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0))
                .map_err(|e| format!("SetClipboardData failed: {e}"))?;
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
}
