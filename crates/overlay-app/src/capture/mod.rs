//! Native GPU / compositor `Tab` scoreboard capture backends + lossless PNG encoding.
//!
//! Captured frames retain the full War Thunder window (top-left mission header +
//! nation flags above enemy rows) and pass `overlay_core::capture_verify` before
//! encoding/uploading lossless RGB PNG to `POST /api/overlay/v1/scout-image`.

#[cfg(target_os = "linux")]
pub(crate) mod linux_wayland;
#[cfg(target_os = "linux")]
pub(crate) mod linux_x11;
#[cfg(target_os = "windows")]
pub(crate) mod win_wgc;

#[cfg(target_os = "linux")]
use std::io::Cursor;
use std::time::{SystemTime, UNIX_EPOCH};

use overlay_core::capture_verify::looks_like_scoreboard;
use overlay_core::config::{ClientConfig, OverlayBackend};
#[cfg(target_os = "linux")]
use overlay_core::protocol::DEFAULT_PROXY_CHUNK_BYTES;
use overlay_core::protocol::MAX_SCOUT_IMAGE_BYTES;

/// Native screen capture implementation chosen for the active platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaptureBackendKind {
    WindowsGraphicsCapture,
    LinuxX11Shm,
    LinuxWaylandCompositor,
}

/// Verified lossless PNG ready to upload to `/api/overlay/v1/scout-image`.
#[derive(Debug, Clone)]
pub(crate) struct VerifiedScoreboardPng {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) png_bytes: Vec<u8>,
    pub(crate) captured_at_ms: u64,
    pub(crate) looks_like_table: bool,
}

/// Selects the default capture backend corresponding to the resolved overlay backend
/// (inspecting Linux session env vars when running in `NoOverlay` / `Auto` mode).
pub(crate) fn default_capture_backend(backend: OverlayBackend) -> CaptureBackendKind {
    match backend {
        OverlayBackend::Win32 => CaptureBackendKind::WindowsGraphicsCapture,
        OverlayBackend::LinuxX11 => CaptureBackendKind::LinuxX11Shm,
        OverlayBackend::LinuxWayland => CaptureBackendKind::LinuxWaylandCompositor,
        OverlayBackend::NoOverlay | OverlayBackend::Auto | OverlayBackend::Windowed => {
            #[cfg(target_os = "windows")]
            {
                CaptureBackendKind::WindowsGraphicsCapture
            }
            #[cfg(target_os = "linux")]
            {
                let is_wayland = std::env::var("XDG_SESSION_TYPE")
                    .is_ok_and(|s| s.eq_ignore_ascii_case("wayland"))
                    || std::env::var("WAYLAND_DISPLAY").is_ok_and(|v| !v.is_empty())
                    || std::env::var("GAMESCOPE_WAYLAND_DISPLAY").is_ok_and(|v| !v.is_empty());
                if is_wayland {
                    CaptureBackendKind::LinuxWaylandCompositor
                } else {
                    CaptureBackendKind::LinuxX11Shm
                }
            }
            #[cfg(not(any(target_os = "windows", target_os = "linux")))]
            {
                CaptureBackendKind::LinuxWaylandCompositor
            }
        }
    }
}

pub(crate) fn now_unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |d| {
        u64::try_from(d.as_millis()).unwrap_or(u64::MAX).max(1)
    })
}

/// Decodes a lossless PNG into RGBA bytes for fast local `edge_profile` verification.
#[cfg(target_os = "linux")]
pub(crate) fn decode_png_rgba(png_bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let mut decoder = png::Decoder::new(Cursor::new(png_bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|err| format!("invalid PNG header: {err}"))?;
    let mut buf = vec![0_u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|err| format!("PNG decode error: {err}"))?;
    let raw = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => raw.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for &g in raw {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for chunk in raw.as_chunks::<2>().0 {
                out.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            out
        }
        png::ColorType::Indexed => return Err("unexpected indexed PNG after EXPAND".to_owned()),
    };
    Ok((info.width, info.height, rgba))
}

/// Raw captured frame returned immediately after screen grab so the overlay can
/// unhide BEFORE CPU-intensive PNG decoding, scoreboard verification, and re-encoding.
pub(crate) enum RawCapturedFrame {
    #[cfg(target_os = "linux")]
    EncodedPng(Vec<u8>),
    Rgba {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
}

/// 2x box-filter downscale for extreme noisy 4K+ frames that still exceed `MAX_SCOUT_IMAGE_BYTES`.
fn downscale_rgba_half(width: u32, height: u32, rgba: &[u8]) -> (u32, u32, Vec<u8>) {
    let nw = (width / 2).max(1);
    let nh = (height / 2).max(1);
    let w = width as usize;
    let mut out = Vec::with_capacity((nw * nh * 4) as usize);
    for y in 0..nh as usize {
        let sy = y * 2;
        for x in 0..nw as usize {
            let sx = x * 2;
            let mut sum = [0_u32; 3];
            for dy in 0..2 {
                let py = (sy + dy).min(height as usize - 1);
                for dx in 0..2 {
                    let px = (sx + dx).min(w - 1);
                    let idx = (py * w + px) * 4;
                    sum[0] += u32::from(rgba[idx]);
                    sum[1] += u32::from(rgba[idx + 1]);
                    sum[2] += u32::from(rgba[idx + 2]);
                }
            }
            #[allow(clippy::cast_possible_truncation)]
            out.extend_from_slice(&[
                (sum[0] / 4) as u8,
                (sum[1] / 4) as u8,
                (sum[2] / 4) as u8,
                255,
            ]);
        }
    }
    (nw, nh, out)
}

/// Encodes opaque RGBA pixels into a fast, bit-exact lossless RGB PNG (no useless alpha channel).
/// Starts with `Compression::Fast` + `FilterType::Sub` (~5x faster time-to-wire while remaining
/// 100% lossless for OCR and nation flags) and automatically falls back to `Default` / `Best`
/// adaptive Paeth (and 2x downscale on ultra-high-res noisy frames) only if above `MAX_SCOUT_IMAGE_BYTES`.
pub(crate) fn encode_rgba_as_rgb_png(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<Vec<u8>, String> {
    let mut rgb = Vec::with_capacity((rgba.len() / 4) * 3);
    for px in rgba.as_chunks::<4>().0 {
        rgb.extend_from_slice(&[px[0], px[1], px[2]]);
    }
    let quick = encode_rgb_png_with_level(
        width,
        height,
        &rgb,
        png::Compression::Fast,
        png::FilterType::Sub,
        png::AdaptiveFilterType::NonAdaptive,
    )?;
    if quick.len() <= MAX_SCOUT_IMAGE_BYTES {
        return Ok(quick);
    }
    let default = encode_rgb_png_with_level(
        width,
        height,
        &rgb,
        png::Compression::Default,
        png::FilterType::Paeth,
        png::AdaptiveFilterType::Adaptive,
    )?;
    if default.len() <= MAX_SCOUT_IMAGE_BYTES {
        return Ok(default);
    }
    let best = encode_rgb_png_with_level(
        width,
        height,
        &rgb,
        png::Compression::Best,
        png::FilterType::Paeth,
        png::AdaptiveFilterType::Adaptive,
    )?;
    if best.len() <= MAX_SCOUT_IMAGE_BYTES {
        return Ok(best);
    }
    if width >= 2560 && height >= 1440 {
        let (dw, dh, down_rgba) = downscale_rgba_half(width, height, rgba);
        let mut down_rgb = Vec::with_capacity((down_rgba.len() / 4) * 3);
        for px in down_rgba.as_chunks::<4>().0 {
            down_rgb.extend_from_slice(&[px[0], px[1], px[2]]);
        }
        let compact = encode_rgb_png_with_level(
            dw,
            dh,
            &down_rgb,
            png::Compression::Default,
            png::FilterType::Paeth,
            png::AdaptiveFilterType::Adaptive,
        )?;
        if compact.len() <= MAX_SCOUT_IMAGE_BYTES {
            return Ok(compact);
        }
    }
    let mib_tenths = (best.len() * 10) / (1024 * 1024);
    Err(format!(
        "captured PNG ({}.{} MiB) exceeds {} MiB limit",
        mib_tenths / 10,
        mib_tenths % 10,
        MAX_SCOUT_IMAGE_BYTES / (1024 * 1024)
    ))
}

fn encode_rgb_png_with_level(
    width: u32,
    height: u32,
    rgb: &[u8],
    compression: png::Compression,
    filter: png::FilterType,
    adaptive: png::AdaptiveFilterType,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(compression);
        encoder.set_filter(filter);
        encoder.set_adaptive_filter(adaptive);
        let mut writer = encoder
            .write_header()
            .map_err(|err| format!("PNG header write failed: {err}"))?;
        writer
            .write_image_data(rgb)
            .map_err(|err| format!("PNG encode failed: {err}"))?;
    }
    Ok(out)
}

/// Phase 1: grabs only the raw War Thunder window pixels (so caller can unhide overlay immediately).
pub(crate) async fn capture_raw_frame(
    backend: OverlayBackend,
    config: &ClientConfig,
    require_wt_focus: bool,
) -> Result<RawCapturedFrame, String> {
    match default_capture_backend(backend) {
        CaptureBackendKind::LinuxWaylandCompositor => {
            #[cfg(target_os = "linux")]
            {
                let png_bytes =
                    linux_wayland::capture_wayland_png(config, require_wt_focus).await?;
                Ok(RawCapturedFrame::EncodedPng(png_bytes))
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (config, require_wt_focus);
                Err("Wayland capture unavailable on this OS".to_owned())
            }
        }
        CaptureBackendKind::LinuxX11Shm => {
            #[cfg(target_os = "linux")]
            {
                let _ = config;
                let (width, height, rgba) = tokio::task::spawn_blocking(move || {
                    linux_x11::capture_x11_rgba(require_wt_focus)
                })
                .await
                .map_err(|err| format!("capture worker failed: {err}"))??;
                Ok(RawCapturedFrame::Rgba {
                    width,
                    height,
                    rgba,
                })
            }
            #[cfg(not(target_os = "linux"))]
            {
                let _ = (config, require_wt_focus);
                Err("X11 capture unavailable on this OS".to_owned())
            }
        }
        CaptureBackendKind::WindowsGraphicsCapture => {
            #[cfg(target_os = "windows")]
            {
                let _ = config;
                let (width, height, rgba) = tokio::task::spawn_blocking(move || {
                    win_wgc::capture_windows_rgba(require_wt_focus)
                })
                .await
                .map_err(|err| format!("capture worker failed: {err}"))??;
                Ok(RawCapturedFrame::Rgba {
                    width,
                    height,
                    rgba,
                })
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = (config, require_wt_focus);
                Err("Windows capture unavailable on this OS".to_owned())
            }
        }
    }
}

/// Phase 2: decodes (if needed), verifies `looks_like_scoreboard`, and encodes lossless RGB PNG
/// off the async runtime while the overlay is already visible again.
pub(crate) async fn verify_and_encode_raw_frame(
    raw: RawCapturedFrame,
    need_png_if_not_table: bool,
) -> Result<VerifiedScoreboardPng, String> {
    tokio::task::spawn_blocking(move || match raw {
        #[cfg(target_os = "linux")]
        RawCapturedFrame::EncodedPng(png_bytes) => {
            let (width, height, rgba) = decode_png_rgba(&png_bytes)?;
            let looks_like_table = looks_like_scoreboard(&rgba, width as usize, height as usize);
            let final_png = if (looks_like_table || need_png_if_not_table)
                && png_bytes.len() > DEFAULT_PROXY_CHUNK_BYTES
            {
                match encode_rgba_as_rgb_png(width, height, &rgba) {
                    Ok(compact) if compact.len() < png_bytes.len() => compact,
                    Ok(_) | Err(_) if png_bytes.len() <= MAX_SCOUT_IMAGE_BYTES => png_bytes,
                    Ok(compact) => compact,
                    Err(err) => return Err(err),
                }
            } else if looks_like_table || need_png_if_not_table {
                png_bytes
            } else {
                Vec::new()
            };
            Ok(VerifiedScoreboardPng {
                width,
                height,
                png_bytes: final_png,
                captured_at_ms: now_unix_ms(),
                looks_like_table,
            })
        }
        RawCapturedFrame::Rgba {
            width,
            height,
            rgba,
        } => {
            let looks_like_table = looks_like_scoreboard(&rgba, width as usize, height as usize);
            let png_bytes = if looks_like_table || need_png_if_not_table {
                encode_rgba_as_rgb_png(width, height, &rgba)?
            } else {
                Vec::new()
            };
            Ok(VerifiedScoreboardPng {
                width,
                height,
                png_bytes,
                captured_at_ms: now_unix_ms(),
                looks_like_table,
            })
        }
    })
    .await
    .map_err(|err| format!("capture worker failed: {err}"))?
}

/// Captures the full War Thunder window, runs `looks_like_scoreboard` off the async runtime,
/// and encodes a compact lossless RGB PNG (skipping PNG encoding on non-table frames unless requested).
pub(crate) async fn capture_war_thunder_png(
    backend: OverlayBackend,
    config: &ClientConfig,
    require_wt_focus: bool,
    need_png_if_not_table: bool,
) -> Result<VerifiedScoreboardPng, String> {
    let raw = capture_raw_frame(backend, config, require_wt_focus).await?;
    verify_and_encode_raw_frame(raw, need_png_if_not_table).await
}
