//! Embeds standard Windows PE metadata (`VS_VERSION_INFO`), application manifest
//! (`asInvoker`, Windows 10/11 compatibility, `PerMonitorV2` DPI awareness, long-path awareness),
//! and tactical reticle icons (`RT_GROUP_ICON` + `RT_ICON` 32x32 & 64x64 PNG) into the
//! `wtbot-overlay.exe` binary on Windows MSVC targets without requiring external crates or `rc.exe`.

use std::env;
use std::fs;
use std::path::PathBuf;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
const RT_MANIFEST: u16 = 24;

const LANG_EN_US: u16 = 0x0409;
const MEM_FLAGS_DISCARDABLE: u16 = 0x1030;
const MEM_FLAGS_PURE: u16 = 0x0030;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_owned());
    let (major, minor, patch) = parse_version_triple(&version);
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR must be set"));
    let res_path = out_dir.join("wtbot-overlay.res");

    let res_bytes = build_windows_res(&version, major, minor, patch);
    fs::write(&res_path, res_bytes).expect("failed to write Windows .res file");

    // Disable automatic default manifest generation so our embedded RT_MANIFEST (ID 1)
    // is the sole manifest in `.rsrc` without duplicate-resource conflicts on link.exe / lld-link.
    println!("cargo:rustc-link-arg-bin=wtbot-overlay=/MANIFEST:NO");
    println!(
        "cargo:rustc-link-arg-bin=wtbot-overlay={}",
        res_path.display()
    );
}

fn parse_version_triple(version: &str) -> (u16, u16, u16) {
    let core = version.split(['-', '+']).next().unwrap_or(version);
    let mut parts = core.split('.');
    let major = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    (major, minor, patch)
}

fn build_windows_res(version: &str, major: u16, minor: u16, patch: u16) -> Vec<u8> {
    let mut res = Vec::new();
    // Mandatory 32-byte Win32 32-bit RES header (empty ordinal-0 resource).
    append_res_entry(&mut res, 0, 0, 0, 0, &[]);

    let icon_32 = encode_png_rgba(32, 32, &render_reticle_rgba(32));
    let icon_64 = encode_png_rgba(64, 64, &render_reticle_rgba(64));
    append_res_entry(
        &mut res,
        RT_ICON,
        1,
        MEM_FLAGS_DISCARDABLE,
        LANG_EN_US,
        &icon_32,
    );
    append_res_entry(
        &mut res,
        RT_ICON,
        2,
        MEM_FLAGS_DISCARDABLE,
        LANG_EN_US,
        &icon_64,
    );

    let group_icon = build_group_icon(&[(32, icon_32.len(), 1), (64, icon_64.len(), 2)]);
    append_res_entry(
        &mut res,
        RT_GROUP_ICON,
        1,
        MEM_FLAGS_DISCARDABLE,
        LANG_EN_US,
        &group_icon,
    );

    let version_info = build_vs_version_info(version, major, minor, patch);
    append_res_entry(
        &mut res,
        RT_VERSION,
        1,
        MEM_FLAGS_PURE,
        LANG_EN_US,
        &version_info,
    );

    let manifest = build_manifest_xml(major, minor, patch);
    append_res_entry(
        &mut res,
        RT_MANIFEST,
        1,
        MEM_FLAGS_PURE,
        LANG_EN_US,
        manifest.as_bytes(),
    );

    res
}

fn pad4(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(4) {
        buf.push(0);
    }
}

fn append_res_entry(
    out: &mut Vec<u8>,
    type_id: u16,
    name_id: u16,
    memory_flags: u16,
    language_id: u16,
    data: &[u8],
) {
    pad4(out);
    let data_size = u32::try_from(data.len()).expect("resource payload fits u32");
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(&32_u32.to_le_bytes()); // HeaderSize for ordinal Type + ordinal Name
    out.extend_from_slice(&0xFFFF_u16.to_le_bytes());
    out.extend_from_slice(&type_id.to_le_bytes());
    out.extend_from_slice(&0xFFFF_u16.to_le_bytes());
    out.extend_from_slice(&name_id.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&memory_flags.to_le_bytes());
    out.extend_from_slice(&language_id.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes()); // Version
    out.extend_from_slice(&0_u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    pad4(out);
}

fn build_group_icon(entries: &[(u8, usize, u16)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + entries.len() * 14);
    out.extend_from_slice(&0_u16.to_le_bytes()); // idReserved
    out.extend_from_slice(&1_u16.to_le_bytes()); // idType = 1 (ICON)
    let count = u16::try_from(entries.len()).expect("icon count fits u16");
    out.extend_from_slice(&count.to_le_bytes());
    for &(size, byte_len, icon_id) in entries {
        out.push(size); // bWidth
        out.push(size); // bHeight
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1_u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32_u16.to_le_bytes()); // wBitCount
        let len_u32 = u32::try_from(byte_len).expect("icon size fits u32");
        out.extend_from_slice(&len_u32.to_le_bytes()); // dwBytesInRes
        out.extend_from_slice(&icon_id.to_le_bytes()); // nId
    }
    out
}

fn push_utf16_nul(buf: &mut Vec<u8>, s: &str) {
    for unit in s.encode_utf16() {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    buf.extend_from_slice(&0_u16.to_le_bytes());
}

fn build_version_node(
    key: &str,
    value_type: u16,
    value_len_field: u16,
    value: &[u8],
    children: &[Vec<u8>],
) -> Vec<u8> {
    let mut node = Vec::new();
    node.extend_from_slice(&0_u16.to_le_bytes()); // wLength placeholder
    node.extend_from_slice(&value_len_field.to_le_bytes());
    node.extend_from_slice(&value_type.to_le_bytes());
    push_utf16_nul(&mut node, key);
    pad4(&mut node);
    node.extend_from_slice(value);
    for child in children {
        pad4(&mut node);
        node.extend_from_slice(child);
    }
    let total_len = u16::try_from(node.len()).expect("VS_VERSION_INFO node fits u16");
    node[0..2].copy_from_slice(&total_len.to_le_bytes());
    node
}

fn build_version_string(key: &str, value: &str) -> Vec<u8> {
    let mut val_bytes = Vec::new();
    push_utf16_nul(&mut val_bytes, value);
    // Win32 String struct stores wValueLength in UTF-16 code units (including NUL).
    let val_words = u16::try_from(val_bytes.len() / 2).expect("string len fits u16");
    build_version_node(key, 1, val_words, &val_bytes, &[])
}

fn build_vs_version_info(version: &str, major: u16, minor: u16, patch: u16) -> Vec<u8> {
    let file_ver_dotted = format!("{major}.{minor}.{patch}.0");
    let strings = vec![
        build_version_string("CompanyName", "wtbot-overlay Contributors"),
        build_version_string("FileDescription", "War Thunder Squadron Tactical Overlay"),
        build_version_string("FileVersion", &file_ver_dotted),
        build_version_string("InternalName", "wtbot-overlay"),
        build_version_string(
            "LegalCopyright",
            "Copyright (C) wtbot-overlay Contributors (AGPL-3.0-or-later)",
        ),
        build_version_string("OriginalFilename", "wtbot-overlay.exe"),
        build_version_string("ProductName", "wtbot-overlay"),
        build_version_string("ProductVersion", version),
    ];
    let string_table = build_version_node("040904B0", 1, 0, &[], &strings);
    let string_file_info = build_version_node("StringFileInfo", 1, 0, &[], &[string_table]);

    let mut translation = Vec::with_capacity(4);
    translation.extend_from_slice(&LANG_EN_US.to_le_bytes());
    translation.extend_from_slice(&0x04B0_u16.to_le_bytes()); // UTF-16LE codepage 1200
    let var_node = build_version_node("Translation", 0, 4, &translation, &[]);
    let var_file_info = build_version_node("VarFileInfo", 1, 0, &[], &[var_node]);

    let ms = (u32::from(major) << 16) | u32::from(minor);
    let ls = u32::from(patch) << 16;
    let mut fixed = Vec::with_capacity(52);
    fixed.extend_from_slice(&0xFEEF_04BD_u32.to_le_bytes()); // dwSignature
    fixed.extend_from_slice(&0x0001_0000_u32.to_le_bytes()); // dwStrucVersion
    fixed.extend_from_slice(&ms.to_le_bytes()); // dwFileVersionMS
    fixed.extend_from_slice(&ls.to_le_bytes()); // dwFileVersionLS
    fixed.extend_from_slice(&ms.to_le_bytes()); // dwProductVersionMS
    fixed.extend_from_slice(&ls.to_le_bytes()); // dwProductVersionLS
    fixed.extend_from_slice(&0x0000_003F_u32.to_le_bytes()); // dwFileFlagsMask
    fixed.extend_from_slice(&0_u32.to_le_bytes()); // dwFileFlags
    fixed.extend_from_slice(&0x0004_0004_u32.to_le_bytes()); // dwFileOS = VOS_NT_WINDOWS32
    fixed.extend_from_slice(&0x0000_0001_u32.to_le_bytes()); // dwFileType = VFT_APP
    fixed.extend_from_slice(&0_u32.to_le_bytes()); // dwFileSubtype
    fixed.extend_from_slice(&0_u32.to_le_bytes()); // dwFileDateMS
    fixed.extend_from_slice(&0_u32.to_le_bytes()); // dwFileDateLS

    build_version_node(
        "VS_VERSION_INFO",
        0,
        52,
        &fixed,
        &[string_file_info, var_file_info],
    )
}

fn build_manifest_xml(major: u16, minor: u16, patch: u16) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity
    version="{major}.{minor}.{patch}.0"
    processorArchitecture="*"
    name="wtbot-overlay"
    type="win32"
  />
  <description>War Thunder Squadron Tactical Overlay</description>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <!-- Windows 10 and Windows 11 -->
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
      <!-- Windows 8.1 -->
      <supportedOS Id="{{1f676c76-80e1-4239-95bb-83d0f6d0da78}}"/>
      <!-- Windows 8 -->
      <supportedOS Id="{{4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38}}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#
    )
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn render_reticle_rgba(size: u32) -> Vec<u8> {
    let dim = size as usize;
    let mut pixels = vec![0_u8; dim * dim * 4];
    let center = (size as f32 - 1.0) * 0.5;
    let scale = size as f32 / 24.0;

    for py in 0..dim {
        for px in 0..dim {
            let dx = (px as f32 - center) / scale;
            let dy = (py as f32 - center) / scale;
            let dist = dx.hypot(dy);

            let (red, green, blue, alpha): (u8, u8, u8, u8) = if dist > 11.4 {
                (0, 0, 0, 0)
            } else if dist > 10.2 {
                let cov = ((11.4 - dist) / 1.2).clamp(0.0, 1.0);
                (0xd4, 0xa8, 0x4b, (cov * 255.0).round() as u8)
            } else {
                let on_ring = (dist - 6.6).abs() <= 0.85;
                let on_horiz_tick = dy.abs() <= 0.85 && dx.abs() >= 3.2 && dx.abs() <= 9.0;
                let on_vert_tick = dx.abs() <= 0.85 && dy.abs() >= 3.2 && dy.abs() <= 9.0;
                let on_center = dist <= 1.75;

                if on_center {
                    (0xf2, 0xc9, 0x5c, 255)
                } else if on_ring || on_horiz_tick || on_vert_tick {
                    (0xd9, 0xaa, 0x45, 255)
                } else {
                    (0x13, 0x16, 0x1b, 245)
                }
            };

            let idx = (py * dim + px) * 4;
            pixels[idx] = red;
            pixels[idx + 1] = green;
            pixels[idx + 2] = blue;
            pixels[idx + 3] = alpha;
        }
    }
    pixels
}

fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((width as usize * 4 + 1) * height as usize);
    for row in rgba.chunks_exact(width as usize * 4) {
        raw.push(0); // filter type 0 (None)
        raw.extend_from_slice(row);
    }

    // Standard zlib stream using uncompressed DEFLATE stored blocks (RFC 1950 + RFC 1951).
    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.push(0x78); // CMF: deflate, 32K window
    zlib.push(0x01); // FLG: no preset dict, FCHECK valid (0x7801 % 31 == 0)
    let mut offset = 0;
    while offset < raw.len() {
        let remain = raw.len() - offset;
        let block_len = remain.min(65_535);
        let is_final = u8::from(offset + block_len == raw.len());
        zlib.push(is_final);
        let len_u16 = u16::try_from(block_len).expect("block len <= 65535");
        zlib.extend_from_slice(&len_u16.to_le_bytes());
        zlib.extend_from_slice(&(!len_u16).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + block_len]);
        offset += block_len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // color type RGBA
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace

    let mut png = Vec::with_capacity(zlib.len() + 128);
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    append_png_chunk(&mut png, *b"IHDR", &ihdr);
    append_png_chunk(&mut png, *b"IDAT", &zlib);
    append_png_chunk(&mut png, *b"IEND", &[]);
    png
}

fn append_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    let len = u32::try_from(data.len()).expect("PNG chunk fits u32");
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let mut crc = crc32_update(0xFFFF_FFFF, &kind);
    crc = crc32_update(crc, data);
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + u32::from(byte)) % MOD_ADLER;
        b = (b + a) % MOD_ADLER;
    }
    (b << 16) | a
}
