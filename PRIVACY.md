# Privacy & Data Flows (`wtbot-overlay`)

`wtbot-overlay` is designed around **local-first operation**, **strict data
minimization**, and **explicit user control**.

## 1. Network Destinations Summary

| Destination | When contacted | Data sent | Can be disabled? |
|---|---|---|---|
| `http://127.0.0.1:{8111,9222,10333}` (localhost only) | While War Thunder runs | Loopback HTTP `GET` only; **never leaves your PC** | Always local |
| `https://github.com/<owner>/<repo>/releases` | Only **after** confirming the First-Run Privacy & Updates notice, when Update mode is `Auto-install` or `Notify only` | `GET manifest.json` + `.sig` + release binary with `User-Agent: wtbot-overlay/<version>` | Yes — choose `Manual only` in Settings, pass `--disable-updater`, set `WTBOT_OVERLAY_NO_UPDATER=1`, or build with `--no-default-features` |
| User-configured `/api/overlay/v1/*` server | Only if you manually configure a server URL and sign in | Live battle context, `/hudmsg` combat events, Tab scoreboard PNG (in server RAM), opt-in vehicle status, WT ID/squad link, anonymized device label (default OS family — **never** your OS `HOSTNAME`/`COMPUTERNAME`) | Yes — leave server URL empty for 100% local HUD mode; individual battle-sync toggles exist in `Alt+O -> Battle & Audio` |
| `<server>/api/overlay/v1/diagnostics/crash` | Only on crash/fatal error, when Crash reports are confirmed (`Ask first` default) or opted into (`Auto (anon)`) | Strictly anonymous, PII-scrubbed JSON (`<= 16 KiB`), sent **without** `Authorization`, cookies, or `device_id` | Yes — set Crash reports to `Off` in `Alt+O -> Updates` |

## 2. Strictly Local Storage (`settings.json`, `local.json`, `secrets.json`)

- **`settings.json`:** Portable HUD layout, theme, and non-sensitive settings.
  Contains zero tokens, zero server URLs, and zero host/privacy consent flags.
- **`local.json`:** Machine-local display, server URL, update policy, privacy
  consent version, crash reporting preference, and optional custom device label.
  Imported third-party HUD presets can **never** overwrite your privacy or
  update consent.
- **`secrets.json`:** Session token (`wto_...`) and Wayland capture restore
  token, isolated with `0o600` permissions on Unix and Win32 DPAPI encryption
  on Windows. Never exported or included in backups or crash reports.

## 3. Anonymous Crash & Error Diagnostics

By default, crash reporting is set to **`Ask first`**:

1. On an unhandled panic or fatal startup error, `wtbot-overlay` builds a
   strictly allowlisted `CrashReportV1` JSON (`<= 16 KiB`) and runs a
   deterministic PII scrubber **before** writing anything to disk:
   - strips exact local OS `USERNAME`/`USER`, `COMPUTERNAME`/`HOSTNAME`, home
     directories (`C:\Users\<user>`, `/home/<user>`, `/Users/<user>`), and
     `%APPDATA%`;
   - strips bearer tokens (`wto_...`), DPAPI blobs, JWTs, private URLs
     (keeping only official loopback `http://127.0.0.1:8111`), IPv4/IPv6
     addresses, and email addresses;
   - coarsens timestamps to a UTC calendar day (`YYYY-MM-DD`) and generates a
     one-shot random `reportId` unrelated to `device_id`;
   - never collects memory dumps (`minidump`), environment variables, battle
     chat, or screenshots.
2. On the next launch, `Ask first` displays the **exact JSON payload** so you
   can choose **Send once**, **Always auto-send**, **Copy for GitHub**, or
   **Delete**.
3. Uploads use an isolated HTTP client with **no `Authorization` header** and
   **no cookies**; compliant servers reject requests containing auth headers
   (`400 ANONYMOUS_ONLY`), never log or store IP addresses alongside crash
   records, and expire aggregated crash groups automatically (90-day TTL).
4. You can inspect the last sent sanitized JSON or wipe all local diagnostic
   files (`crashes/` and `overlay.log`) at any time under
   `Alt+O -> Updates -> Privacy & Anonymous Diagnostics`.

## 4. Deleting Server-Side Data

If connected to a compliant `/api/overlay/v1/*` server, you can sign out and
erase your server-side overlay sessions, pending links, verification
challenges, War Thunder account link, and non-ban overrides at any time via:

- **`Alt+O -> Updates -> Privacy & Anonymous Diagnostics -> Delete my server data`** (`DELETE /api/overlay/v1/me/data`), or
- Discord commands `/overlay unlink-wt`, `/overlay privacy action:export`, and `/overlay privacy action:delete`.
