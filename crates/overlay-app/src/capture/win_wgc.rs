//! Windows scoreboard capture targeting strictly War Thunder's window (`aces.exe` `HWND`).
//!
//! Never captures arbitrary desktop windows (Discord, browser, or the overlay itself).
//! Tries `PrintWindow(PW_RENDERFULLCONTENT)` first and falls back to `BitBlt` over War
//! Thunder's exact screen rectangle when DX12/Vulkan returns a blank surface (our overlay
//! is already hidden via `capture_hidden` before capture starts).

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, ClientToScreen, CreateCompatibleBitmap,
    CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, HGDIOBJ,
    ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PW_CLIENTONLY, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, PW_RENDERFULLCONTENT};

use crate::platform::win32::find_war_thunder_hwnd;

fn frame_is_all_black(bgra: &[u8]) -> bool {
    bgra.as_chunks::<4>()
        .0
        .iter()
        .step_by(37)
        .all(|px| px[0] == 0 && px[1] == 0 && px[2] == 0)
}

/// Captures War Thunder's window on Windows into raw RGBA bytes (verified before PNG encoding).
pub(crate) fn capture_windows_rgba(require_wt_focus: bool) -> Result<(u32, u32, Vec<u8>), String> {
    let hwnd = find_war_thunder_hwnd(require_wt_focus)?;

    // SAFETY: Standard read-only Win32 GDI capture on a verified live `aces.exe` HWND
    // with explicit validation and cleanup of every GDI handle on all paths.
    unsafe {
        // Capture strictly the client area (excluding window titlebar and invisible DWM shadow
        // borders that would otherwise shift Tab scoreboard OCR coordinates).
        let mut rect = RECT::default();
        GetClientRect(hwnd, &raw mut rect).map_err(|err| format!("GetClientRect failed: {err}"))?;
        let mut origin = POINT {
            x: rect.left,
            y: rect.top,
        };
        if !ClientToScreen(hwnd, &raw mut origin).as_bool() {
            return Err("ClientToScreen failed".to_owned());
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width < 64 || height < 64 {
            return Err("War Thunder window is minimized or too small".to_owned());
        }
        let width_u32 = u32::try_from(width).map_err(|_| "invalid window width".to_owned())?;
        let height_u32 = u32::try_from(height).map_err(|_| "invalid window height".to_owned())?;

        let hdc_screen = GetDC(HWND::default());
        if hdc_screen.is_invalid() {
            return Err("GetDC(desktop) failed".to_owned());
        }
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        if hdc_mem.is_invalid() {
            let _ = ReleaseDC(HWND::default(), hdc_screen);
            return Err("CreateCompatibleDC failed".to_owned());
        }
        let hbm = CreateCompatibleBitmap(hdc_screen, width, height);
        if hbm.is_invalid() {
            let _ = DeleteDC(hdc_mem);
            let _ = ReleaseDC(HWND::default(), hdc_screen);
            return Err("CreateCompatibleBitmap failed".to_owned());
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: u32::try_from(std::mem::size_of::<BITMAPINFOHEADER>()).unwrap_or(40),
                biWidth: width,
                biHeight: -height, // top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let buf_len = usize::try_from(width)
            .ok()
            .and_then(|w| usize::try_from(height).ok().and_then(|h| w.checked_mul(h)))
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "window dimensions overflow buffer size".to_owned())?;
        let mut bgra = vec![0_u8; buf_len];

        // MSDN requires `hbm` NOT to be selected into a DC when calling `GetDIBits`.
        let old = SelectObject(hdc_mem, HGDIOBJ(hbm.0));
        let printed = PrintWindow(
            hwnd,
            hdc_mem,
            PRINT_WINDOW_FLAGS(PW_CLIENTONLY.0 | PW_RENDERFULLCONTENT),
        )
        .as_bool();
        let _ = SelectObject(hdc_mem, old);

        let mut scanlines = if printed {
            GetDIBits(
                hdc_mem,
                hbm,
                0,
                height_u32,
                Some(bgra.as_mut_ptr().cast()),
                &raw mut bmi,
                DIB_RGB_COLORS,
            )
        } else {
            0
        };

        // DX12/Vulkan borderless War Thunder can return all-black from PrintWindow; fall back to
        // desktop BitBlt at War Thunder's exact client-area screen coordinates.
        if scanlines == 0 || frame_is_all_black(&bgra) {
            let old2 = SelectObject(hdc_mem, HGDIOBJ(hbm.0));
            let blitted = BitBlt(
                hdc_mem, 0, 0, width, height, hdc_screen, origin.x, origin.y, SRCCOPY,
            )
            .is_ok();
            let _ = SelectObject(hdc_mem, old2);
            if blitted {
                scanlines = GetDIBits(
                    hdc_mem,
                    hbm,
                    0,
                    height_u32,
                    Some(bgra.as_mut_ptr().cast()),
                    &raw mut bmi,
                    DIB_RGB_COLORS,
                );
            }
        }

        let _ = DeleteObject(HGDIOBJ(hbm.0));
        let _ = DeleteDC(hdc_mem);
        let _ = ReleaseDC(HWND::default(), hdc_screen);

        if scanlines == 0 {
            return Err("Win32 capture returned no pixels".to_owned());
        }

        let mut rgba = Vec::with_capacity(bgra.len());
        for px in bgra.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
        }
        Ok((width_u32, height_u32, rgba))
    }
}
