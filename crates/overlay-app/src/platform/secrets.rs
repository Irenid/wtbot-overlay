//! OS-specific secret protection codecs for `secrets.json`.
//!
//! - **Windows:** encrypts `session_token` and `wayland_restore_token` using native Win32 DPAPI
//!   (`CryptProtectData` bound to the current Windows user account) so copying `%APPDATA%\wtbot-overlay\`
//!   to another PC renders `secrets.json` completely unreadable ciphertext.
//! - **Unix (Linux/macOS):** delegates to `PlainSecretCodec` inside `0o700` directory + `0o600`
//!   file permissions (works reliably headlessly on Hyprland/Sway/NixOS without keyring popups).

use std::sync::Arc;

#[cfg(not(target_os = "windows"))]
use overlay_core::storage::PlainSecretCodec;
use overlay_core::storage::SecretCodec;

/// Returns the platform's default [`SecretCodec`] for reading and writing `secrets.json`.
pub(crate) fn platform_secret_codec() -> Arc<dyn SecretCodec> {
    #[cfg(target_os = "windows")]
    {
        Arc::new(Win32DpapiSecretCodec)
    }
    #[cfg(not(target_os = "windows"))]
    {
        Arc::new(PlainSecretCodec)
    }
}

#[cfg(target_os = "windows")]
const DPAPI_PREFIX: &str = "dpapi:v1:";

#[cfg(target_os = "windows")]
#[derive(Debug, Clone, Copy, Default)]
struct Win32DpapiSecretCodec;

#[cfg(target_os = "windows")]
impl SecretCodec for Win32DpapiSecretCodec {
    fn encoding(&self) -> overlay_core::storage::SecretEncoding {
        overlay_core::storage::SecretEncoding::Win32Dpapi
    }

    fn protect(&self, plaintext: &str) -> Result<String, String> {
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD;
        use windows::Win32::Foundation::{HLOCAL, LocalFree};
        use windows::Win32::Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
        };
        use windows::core::PCWSTR;

        if plaintext.is_empty() {
            return Ok(String::new());
        }
        let mut input_bytes = plaintext.as_bytes().to_vec();
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(input_bytes.len())
                .map_err(|_| "secret exceeds Win32 DPAPI buffer size".to_owned())?,
            pbData: input_bytes.as_mut_ptr(),
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();

        // SAFETY: `in_blob` points to valid `input_bytes` for the duration of the call;
        // `CryptProtectData` allocates `out_blob.pbData` via `LocalAlloc`, which we free with
        // `LocalFree` immediately after copying the ciphertext bytes.
        let res = unsafe {
            CryptProtectData(
                &in_blob,
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if let Err(err) = res {
            return Err(format!("Win32 DPAPI protect failed: {err}"));
        }

        // SAFETY: On success `out_blob.pbData` is valid for `out_blob.cbData` bytes and owned by us.
        let cipher = unsafe {
            let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
            let copied = slice.to_vec();
            let _ = LocalFree(HLOCAL(out_blob.pbData.cast()));
            copied
        };

        Ok(format!("{DPAPI_PREFIX}{}", STANDARD.encode(cipher)))
    }

    fn unprotect(&self, stored: &str) -> Result<String, String> {
        use base64::Engine as _;
        use base64::engine::general_purpose::STANDARD;
        use windows::Win32::Foundation::LocalFree;
        use windows::Win32::Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
        };

        let Some(b64) = stored.strip_prefix(DPAPI_PREFIX) else {
            // Allow graceful one-time migration of legacy plaintext tokens on Windows.
            return Ok(stored.to_owned());
        };
        let mut cipher = STANDARD
            .decode(b64.trim())
            .map_err(|err| format!("invalid DPAPI base64 payload: {err}"))?;
        if cipher.is_empty() {
            return Ok(String::new());
        }
        let in_blob = CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(cipher.len())
                .map_err(|_| "DPAPI payload exceeds buffer size".to_owned())?,
            pbData: cipher.as_mut_ptr(),
        };
        let mut out_blob = CRYPT_INTEGER_BLOB::default();

        // SAFETY: `in_blob` points to `cipher` for the call duration; on success `out_blob.pbData`
        // is allocated by DPAPI and freed with `LocalFree` after copying and zeroing.
        let res = unsafe {
            CryptUnprotectData(
                &in_blob,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out_blob,
            )
        };
        if let Err(err) = res {
            return Err(format!("Win32 DPAPI unprotect failed: {err}"));
        }

        // SAFETY: On success `out_blob.pbData` is valid for `out_blob.cbData` bytes; wipe before freeing.
        let plain_bytes = unsafe {
            let slice = std::slice::from_raw_parts_mut(out_blob.pbData, out_blob.cbData as usize);
            let copied = slice.to_vec();
            slice.fill(0);
            let _ = LocalFree(windows::Win32::Foundation::HLOCAL(out_blob.pbData.cast()));
            copied
        };

        String::from_utf8(plain_bytes)
            .map_err(|err| format!("decrypted secret is not valid UTF-8: {err}"))
    }
}
