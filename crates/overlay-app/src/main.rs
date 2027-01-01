#![cfg_attr(
    all(target_os = "windows", not(debug_assertions), not(test)),
    windows_subsystem = "windows"
)]

//! `wtbot-overlay` desktop binary entry point.
//!
//! Orchestrates:
//! - local `127.0.0.1:{8111,9222,10333}` adaptive War Thunder telemetry poller (20 Hz battle / 1 Hz hangar / 2.5 Hz pre-warmer);
//! - `/api/overlay/v1/*` Protocol v1.1 Discord `OAuth2` (Method A), `/overlay link` (Method B), WT IRC verify,
//!   SSE live battle/tactical/hangar/debrief sync, 1 Hz ally telemetry heartbeat, 400 ms `/hudmsg` batching,
//!   2-phase passive Tab flags refresh, and commander actions;
//! - native `Tab` scoreboard capture (Hyprland `grim` / XDG Portal / X11 / Win32) + PNG verification;
//! - dual-mode GUI host: transparent click-through overlay with dynamic multi-monitor War Thunder anchoring
//!   (Wayland `wlr-layer-shell` / X11 `XShape` / Win32) or tabbed dark `windowed` 2nd-monitor workspace;
//! - zero-GPU background War Thunder auto-launch watcher (`--watch-game`) across all War Thunder clients;
//! - optional pure-Rust local audio alerts and Ed25519 + SHA-256 in-app self-updater with race-free relaunch.

mod audio;
mod autostart;
mod capture;
mod instance;
mod platform;
mod relaunch;
#[cfg(target_os = "linux")]
mod tray;
#[cfg(target_os = "windows")]
mod tray_win32;
mod ui;
mod watcher;
mod web_fallback;
mod wt_fonts;
mod wt_icons;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use overlay_core::bundle::{
    ExportSelection, ImportMergeMode, ImportOptions, OverlayPackage, PackageMeta, analyze_import,
    apply_import,
};
use overlay_core::config::{
    ClientConfig, ConfigStore, DisplayMode, OverlayBackend, normalize_server_url,
};
use overlay_core::crash::{
    CURRENT_PRIVACY_NOTICE_VERSION, CrashKind, CrashReportMode, PiiRedactionContext,
    SentCrashLedger, archive_sent_crash, build_sanitized_crash_report, clear_local_diagnostics,
    delete_pending_crash, format_github_issue_markdown, load_latest_pending_crash,
    load_latest_sent_crash, write_pending_crash,
};
use overlay_core::hud_presets::{builtin_templates, preset_default_tactical};
use overlay_core::hud_schema::HudWorkspace;
use overlay_core::i18n::{StatusBanner, UiLanguageSetting};
#[cfg(unix)]
use overlay_core::permissions::Capability;
#[cfg(unix)]
use overlay_core::protocol::ScoutState;
use overlay_core::protocol::{
    CommanderActionRequest, ConfirmLoadoutEntry, ConfirmLoadoutVehicle,
    ConfirmSetupLoadoutsRequest, RecordSetupHoldRequest, SquadSyncRequest,
};
use overlay_core::state::{AppSnapshot, ConnectionState, StateStore};
use overlay_core::storage::{
    BackupReason, ConfigPaths, ConfigWriteError, LocalConfig, MAX_CONFIG_FILE_BYTES,
    PortableSettings, SecretCodec, SecretsConfig, atomic_write_private, clear_auto_backups,
    create_auto_backup, create_manual_backup, create_settings_backup, delete_settings_backup,
    list_settings_backups, load_settings_backup_by_kind, load_storage, prune_auto_backups,
    read_bounded_file, save_local_config, save_portable_settings, save_secrets_config,
};
use overlay_net::auth::{login_via_discord_oauth, poll_discord_link_code, start_discord_link_code};
use overlay_net::client::{OpenAuthRequest, OverlayApiClient, submit_anonymous_crash_report};
use overlay_net::sse::{SseAudioCue, run_sse_loop_with_channels};
use overlay_net::sync::{
    InitialBattleContext, TabUploadJob, TabUploadKind, in_squadron_room_hint,
    run_sync_loop_with_channels, should_attempt_flags_refresh, should_attempt_tab_capture_for_mode,
};
use overlay_net::updater::{
    CURRENT_VERSION, DEFAULT_RELEASE_PUBKEY_HEX, UpdateDecision, cleanup_old_binary,
    current_target_key, download_and_replace_binary, evaluate_update, exec_or_spawn_relaunch,
    fetch_signed_manifest, github_releases_page_url, is_flatpak_sandbox, is_install_dir_writable,
    is_updater_disabled_by_env, parse_ed25519_pubkey_hex, resolve_replaceable_binary_path,
};
use overlay_net::wt_identity::{
    probe_local_wt_identity_once, run_wt_identity_watcher_with_provider,
};
use overlay_net::wt8111_poller::{
    Wt8111Event, call_local_web_rpc, clear_local_dm_log, clear_local_weblog,
    fetch_local_dm_log_once, fetch_local_fm_log_once, fetch_local_fm_properties_once,
    fetch_local_loc_key_with_fmt, fetch_local_replay_status_once, fetch_local_weblog_once,
    probe_once, run_wt8111_poller, trigger_local_replay_jump,
};
use tokio::sync::{Mutex, Notify, mpsc, watch};

use crate::audio::AudioAlertPlayer;
use crate::instance::InstanceKind;
use crate::ui::edit_mode::UiAction;

#[derive(Debug, Default)]
struct CliOptions {
    config_path: Option<PathBuf>,
    language_override: Option<UiLanguageSetting>,
    display_mode_override: Option<DisplayMode>,
    backend_override: Option<OverlayBackend>,
    server_override: Option<String>,
    token_override: Option<String>,
    start_edit_mode: bool,
    watch_game: bool,
    managed_by_watcher: bool,
    after_update: bool,
    duration_secs: Option<u64>,
    probe_8111: bool,
    test_capture: bool,
    cleanup_old: bool,
    quit_gui: bool,
    quit_all: bool,
    toggle_visibility: bool,
    open_settings: bool,
    safe_mode: bool,
    export_path: Option<PathBuf>,
    export_parts: Option<String>,
    import_path: Option<PathBuf>,
    import_mode: Option<ImportMergeMode>,
    allow_quarantined_hotkeys: bool,
    validate_config_path: Option<PathBuf>,
    disable_updater: bool,
    show_help: bool,
    show_version: bool,
}

#[derive(Debug, Clone)]
struct PendingRelaunch {
    exe_path: PathBuf,
    resume: relaunch::PostUpdateResumeState,
}

fn parse_cli(args: impl IntoIterator<Item = String>) -> Result<CliOptions, String> {
    let mut opts = CliOptions::default();
    let mut iter = args.into_iter().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--windowed" => opts.display_mode_override = Some(DisplayMode::Windowed),
            "--overlay" => opts.display_mode_override = Some(DisplayMode::Overlay),
            "--no-overlay" => opts.backend_override = Some(OverlayBackend::NoOverlay),
            "--edit" => opts.start_edit_mode = true,
            "--watch-game" => opts.watch_game = true,
            "--managed-by-watcher" => opts.managed_by_watcher = true,
            "--after-update" => opts.after_update = true,
            "--probe-8111" => opts.probe_8111 = true,
            "--test-capture" => opts.test_capture = true,
            "--cleanup-old" => opts.cleanup_old = true,
            "--quit" => opts.quit_gui = true,
            "--quit-all" => opts.quit_all = true,
            "--toggle" => opts.toggle_visibility = true,
            "--settings" => opts.open_settings = true,
            "--safe-mode" => opts.safe_mode = true,
            "--disable-updater" => opts.disable_updater = true,
            "--allow-quarantined-hotkeys" => opts.allow_quarantined_hotkeys = true,
            "--export" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing file path for --export".to_owned())?;
                opts.export_path = Some(PathBuf::from(value));
            }
            "--parts" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing comma-separated list for --parts".to_owned())?;
                opts.export_parts = Some(value);
            }
            "--import" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing file path for --import".to_owned())?;
                opts.import_path = Some(PathBuf::from(value));
            }
            "--import-mode" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing value for --import-mode (merge|replace)".to_owned())?;
                opts.import_mode = Some(match value.trim().to_ascii_lowercase().as_str() {
                    "merge" => ImportMergeMode::Merge,
                    "replace" => ImportMergeMode::Replace,
                    _ => {
                        return Err(format!(
                            "invalid --import-mode value: {value} (expected merge or replace)"
                        ));
                    }
                });
            }
            "--validate-config" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing file path for --validate-config".to_owned())?;
                opts.validate_config_path = Some(PathBuf::from(value));
            }
            "-h" | "--help" => opts.show_help = true,
            "-V" | "--version" => opts.show_version = true,
            "--lang" | "--language" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing value for --lang".to_owned())?;
                opts.language_override =
                    Some(UiLanguageSetting::parse(&value).ok_or_else(|| {
                        format!("invalid --lang value: {value} (expected auto, en, or ru)")
                    })?);
            }
            "--mode" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing value for --mode".to_owned())?;
                opts.display_mode_override = Some(
                    DisplayMode::parse(&value)
                        .ok_or_else(|| format!("invalid --mode value: {value}"))?,
                );
            }
            "--backend" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing value for --backend".to_owned())?;
                opts.backend_override = Some(
                    OverlayBackend::parse(&value)
                        .ok_or_else(|| format!("invalid --backend value: {value}"))?,
                );
            }
            "--config" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing value for --config".to_owned())?;
                opts.config_path = Some(PathBuf::from(value));
            }
            "--server" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing value for --server".to_owned())?;
                opts.server_override = Some(value);
            }
            "--token" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing value for --token".to_owned())?;
                opts.token_override = Some(value);
            }
            "--duration" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing value for --duration".to_owned())?;
                let secs: u64 = value
                    .parse()
                    .map_err(|_| format!("invalid --duration seconds: {value}"))?;
                opts.duration_secs = Some(secs.max(1));
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(opts)
}

fn print_help() {
    println!(
        "\
wtbot-overlay {CURRENT_VERSION}
External Rust desktop overlay & tactical companion for War Thunder squadron battles.

USAGE:
    wtbot-overlay [OPTIONS]

OPTIONS:
    --config <PATH>      Path to settings.json / config dir (or legacy config.toml)
    --safe-mode          Launch with default HUD in memory without overwriting settings.json
    --disable-updater    Disable all automatic background update checks and installs for this run
    --export <PATH>      Export portable settings (or --parts) to a .wtov.json file and exit
    --parts <LIST>       Comma-separated sections for --export (all,general,audio,capture,updater,hotkeys,hud,profiles,templates,styles)
    --import <PATH>      Import a .wtov.json / settings.json / wtov1: file (creates backup first) and exit
    --import-mode <M>    Import strategy for --import: merge (default) | replace
    --allow-quarantined-hotkeys  Allow privileged/bare-key hotkeys to stay enabled during CLI --import
    --validate-config <PATH>     Validate a settings.json / .wtov.json / wtov1: file and print security summary
    --lang <CODE>        Overlay UI language: auto | en | ru (separate from game /hudmsg locale)
    --mode <MODE>        Display mode: overlay | windowed (2nd monitor / GNOME / commander)
    --windowed           Shorthand for --mode windowed
    --overlay            Shorthand for --mode overlay
    --backend <MODE>     Host backend: auto | win32 | x11 | wayland | windowed | no-overlay
    --no-overlay         Run headless companion mode (console only)
    --watch-game         Run lightweight zero-GPU background watcher that launches overlay with War Thunder
    --quit               Cleanly close a running overlay GUI instance
    --quit-all           Cleanly close both the running overlay GUI and the background game watcher
    --toggle             Toggle visibility of a running overlay GUI (Alt+H equivalent)
    --settings           Open Settings / HUD Studio in a running overlay GUI (Alt+O equivalent)
    --server <URL>       Override server base URL for this run
    --token <TOKEN>      Override overlay session token (or set WTBOT_OVERLAY_TOKEN)
    --edit               Start in interactive Alt+O tabbed Settings & layout mode
    --duration <SECS>    Exit cleanly after <SECS> seconds (useful for smoke tests)
    --probe-8111         Probe http://127.0.0.1:{{8111,9222,10333}} once and print live telemetry
    --test-capture       Capture War Thunder window once as lossless PNG and verify scoreboard detection
    --cleanup-old        Remove leftover .old binary after an in-app self-update
    -V, --version        Print version
    -h, --help           Print help"
    );
}

#[cfg(target_os = "windows")]
fn attach_parent_console_if_cli(opts: &CliOptions) {
    let wants_console = opts.show_help
        || opts.show_version
        || opts.probe_8111
        || opts.test_capture
        || opts.quit_gui
        || opts.quit_all
        || opts.toggle_visibility
        || opts.open_settings
        || opts.export_path.is_some()
        || opts.import_path.is_some()
        || opts.validate_config_path.is_some()
        || matches!(opts.backend_override, Some(OverlayBackend::NoOverlay));
    if wants_console {
        use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        // SAFETY: Attaching to an existing parent console is a safe Win32 call; fails harmlessly if none exists.
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(target_os = "windows")]
fn windows_log_path(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(std::env::temp_dir, Path::to_path_buf)
        .join("overlay.log")
}

#[cfg(target_os = "windows")]
const MAX_WINDOWS_LOG_BYTES: u64 = 256 * 1024;

#[cfg(target_os = "windows")]
fn init_windows_log(config_path: &Path, line: &str) {
    let path = windows_log_path(config_path);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let ctx = PiiRedactionContext::from_env();
    let clean = overlay_core::crash::sanitize_crash_text(line, &ctx, 512);
    let _ = std::fs::write(&path, format!("{clean}\n"));
}

#[cfg(target_os = "windows")]
fn append_windows_log(config_path: &Path, line: &str) {
    use std::io::Write as _;
    let path = windows_log_path(config_path);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() >= MAX_WINDOWS_LOG_BYTES) {
        let _ = std::fs::write(&path, "");
    }
    let ctx = PiiRedactionContext::from_env();
    let clean = overlay_core::crash::sanitize_crash_text(line, &ctx, 512);
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{clean}");
    }
}

#[cfg(target_os = "windows")]
fn show_windows_error_dialog(title: &str, message: &str) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
    use windows::core::PCWSTR;

    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let msg_w: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: Null-terminated UTF-16 buffers stay alive for the synchronous `MessageBoxW` call.
    unsafe {
        let _ = MessageBoxW(
            HWND::default(),
            PCWSTR(msg_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[derive(Clone, Copy)]
struct StartupEditContext {
    start_edit_mode: bool,
    after_update: bool,
    managed_by_watcher: bool,
    has_duration: bool,
    backend: OverlayBackend,
    config_existed: bool,
    is_windows: bool,
    wt_already_running: bool,
}

const fn should_auto_open_edit(ctx: StartupEditContext) -> bool {
    ctx.start_edit_mode
        || (!ctx.after_update
            && !ctx.managed_by_watcher
            && !ctx.has_duration
            && !matches!(ctx.backend, OverlayBackend::NoOverlay)
            && (!ctx.config_existed || (ctx.is_windows && !ctx.wt_already_running)))
}

fn default_config_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA")
            && !appdata.trim().is_empty()
        {
            return PathBuf::from(appdata)
                .join("wtbot-overlay")
                .join("settings.json");
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg)
                .join("wtbot-overlay")
                .join("settings.json");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join(".config")
                .join("wtbot-overlay")
                .join("settings.json");
        }
    }
    PathBuf::from("settings.json")
}

#[derive(Debug, Clone, Copy)]
struct PersistScope {
    settings: bool,
    local: bool,
    secrets: bool,
}

impl PersistScope {
    const ALL: Self = Self {
        settings: true,
        local: true,
        secrets: true,
    };
    const SETTINGS_ONLY: Self = Self {
        settings: true,
        local: false,
        secrets: false,
    };
    const LOCAL_AND_SECRETS: Self = Self {
        settings: false,
        local: true,
        secrets: true,
    };
    const LOCAL_ONLY: Self = Self {
        settings: false,
        local: true,
        secrets: false,
    };
}

/// Persists selected v2 layers (`settings.json`, `local.json`, `secrets.json`) atomically,
/// honoring `--safe-mode` and NixOS/external symlink protection without clobbering symlinks.
fn persist_v2_storage(
    config_path: &Path,
    config_store: &ConfigStore,
    secret_codec: &dyn SecretCodec,
    safe_mode: bool,
    scope: PersistScope,
) -> Result<bool, String> {
    let paths = ConfigPaths::from_config_path(config_path);
    let cfg = config_store.load();
    let mut read_only_hit = false;

    if scope.settings && !safe_mode {
        let ws = config_store.hud_workspace().load();
        let portable = PortableSettings::from_runtime(&cfg, &ws);
        match save_portable_settings(&paths, &portable) {
            Ok(()) => config_store.set_read_only_settings(false),
            Err(ConfigWriteError::SymlinkProtected(_)) => {
                config_store.set_read_only_settings(true);
                read_only_hit = true;
            }
            Err(err) => return Err(err.to_string()),
        }
    }
    if scope.local {
        let local = LocalConfig::from_runtime(&cfg, config_store.device_id());
        save_local_config(&paths, &local).map_err(|err| err.to_string())?;
    }
    if scope.secrets {
        let secrets = SecretsConfig::from_runtime(&cfg);
        save_secrets_config(&paths, &secrets, secret_codec).map_err(|err| err.to_string())?;
    }
    Ok(read_only_hit)
}

fn run_cli_validate(path: &Path, config_paths: &ConfigPaths, codec: &dyn SecretCodec) -> ExitCode {
    let bytes = match read_bounded_file(path, MAX_CONFIG_FILE_BYTES) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("Validation failed: {err}");
            return ExitCode::FAILURE;
        }
    };
    let raw = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("Validation failed (invalid UTF-8): {err}");
            return ExitCode::FAILURE;
        }
    };
    let decoded = match OverlayPackage::decode(&raw) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("Validation failed: {err}");
            return ExitCode::FAILURE;
        }
    };
    let (cur_cfg, cur_ws) = load_storage(config_paths, codec).map_or_else(
        |_| (ClientConfig::default(), HudWorkspace::default()),
        |l| (l.config, l.workspace),
    );
    let preview = analyze_import(&decoded, &cur_cfg, &cur_ws);
    println!(
        "Valid wtbot-overlay package: kind={} source={:?}",
        preview.kind_id, preview.source_format
    );
    println!(
        "Sections: general={} audio={} capture={} updater_policy={} hotkeys={} ({}) profiles={} (nodes={}) templates={} styles={}",
        preview.has_general,
        preview.has_audio,
        preview.has_capture,
        preview.has_updater_policy,
        preview.has_hotkeys,
        preview.hotkey_count,
        preview.profile_count,
        preview.node_count,
        preview.template_count,
        preview.style_count,
    );
    if !preview.quarantined_hotkeys.is_empty() {
        println!(
            "Security notice: {} quarantined hotkey(s) would be disabled on import by default.",
            preview.quarantined_hotkeys.len()
        );
    }
    if preview.would_unbind_edit_mode {
        println!(
            "Security notice: hotkeys payload omits ToggleEditMode (preserved automatically on replace)."
        );
    }
    if !preview.custom_text_snippets.is_empty() {
        println!(
            "CustomText widgets ({}):",
            preview.custom_text_snippets.len()
        );
        for snippet in &preview.custom_text_snippets {
            println!("  - {snippet}");
        }
    }
    if let Some(url) = &preview.personal_server_url {
        println!(
            "Tier-2 notice: contains optional personal_server_url={url} (ignored unless explicitly opted in)."
        );
    }
    ExitCode::SUCCESS
}

fn run_cli_export(
    out_path: &Path,
    parts_arg: Option<&str>,
    config_paths: &ConfigPaths,
    codec: &dyn SecretCodec,
) -> ExitCode {
    let loaded = match load_storage(config_paths, codec) {
        Ok(l) => l,
        Err(err) => {
            eprintln!("Failed to load settings: {err}");
            return ExitCode::FAILURE;
        }
    };
    let selection = match parts_arg {
        Some(raw) => match ExportSelection::parse_cli_parts(raw) {
            Ok(sel) => sel,
            Err(err) => {
                eprintln!("{err}");
                return ExitCode::FAILURE;
            }
        },
        None => ExportSelection::all_portable(),
    };
    let pkg = match OverlayPackage::from_selection(
        &loaded.config,
        &loaded.workspace,
        &selection,
        PackageMeta::default(),
    ) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("Export failed: {err}");
            return ExitCode::FAILURE;
        }
    };
    let json = match pkg.to_pretty_json() {
        Ok(s) => format!("{s}\n"),
        Err(err) => {
            eprintln!("Export serialization failed: {err}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(err) = atomic_write_private(out_path, json.as_bytes()) {
        eprintln!("Failed to write {}: {err}", out_path.display());
        return ExitCode::FAILURE;
    }
    println!(
        "Exported portable settings (0 secrets) to {}",
        out_path.display()
    );
    ExitCode::SUCCESS
}

fn run_cli_import(
    in_path: &Path,
    merge_mode: ImportMergeMode,
    allow_quarantined: bool,
    config_paths: &ConfigPaths,
    codec: &dyn SecretCodec,
) -> ExitCode {
    let bytes = match read_bounded_file(in_path, MAX_CONFIG_FILE_BYTES) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("Import failed: {err}");
            return ExitCode::FAILURE;
        }
    };
    let raw = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(err) => {
            eprintln!("Import failed (invalid UTF-8): {err}");
            return ExitCode::FAILURE;
        }
    };
    let decoded = match OverlayPackage::decode(&raw) {
        Ok(d) => d,
        Err(err) => {
            eprintln!("Import decode failed: {err}");
            return ExitCode::FAILURE;
        }
    };
    let mut loaded = match load_storage(config_paths, codec) {
        Ok(l) => l,
        Err(err) => {
            eprintln!("Failed to load existing settings: {err}");
            return ExitCode::FAILURE;
        }
    };
    if loaded.read_only_settings {
        eprintln!(
            "Refusing to overwrite externally managed/read-only {}",
            config_paths.settings_json.display()
        );
        return ExitCode::FAILURE;
    }
    // Always snapshot existing settings into `backups/` before modifying.
    let pre_portable = PortableSettings::from_runtime(&loaded.config, &loaded.workspace);
    if let Err(err) = create_settings_backup(config_paths, &pre_portable) {
        eprintln!("Warning: could not create pre-import backup: {err}");
    }
    let opts = ImportOptions {
        merge_mode,
        allow_quarantined_hotkeys: allow_quarantined,
        ..ImportOptions::default()
    };
    let report = match apply_import(
        &decoded,
        &opts,
        &mut loaded.config,
        &mut loaded.workspace,
        &[],
    ) {
        Ok(r) => r,
        Err(err) => {
            eprintln!("Import apply failed: {err}");
            return ExitCode::FAILURE;
        }
    };
    let next_portable = PortableSettings::from_runtime(&loaded.config, &loaded.workspace);
    if let Err(err) = save_portable_settings(config_paths, &next_portable) {
        eprintln!("Failed to save settings.json: {err}");
        return ExitCode::FAILURE;
    }
    println!(
        "Imported {} ({} quarantined hotkey(s) disabled) -> {}",
        report.summary_items.join(", "),
        report.quarantined_disabled_count,
        config_paths.settings_json.display()
    );
    ExitCode::SUCCESS
}

fn resolved_device_label(cfg: &ClientConfig) -> String {
    cfg.effective_device_label()
}

fn backend_diag_label(backend: OverlayBackend) -> &'static str {
    match backend {
        OverlayBackend::Auto => "auto",
        OverlayBackend::Win32 => "win32",
        OverlayBackend::LinuxX11 => "linux_x11",
        OverlayBackend::LinuxWayland => "linux_wayland",
        OverlayBackend::Windowed => "windowed",
        OverlayBackend::NoOverlay => "no_overlay",
    }
}

fn default_gpu_api_label() -> &'static str {
    if cfg!(target_os = "windows") {
        "dx12"
    } else if cfg!(target_os = "macos") {
        "metal"
    } else {
        "vulkan"
    }
}

fn extract_sanitized_backtrace_lines(bt: &std::backtrace::Backtrace) -> Vec<String> {
    let raw = bt.to_string();
    let mut frames = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed == "disabled backtrace"
            || trimmed.starts_with("at ")
            || trimmed.contains("install_crash_panic_hook")
            || trimmed.contains("std::panicking::")
            || trimmed.contains("core::panicking::")
        {
            continue;
        }
        frames.push(trimmed.to_owned());
        if frames.len() >= 32 {
            break;
        }
    }
    frames
}

fn record_local_crash_if_enabled(
    config_path: &Path,
    cfg: &ClientConfig,
    backend: OverlayBackend,
    kind: CrashKind,
    location: &str,
    message: &str,
    backtrace: &[String],
) {
    if cfg.privacy.crash_reporting == CrashReportMode::Off {
        return;
    }
    let mut ctx = PiiRedactionContext::from_env();
    if let Some(tok) = cfg.session_token() {
        ctx = ctx.with_extra_secret(tok);
    }
    if let Some(srv) = cfg.server_url() {
        ctx = ctx.with_extra_secret(srv);
    }
    let report = build_sanitized_crash_report(
        CURRENT_VERSION,
        current_target_key(),
        std::env::consts::OS,
        backend_diag_label(backend),
        default_gpu_api_label(),
        kind,
        location,
        message,
        backtrace,
        &ctx,
        None,
    );
    let _ = write_pending_crash(config_path, &report);
}

fn install_crash_panic_hook(
    config_path: PathBuf,
    config_store: Arc<ConfigStore>,
    backend: OverlayBackend,
) {
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let cfg = config_store.load();
        if cfg.privacy.crash_reporting != CrashReportMode::Off {
            let loc = info.location().map_or_else(
                || "unknown".to_owned(),
                |l| format!("{}:{}", l.file(), l.line()),
            );
            let payload_msg = info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "panic".to_owned());
            let bt = std::backtrace::Backtrace::force_capture();
            let frames = extract_sanitized_backtrace_lines(&bt);
            record_local_crash_if_enabled(
                &config_path,
                &cfg,
                backend,
                CrashKind::Panic,
                &loc,
                &payload_msg,
                &frames,
            );
        }
        prev_hook(info);
    }));
}

fn spawn_upload_pending_crash(
    config_path: PathBuf,
    server_url: String,
    pending: overlay_core::crash::PendingCrashItem,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    is_auto: bool,
) {
    store.update(|s| s.crash_upload_in_progress = true);
    on_repaint();
    tokio::spawn(async move {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        if is_auto {
            let mut ledger = SentCrashLedger::load(&config_path);
            if !ledger.can_auto_send(&pending.report.fingerprint, now_secs) {
                delete_pending_crash(&config_path, &pending.file_name);
                store.update(|s| {
                    s.crash_upload_in_progress = false;
                    s.pending_crash = None;
                });
                on_repaint();
                return;
            }
        }
        match submit_anonymous_crash_report(&server_url, &pending.report).await {
            Ok(_) => {
                archive_sent_crash(&config_path, &pending.report);
                delete_pending_crash(&config_path, &pending.file_name);
                let mut ledger = SentCrashLedger::load(&config_path);
                ledger.record_sent(&pending.report.fingerprint, now_secs);
                ledger.save(&config_path);
                store.update(|s| {
                    s.crash_upload_in_progress = false;
                    s.pending_crash = None;
                    s.last_sent_crash = Some(pending.report.clone());
                    if !is_auto {
                        s.status_banner = Some(StatusBanner::CustomInfo(
                            "Anonymous crash report sent".to_owned(),
                        ));
                    }
                });
            }
            Err(err) => {
                store.update(|s| {
                    s.crash_upload_in_progress = false;
                    if !is_auto {
                        s.status_banner = Some(StatusBanner::CustomError(err));
                    }
                });
            }
        }
        on_repaint();
    });
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn parse_release_pubkey() -> Option<[u8; 32]> {
    if let Ok(hex) = std::env::var("WTBOT_OVERLAY_PUBKEY_HEX") {
        let trimmed = hex.trim();
        if !trimmed.is_empty() {
            return parse_ed25519_pubkey_hex(trimmed);
        }
    }
    parse_ed25519_pubkey_hex(DEFAULT_RELEASE_PUBKEY_HEX)
}

async fn run_probe_8111(local_api_url: &str) -> ExitCode {
    match probe_once(local_api_url).await {
        Ok(snap) => {
            let active = snap.active_url.as_deref().unwrap_or(local_api_url);
            println!("War Thunder 8111 ({active}):");
            println!("  connected : {}", snap.connected);
            println!("  in_battle : {}", snap.in_battle);
            if snap.webui_hud_degraded {
                println!(
                    "  warning   : WebUIHud uninitialized (map_obj empty & indicators invalid — open WT Assistant QR or start overlay before game)"
                );
            }
            if let Some(info) = &snap.map_info {
                println!(
                    "  map_info  : gen={} min=[{:.0},{:.0}] max=[{:.0},{:.0}] grid_steps=[{:.0},{:.0}]",
                    info.map_generation,
                    info.map_min.0,
                    info.map_min.1,
                    info.map_max.0,
                    info.map_max.1,
                    info.grid_steps.0,
                    info.grid_steps.1
                );
            }
            if !snap.capture_zones.is_empty() {
                let zones_str: Vec<String> = snap
                    .capture_zones
                    .iter()
                    .map(|z| {
                        format!(
                            "{}(side={:?},p={:.0}%,blink={})",
                            z.label.as_deref().unwrap_or("?"),
                            z.capturing_side,
                            z.capture_progress * 100.0,
                            z.blink
                        )
                    })
                    .collect();
                println!("  zones     : {}", zones_str.join(", "));
            }
            if let Some(ev) = &snap.local_map {
                println!(
                    "  local_map : gen={} zones={} spawns={}",
                    ev.generation,
                    ev.zones.len(),
                    ev.spawns.len()
                );
            }
            if let Some(status) = &snap.mission_status {
                println!("  mission   : status={status}");
            }
            if let Some(obj) = &snap.primary_objective {
                println!("  objective : {obj}");
            }
            let t = &snap.telemetry;
            println!(
                "  telemetry : valid={} kind={} vehicle={} speed={:?} alt={:?} g={:?} thr={:?} fuel_pct={:?} crew={:?}/{:?}",
                t.valid,
                t.resolved_vehicle_kind(),
                t.display_vehicle_name().as_deref().unwrap_or("-"),
                t.primary_speed_kmh(),
                t.altitude_m,
                t.g_load,
                t.throttle_pct,
                t.fuel_pct(),
                t.crew_current,
                t.crew_total
            );
            println!("  hudmsg    : {} messages", snap.hud_messages.len());
            for msg in snap.hud_messages.iter().rev().take(5).rev() {
                println!("    [{}] {}", msg.id, msg.msg);
            }
            let hints = platform::collect_local_wt_path_hints();
            match probe_local_wt_identity_once(
                snap.active_url.as_deref(),
                local_api_url,
                snap.in_battle,
                &hints,
            )
            .await
            {
                Some(id) => {
                    println!(
                        "  identity  : {} [verified_live={}, not_logged_in={}, source={}, streamer_mode={:?}, candidates={}]",
                        id.display_label(),
                        id.verified_live,
                        id.not_logged_in,
                        id.source.label(),
                        id.streamer_mode,
                        id.candidate_count
                    );
                }
                None => println!("  identity  : not detected locally"),
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("8111 probe error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run_test_capture(backend: OverlayBackend, config: &ClientConfig) -> ExitCode {
    let started = Instant::now();
    match capture::capture_war_thunder_png(backend, config, false, true).await {
        Ok(frame) => {
            println!(
                "Capture OK: {}x{}, {} bytes lossless PNG in {} ms (looks_like_scoreboard={})",
                frame.width,
                frame.height,
                frame.png_bytes.len(),
                started.elapsed().as_millis(),
                frame.looks_like_table
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("Capture failed: {err}");
            ExitCode::FAILURE
        }
    }
}

struct ActiveSession {
    server_url: String,
    client: OverlayApiClient,
    shutdown_tx: watch::Sender<bool>,
    sse_handle: tokio::task::JoinHandle<()>,
    sync_handle: tokio::task::JoinHandle<()>,
    wt_forward_tx: mpsc::Sender<Wt8111Event>,
    upload_tx: mpsc::Sender<TabUploadJob>,
    bound_wt_user_id: Option<String>,
    is_open_session: bool,
}

impl ActiveSession {
    /// Signals both background tasks to stop, awaits their full exit (aborting after a short
    /// grace timeout so UI never stalls), and only AFTER they cannot mutate `StateStore` retires
    /// the server session via `/logout` when requested.
    async fn shutdown_and_retire(self, logout_server: bool) {
        let _ = self.shutdown_tx.send(true);
        let mut sse_handle = self.sse_handle;
        let mut sync_handle = self.sync_handle;
        let join_res = tokio::time::timeout(Duration::from_millis(400), async {
            let _ = (&mut sse_handle).await;
            let _ = (&mut sync_handle).await;
        })
        .await;
        if join_res.is_err() {
            sse_handle.abort();
            sync_handle.abort();
            let _ = sse_handle.await;
            let _ = sync_handle.await;
        }
        if logout_server {
            let client = self.client;
            tokio::spawn(async move {
                let _ = client.logout().await;
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_session_tasks(
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    on_audio: Arc<dyn Fn(SseAudioCue) + Send + Sync>,
    initial_battle: InitialBattleContext,
    bound_wt_user_id: Option<String>,
    sync_wakeup: Arc<Notify>,
) -> Option<ActiveSession> {
    let cfg = config_store.load();
    let server_url = normalize_server_url(cfg.server_url()?).ok()?;
    let token = cfg.session_token()?.to_owned();
    let is_open_session = token.starts_with("wto_open_");
    let ui_lang = cfg.effective_language(store.load().system_language);
    let client = OverlayApiClient::new(&server_url, Some(token))
        .ok()?
        .with_language(ui_lang);

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (wt_forward_tx, wt_forward_rx) = mpsc::channel(128);
    let (upload_tx, upload_rx) = mpsc::channel(8);
    let session_wakeup = Arc::new(Notify::new());

    let sse_handle = tokio::spawn(run_sse_loop_with_channels(
        client.clone(),
        store.clone(),
        on_repaint.clone(),
        on_audio,
        Some(session_wakeup.clone()),
        Some(sync_wakeup.clone()),
        shutdown_rx.clone(),
    ));
    let sync_handle = tokio::spawn(run_sync_loop_with_channels(
        config_store,
        client.clone(),
        store,
        on_repaint,
        initial_battle,
        wt_forward_rx,
        upload_rx,
        Some(session_wakeup),
        Some(sync_wakeup),
        shutdown_rx,
    ));

    Some(ActiveSession {
        server_url,
        client,
        shutdown_tx,
        sse_handle,
        sync_handle,
        wt_forward_tx,
        upload_tx,
        bound_wt_user_id,
        is_open_session,
    })
}

fn is_recoverable_revocation(reason: &str) -> bool {
    matches!(
        reason.trim().to_ascii_lowercase().as_str(),
        "wt_link_required" | "not_in_clan_roster" | "no_role_permission" | "connect_denied"
    )
}

#[allow(clippy::too_many_arguments)]
async fn establish_open_session(
    config_store: &Arc<ConfigStore>,
    config_path: &Path,
    store: &Arc<StateStore>,
    session_slot: &Arc<Mutex<Option<ActiveSession>>>,
    battle_ctx: &Arc<Mutex<InitialBattleContext>>,
    on_repaint: &Arc<dyn Fn() + Send + Sync>,
    on_audio: &Arc<dyn Fn(SseAudioCue) + Send + Sync>,
    sync_wakeup: &Arc<Notify>,
) -> Result<(), String> {
    let cfg = config_store.load();
    let Some(raw_url) = cfg.server_url() else {
        return Err("no server URL configured".to_owned());
    };
    let server_url = normalize_server_url(raw_url)?;
    let snap = store.load();
    let local_id = snap
        .local_wt_identity
        .as_ref()
        .filter(|id| !id.not_logged_in);
    let req = OpenAuthRequest {
        wt_user_id: local_id.map(|id| id.wt_user_id.clone()),
        wt_nick: local_id
            .and_then(|id| id.nick.as_deref())
            .map(|n| n.trim().chars().take(64).collect()),
        verified_live: local_id.map(|id| id.verified_live),
        device_name: resolved_device_label(&cfg),
    };
    let bound_uid = req.wt_user_id.clone();
    let anon_client = OverlayApiClient::new(&server_url, None)?
        .with_language(cfg.effective_language(snap.system_language));
    let resp = anon_client.open_session(&req).await?;
    let _ = config_store.update(|c| {
        c.server.url.clone_from(&server_url);
        c.server.session_token = resp.token;
    });
    let codec = platform::secrets::platform_secret_codec();
    let _ = persist_v2_storage(
        config_path,
        config_store,
        codec.as_ref(),
        false,
        PersistScope::LOCAL_AND_SECRETS,
    );

    let prev_session = session_slot.lock().await.take();
    if let Some(prev) = prev_session {
        // Stop old stream/sync tasks completely BEFORE retiring the old open session and
        // installing the new one so `session_revoked("logout")` can never clobber the new session.
        let retire_open = prev.is_open_session;
        prev.shutdown_and_retire(retire_open).await;
    }
    let seed = battle_ctx.lock().await.clone();
    store.clear_server_session_state();
    store.update(|s| {
        s.connection = ConnectionState::Connecting;
    });
    {
        let mut guard = session_slot.lock().await;
        *guard = spawn_session_tasks(
            config_store.clone(),
            store.clone(),
            on_repaint.clone(),
            on_audio.clone(),
            seed,
            bound_uid,
            sync_wakeup.clone(),
        );
    }
    store.update(|s| {
        if s.status_banner
            .as_ref()
            .is_some_and(StatusBanner::is_connection_scoped)
        {
            s.status_banner = None;
        }
    });
    Ok(())
}

struct CaptureGuard {
    in_flight: Arc<AtomicBool>,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
}

impl Drop for CaptureGuard {
    fn drop(&mut self) {
        self.store.update(|s| {
            s.capture_hidden = false;
            s.capture_in_progress = false;
        });
        self.in_flight.store(false, Ordering::Release);
        (self.on_repaint)();
    }
}

#[allow(clippy::too_many_arguments)]
async fn attempt_capture_and_queue(
    backend: OverlayBackend,
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    session_slot: Arc<Mutex<Option<ActiveSession>>>,
    capture_in_flight: Arc<AtomicBool>,
    last_flags_refresh_ms: Arc<AtomicU64>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    require_wt_focus: bool,
    force_refresh: bool,
) {
    if capture_in_flight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let _guard = CaptureGuard {
        in_flight: capture_in_flight,
        store: store.clone(),
        on_repaint: on_repaint.clone(),
    };

    let snap = store.load();
    let perms = snap.permissions();
    let now_ms = now_unix_ms();
    let effective_in_battle =
        snap.in_battle && !snap.is_replay_or_test_drive && !snap.battle_start_pending;
    let sre_hint = in_squadron_room_hint(&snap);
    let mode_allows_auto_scout = snap.effective_mode().allows_auto_scout()
        || (matches!(
            snap.effective_mode(),
            overlay_core::game_mode::GameModeCategory::Unknown
        ) && sre_hint);
    let flags_refresh_mode_ok = mode_allows_auto_scout
        || (snap.wants_flags_refresh
            && snap
                .manual_mode_override
                .is_none_or(overlay_core::game_mode::GameModeCategory::allows_auto_scout)
            && !snap.local_battle_signals.disproves_squadron_battle()
            && snap.resolved_mode.confidence < overlay_core::game_mode::ModeConfidence::High);

    let upload_kind = if should_attempt_tab_capture_for_mode(
        effective_in_battle,
        snap.scout_state,
        perms,
        force_refresh,
        snap.effective_mode(),
        sre_hint,
    ) {
        TabUploadKind::FullScout
    } else if !force_refresh
        && flags_refresh_mode_ok
        && should_attempt_flags_refresh(
            effective_in_battle,
            snap.scout_state,
            snap.wants_flags_refresh,
            perms,
            last_flags_refresh_ms.load(Ordering::Acquire),
            now_ms,
        )
    {
        TabUploadKind::FlagsRefresh
    } else if !require_wt_focus {
        // Manual F9 capture must still respect battle state & RBAC when connected so it never
        // hides the overlay or captures the desktop in hangar / without `submit_scout_image`,
        // while still reporting a clear status banner to the user.
        if snap.member.is_some() {
            if !effective_in_battle {
                store.update(|s| s.status_banner = Some(StatusBanner::ScoreboardNotInBattle));
                on_repaint();
                return;
            }
            if !perms.contains(overlay_core::permissions::Capability::SubmitScoutImage) {
                store.update(|s| s.status_banner = Some(StatusBanner::MissingUploadPermission));
                on_repaint();
                return;
            }
            if snap.scout_state != overlay_core::protocol::ScoutState::Needed
                && !perms.contains(overlay_core::permissions::Capability::ForceRescout)
            {
                let banner = if force_refresh {
                    StatusBanner::MissingForceRescoutPermission
                } else {
                    StatusBanner::AlreadyScoutedByTeammate
                };
                store.update(|s| s.status_banner = Some(banner));
                on_repaint();
                return;
            }
        }
        TabUploadKind::FullScout
    } else {
        return;
    };

    store.update(|s| {
        s.capture_hidden = true;
        s.capture_in_progress = true;
    });
    on_repaint();
    tokio::time::sleep(Duration::from_millis(85)).await;

    let cfg_snapshot = config_store.load();
    let raw_res = capture::capture_raw_frame(backend, &cfg_snapshot, require_wt_focus).await;

    // Unhide overlay IMMEDIATELY after raw screenshot grab, BEFORE PNG decode/verify/re-encode.
    store.update(|s| s.capture_hidden = false);
    on_repaint();

    let capture_res = match raw_res {
        Ok(raw) => capture::verify_and_encode_raw_frame(raw, false).await,
        Err(err) => Err(err),
    };

    match capture_res {
        Ok(frame) => {
            if require_wt_focus && !frame.looks_like_table {
                return;
            }
            if !frame.looks_like_table {
                store.update(|s| {
                    s.status_banner = Some(StatusBanner::CapturedNoTable {
                        width: frame.width,
                        height: frame.height,
                    });
                });
                return;
            }

            let upload_tx = {
                let guard = session_slot.lock().await;
                guard.as_ref().map(|s| s.upload_tx.clone())
            };
            if let Some(tx) = upload_tx {
                match tx.try_send(TabUploadJob {
                    kind: upload_kind,
                    png_bytes: frame.png_bytes,
                    captured_at_ms: frame.captured_at_ms,
                    force_refresh,
                    manual: !require_wt_focus,
                }) {
                    Ok(()) => {
                        if matches!(upload_kind, TabUploadKind::FlagsRefresh) {
                            last_flags_refresh_ms.store(now_unix_ms(), Ordering::Release);
                        }
                        if matches!(upload_kind, TabUploadKind::FullScout) {
                            store.update(|s| {
                                s.status_banner = Some(StatusBanner::UploadingScoreboard {
                                    width: frame.width,
                                    height: frame.height,
                                });
                            });
                        }
                    }
                    Err(_) => {
                        store.update(|s| {
                            s.status_banner = Some(StatusBanner::UploadQueueBusy);
                        });
                    }
                }
            } else {
                store.update(|s| {
                    s.status_banner = Some(StatusBanner::ScoreboardVerifiedWaitingServer {
                        width: frame.width,
                        height: frame.height,
                    });
                });
            }
        }
        Err(err) => {
            if !require_wt_focus {
                store.update(|s| {
                    s.status_banner = Some(StatusBanner::CaptureFailed(err));
                });
            }
        }
    }
}

/// Downloads, cryptographically verifies, and atomically replaces the running executable,
/// then schedules a race-free relaunch AFTER the GUI host, GPU surface, and `.instance` lock
/// are completely torn down at the end of `main()`.
#[allow(clippy::too_many_arguments)]
fn spawn_apply_verified_update(
    config_store: &Arc<ConfigStore>,
    config_path: PathBuf,
    active_backend: OverlayBackend,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    update_in_flight: Arc<AtomicBool>,
    exit_flag: Arc<AtomicBool>,
    pending_relaunch: Arc<StdMutex<Option<PendingRelaunch>>>,
    force_in_battle: bool,
    manual_trigger: bool,
) {
    if store.load().in_battle && !force_in_battle {
        store.update(|s| {
            s.status_banner = Some(StatusBanner::WaitHangarForUpdate);
        });
        on_repaint();
        return;
    }
    let repo = config_store.load().updater.github_repo.trim().to_owned();
    if repo.is_empty() {
        store.update(|s| {
            s.status_banner = Some(StatusBanner::UpdaterRepoMissing);
        });
        on_repaint();
        return;
    }
    let Some(pubkey) = parse_release_pubkey() else {
        store.update(|s| {
            s.status_banner = Some(StatusBanner::ReleasePubkeyMissing);
        });
        on_repaint();
        return;
    };
    if update_in_flight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    store.update(|s| {
        s.update_apply_in_progress = true;
        s.status_banner = Some(StatusBanner::DownloadingUpdate);
    });
    on_repaint();

    let cfg_store_bg = config_store.clone();
    tokio::spawn(async move {
        match fetch_signed_manifest(&repo, &pubkey).await {
            Ok(manifest) => {
                // Reject downgrade or re-applying the same version even on manual click.
                let is_newer = overlay_net::updater::parse_semver_full(&manifest.version)
                    .zip(overlay_net::updater::parse_semver_full(CURRENT_VERSION))
                    .is_some_and(|(latest, cur)| latest > cur);
                if !is_newer {
                    store.update(|s| {
                        s.update_apply_in_progress = false;
                        s.available_update_version = None;
                        s.available_update_notes = None;
                        s.update_required = false;
                        s.manual_update_required = false;
                        s.status_banner = Some(StatusBanner::UpToDate(CURRENT_VERSION.to_owned()));
                    });
                    update_in_flight.store(false, Ordering::Release);
                    on_repaint();
                    return;
                }
                let writable =
                    resolve_replaceable_binary_path().is_ok_and(|p| is_install_dir_writable(&p));
                let target = current_target_key();
                if writable && let Some(asset) = manifest.targets.get(target) {
                    let battle_check_store = store.clone();
                    match download_and_replace_binary(asset, move || {
                        !force_in_battle && battle_check_store.load().in_battle
                    })
                    .await
                    {
                        Ok(replaced_path) => {
                            // Flush any pending unsaved v2 settings / local / secrets before restart.
                            let codec = platform::secrets::platform_secret_codec();
                            let safe_mode_now = store.load().safe_mode;
                            let _ = persist_v2_storage(
                                &config_path,
                                &cfg_store_bg,
                                codec.as_ref(),
                                safe_mode_now,
                                PersistScope::ALL,
                            );

                            let snap_now = store.load();
                            let mut resume = relaunch::PostUpdateResumeState::capture(
                                active_backend,
                                snap_now.edit_mode,
                                snap_now.ui_hud_studio,
                                snap_now.ui_settings_tab,
                                snap_now.ui_workspace_tab,
                                true,
                            );
                            resume.overlay_visible = snap_now.overlay_visible;
                            let version = manifest.version.clone();
                            {
                                let mut slot = pending_relaunch
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                *slot = Some(PendingRelaunch {
                                    exe_path: replaced_path,
                                    resume,
                                });
                            }
                            store.update(|s| {
                                s.update_apply_in_progress = false;
                                s.available_update_version = None;
                                s.available_update_notes = None;
                                s.update_required = false;
                                s.manual_update_required = false;
                                s.status_banner = Some(StatusBanner::UpdatedRestarting(version));
                            });
                            on_repaint();
                            // Signal main loop to tear down GPU + `.instance`, then relaunch cleanly.
                            exit_flag.store(true, Ordering::Release);
                        }
                        Err(err) => {
                            store.update(|s| {
                                s.update_apply_in_progress = false;
                                s.status_banner = Some(StatusBanner::UpdateFailed(err));
                            });
                        }
                    }
                } else if !writable || overlay_net::updater::is_appimage_runtime() {
                    // Unwritable install dir or AppImage without dedicated bundle: never pop a
                    // browser unexpectedly from a background auto-update timer; only open on click.
                    if manual_trigger {
                        let page = github_releases_page_url(&repo);
                        let _ = open::that_detached(&page);
                    }
                    store.update(|s| {
                        s.update_apply_in_progress = false;
                        s.manual_update_required = true;
                        s.status_banner =
                            Some(StatusBanner::UpdateAvailable(manifest.version.clone()));
                    });
                } else {
                    store.update(|s| {
                        s.update_apply_in_progress = false;
                        s.manual_update_required = true;
                        s.status_banner = Some(StatusBanner::NoReleaseAsset(target.to_owned()));
                    });
                }
            }
            Err(err) => {
                store.update(|s| {
                    s.update_apply_in_progress = false;
                    s.status_banner = Some(StatusBanner::ManifestVerifyFailed(err));
                });
            }
        }
        update_in_flight.store(false, Ordering::Release);
        on_repaint();
    });
}

#[allow(clippy::too_many_arguments)]
async fn check_for_updates_once(
    config_store: &Arc<ConfigStore>,
    config_path: &Path,
    active_backend: OverlayBackend,
    store: &Arc<StateStore>,
    on_repaint: &Arc<dyn Fn() + Send + Sync>,
    update_in_flight: &Arc<AtomicBool>,
    exit_flag: &Arc<AtomicBool>,
    pending_relaunch: &Arc<StdMutex<Option<PendingRelaunch>>>,
    allow_auto_apply: bool,
    manual_feedback: bool,
) -> bool {
    let cfg = config_store.load();
    let repo = cfg.updater.github_repo.trim().to_owned();
    if repo.is_empty() {
        if manual_feedback {
            store.update(|s| {
                s.status_banner = Some(StatusBanner::UpdaterRepoMissing);
            });
            on_repaint();
        }
        return false;
    }
    let Some(pubkey) = parse_release_pubkey() else {
        if manual_feedback {
            store.update(|s| {
                s.status_banner = Some(StatusBanner::ReleasePubkeyMissing);
            });
            on_repaint();
        }
        return false;
    };

    store.update(|s| s.update_check_in_progress = true);
    on_repaint();

    let result = fetch_signed_manifest(&repo, &pubkey).await;
    let checked_ms = now_unix_ms();

    match result {
        Ok(manifest) => {
            let writable =
                resolve_replaceable_binary_path().is_ok_and(|p| is_install_dir_writable(&p));
            let snap = store.load();
            let notes = (!manifest.notes.trim().is_empty()).then_some(manifest.notes.clone());
            let has_asset = manifest.targets.contains_key(current_target_key());
            match evaluate_update(
                CURRENT_VERSION,
                &manifest.version,
                snap.server_min_client_version.as_deref(),
                snap.in_battle,
                writable && has_asset,
            ) {
                UpdateDecision::ReadyToApply {
                    target_version,
                    mandatory,
                } => {
                    store.update(|s| {
                        s.update_check_in_progress = false;
                        s.last_update_check_ms = Some(checked_ms);
                        s.available_update_version = Some(target_version.clone());
                        s.available_update_notes = notes;
                        s.manual_update_required = false;
                        if mandatory {
                            s.update_required = true;
                        }
                        if manual_feedback {
                            s.status_banner =
                                Some(StatusBanner::UpdateAvailable(target_version.clone()));
                        }
                    });
                    on_repaint();
                    let can_auto_install = allow_auto_apply
                        && cfg!(feature = "self-updater")
                        && !snap.updater_disabled_by_env
                        && !is_flatpak_sandbox()
                        && cfg.effective_update_policy().allows_auto_install();
                    if can_auto_install {
                        spawn_apply_verified_update(
                            config_store,
                            config_path.to_path_buf(),
                            active_backend,
                            store.clone(),
                            on_repaint.clone(),
                            update_in_flight.clone(),
                            exit_flag.clone(),
                            pending_relaunch.clone(),
                            false,
                            false,
                        );
                    }
                }
                UpdateDecision::DeferredUntilHangar {
                    target_version,
                    mandatory,
                } => {
                    store.update(|s| {
                        s.update_check_in_progress = false;
                        s.last_update_check_ms = Some(checked_ms);
                        s.available_update_version = Some(target_version.clone());
                        s.available_update_notes = notes;
                        s.manual_update_required = false;
                        if mandatory {
                            s.update_required = true;
                        }
                        if manual_feedback {
                            s.status_banner = Some(StatusBanner::UpdateAvailable(target_version));
                        }
                    });
                    on_repaint();
                }
                UpdateDecision::ManualUpdateRequired {
                    target_version,
                    mandatory,
                } => {
                    store.update(|s| {
                        s.update_check_in_progress = false;
                        s.last_update_check_ms = Some(checked_ms);
                        s.available_update_version = Some(target_version.clone());
                        s.available_update_notes = notes;
                        s.manual_update_required = true;
                        if mandatory {
                            s.update_required = true;
                        }
                        if manual_feedback {
                            s.status_banner = Some(StatusBanner::UpdateAvailable(target_version));
                        }
                    });
                    on_repaint();
                }
                UpdateDecision::UpToDate => {
                    store.update(|s| {
                        s.update_check_in_progress = false;
                        s.last_update_check_ms = Some(checked_ms);
                        s.available_update_version = None;
                        s.available_update_notes = None;
                        s.update_required = false;
                        s.manual_update_required = false;
                        if manual_feedback {
                            s.status_banner =
                                Some(StatusBanner::UpToDate(CURRENT_VERSION.to_owned()));
                        }
                    });
                    on_repaint();
                }
            }
            true
        }
        Err(err) => {
            store.update(|s| {
                s.update_check_in_progress = false;
                if manual_feedback {
                    s.status_banner = Some(StatusBanner::UpdateCheckFailed(err));
                }
            });
            on_repaint();
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_coordinator(
    config_store: Arc<ConfigStore>,
    config_path: PathBuf,
    custom_config_path: Option<PathBuf>,
    backend: OverlayBackend,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    on_audio: Arc<dyn Fn(SseAudioCue) + Send + Sync>,
    exit_flag: Arc<AtomicBool>,
    pending_idle_close: Arc<AtomicBool>,
    pending_relaunch: Arc<StdMutex<Option<PendingRelaunch>>>,
    mut wt_rx: mpsc::Receiver<Wt8111Event>,
    mut action_rx: mpsc::Receiver<UiAction>,
    mut tab_rx: mpsc::Receiver<()>,
    sync_wakeup: Arc<Notify>,
    identity_wakeup: Arc<Notify>,
    mut shutdown: watch::Receiver<bool>,
) {
    let battle_ctx: Arc<Mutex<InitialBattleContext>> =
        Arc::new(Mutex::new(InitialBattleContext::default()));
    let session_slot: Arc<Mutex<Option<ActiveSession>>> =
        Arc::new(Mutex::new(spawn_session_tasks(
            config_store.clone(),
            store.clone(),
            on_repaint.clone(),
            on_audio.clone(),
            InitialBattleContext::default(),
            None,
            sync_wakeup.clone(),
        )));
    let capture_in_flight = Arc::new(AtomicBool::new(false));
    let last_flags_refresh_ms = Arc::new(AtomicU64::new(0));
    let update_in_flight = Arc::new(AtomicBool::new(false));
    let reconnect_notify = Arc::new(Notify::new());

    // Automatic registration-free session manager:
    // - Obtains an open-access session via `POST /api/overlay/v1/auth/open` with the locally
    //   detected War Thunder identity (`Saves/` + `8111/replay/start` oracle);
    // - Automatically re-acquires a fresh session after server restarts / token expiry (`Revoked`);
    // - Seamlessly upgrades the open session whenever War Thunder launches or switches accounts.
    {
        let ac_cfg = config_store.clone();
        let ac_path = config_path.clone();
        let ac_store = store.clone();
        let ac_slot = session_slot.clone();
        let ac_battle = battle_ctx.clone();
        let ac_repaint = on_repaint.clone();
        let ac_audio = on_audio.clone();
        let ac_notify = reconnect_notify.clone();
        let ac_identity_wake = identity_wakeup.clone();
        let ac_sync_wake = sync_wakeup.clone();
        let mut ac_shutdown = shutdown.clone();
        tokio::spawn(async move {
            // Brief head start so initial local Saves/ scan populates `local_wt_identity` first.
            tokio::select! {
                _ = ac_shutdown.changed() => return,
                () = tokio::time::sleep(Duration::from_millis(250)) => {}
            }

            let mut fail_streak: u8 = 0;
            let mut last_attempt: Option<Instant> = None;
            let mut open_auth_blocked = false;
            let mut tick = tokio::time::interval(Duration::from_secs(2));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                let (manual_trigger, identity_trigger) = tokio::select! {
                    _ = ac_shutdown.changed() => return,
                    () = ac_notify.notified() => (true, false),
                    () = ac_identity_wake.notified() => (false, true),
                    _ = tick.tick() => (false, false),
                };
                if manual_trigger {
                    fail_streak = 0;
                    last_attempt = None;
                    open_auth_blocked = false;
                } else if identity_trigger {
                    // Instant open-session upgrade on WT account switch without resetting server blocks.
                    last_attempt = None;
                }

                // Pure local WTRTI mode when no server URL is configured.
                if ac_cfg.load().server_url().is_none() {
                    fail_streak = 0;
                    continue;
                }

                let snap = ac_store.load();
                if snap.auth_in_progress {
                    continue;
                }
                let current_uid = if snap.wt_identity_unknown_live {
                    None
                } else {
                    snap.local_wt_identity
                        .as_ref()
                        .filter(|id| !id.not_logged_in)
                        .map(|id| id.wt_user_id.clone())
                };
                let explicitly_unidentified_live = snap.wt_identity_unknown_live
                    || snap
                        .local_wt_identity
                        .as_ref()
                        .is_some_and(|id| id.not_logged_in);

                let server_bound_uid = snap
                    .member
                    .as_ref()
                    .and_then(|m| m.wt_account.as_ref())
                    .map(|a| a.wt_user_id.as_str())
                    .filter(|s| !s.is_empty());

                let (has_session, is_open_session, needs_uid_upgrade) = {
                    let mut guard = ac_slot.lock().await;
                    match guard.as_mut() {
                        None => (false, false, false),
                        Some(active) => {
                            // Adopt the already-bound WT account from `/me` on startup so a saved
                            // `wto_open_` session is not torn down needlessly on boot.
                            if active.is_open_session
                                && active.bound_wt_user_id.is_none()
                                && let Some(srv_uid) = server_bound_uid
                            {
                                active.bound_wt_user_id = Some(srv_uid.to_owned());
                            }
                            // Wait until `hello` / `/me` has populated `snap.member` so we adopt
                            // the server-bound WT UID before deciding whether an upgrade or
                            // login-screen guest downgrade is needed.
                            let uid_changed = (current_uid.is_some()
                                && active.bound_wt_user_id != current_uid)
                                || (explicitly_unidentified_live
                                    && active.bound_wt_user_id.is_some());
                            let upgrade = active.is_open_session
                                && !snap.in_battle
                                && snap.member.is_some()
                                && matches!(snap.connection, ConnectionState::Connected)
                                && uid_changed;
                            (true, active.is_open_session, upgrade)
                        }
                    }
                };

                // Distinguish recoverable access gates (where the existing Discord session must
                // remain intact while polling `/me`) from permanent revocations.
                let revoked_reason = match &snap.connection {
                    ConnectionState::Revoked { reason } => Some(reason.as_str()),
                    _ => None,
                };
                if let Some(reason) = revoked_reason {
                    if is_recoverable_revocation(reason) && !manual_trigger {
                        continue;
                    }
                    let lower = reason.trim().to_ascii_lowercase();
                    if (lower == "banned" || lower == "logout" || !is_open_session)
                        && !manual_trigger
                    {
                        // Do not silently wipe or downgrade a revoked/logged-out Discord session
                        // into an anonymous `/auth/open` loop; keep `AccessRevoked` visible.
                        continue;
                    }
                }

                let is_revoked_open = revoked_reason.is_some() && is_open_session;
                let needs_connect =
                    !open_auth_blocked && (!has_session || is_revoked_open || needs_uid_upgrade);
                if !needs_connect && !manual_trigger {
                    fail_streak = 0;
                    continue;
                }

                let backoff = match fail_streak {
                    0 => Duration::ZERO,
                    1 => Duration::from_secs(2),
                    2 => Duration::from_secs(5),
                    3 => Duration::from_secs(15),
                    _ => Duration::from_secs(30),
                };
                if !manual_trigger && last_attempt.is_some_and(|t| t.elapsed() < backoff) {
                    continue;
                }
                last_attempt = Some(Instant::now());

                if is_revoked_open {
                    ac_cfg.update(|c| c.server.session_token.clear());
                }

                match establish_open_session(
                    &ac_cfg,
                    &ac_path,
                    &ac_store,
                    &ac_slot,
                    &ac_battle,
                    &ac_repaint,
                    &ac_audio,
                    &ac_sync_wake,
                )
                .await
                {
                    Ok(()) => {
                        fail_streak = 0;
                        open_auth_blocked = false;
                        if manual_trigger {
                            ac_store.update(|s| {
                                s.status_banner = Some(StatusBanner::ConnectedToServer);
                            });
                        }
                        ac_repaint();
                    }
                    Err(err) => {
                        fail_streak = fail_streak.saturating_add(1);
                        let lower_err = err.to_ascii_lowercase();
                        if lower_err.contains("banned") {
                            open_auth_blocked = true;
                            if let Some(prev) = ac_slot.lock().await.take() {
                                prev.shutdown_and_retire(false).await;
                            }
                            ac_store.update(|s| {
                                s.connection = ConnectionState::Revoked {
                                    reason: "banned".to_owned(),
                                };
                                s.status_banner =
                                    Some(StatusBanner::AccessRevoked("banned".to_owned()));
                            });
                            ac_repaint();
                        } else if err.contains("403") || lower_err.contains("open_access_disabled")
                        {
                            // Server requires Discord login — stop hammering `/auth/open`.
                            open_auth_blocked = true;
                            if let Some(prev) = ac_slot.lock().await.take() {
                                prev.shutdown_and_retire(false).await;
                            }
                            ac_store.update(|s| {
                                s.connection = ConnectionState::Revoked {
                                    reason: "discord_login_required".to_owned(),
                                };
                                s.status_banner = Some(StatusBanner::AccessRevoked(
                                    "discord_login_required".to_owned(),
                                ));
                            });
                            ac_repaint();
                        } else if manual_trigger {
                            ac_store.update(|s| {
                                s.status_banner = Some(StatusBanner::ConnectionFailed(err));
                            });
                            ac_repaint();
                        }
                    }
                }
            }
        });
    }

    // Background War Thunder font sync: fetches the full WT 2.55–2.63 UI font stack
    // (`symbols_skyquake`, `PT Sans`, `Fira Sans Condensed`, `JetBrains Mono NL`) from wtbot
    // on startup, whenever /me advertises a new fontsVersion after a War Thunder patch,
    // when server_url changes, and periodically every 6 hours while in hangar.
    {
        let font_cfg = config_store.clone();
        let font_path = config_path.clone();
        let font_store = store.clone();
        let font_repaint = on_repaint.clone();
        let mut font_shutdown = shutdown.clone();
        tokio::spawn(async move {
            const PERIODIC_SYNC_INTERVAL: Duration = Duration::from_secs(6 * 3_600);
            const WATCH_TICK: Duration = Duration::from_secs(15);
            let mut last_attempt_at: Option<Instant> = None;
            let mut fail_streak: u8 = 0;
            let mut last_synced_url: Option<String> = None;
            let mut last_synced_version: Option<String> =
                wt_fonts::current_snapshot().version.clone();
            let mut interval = tokio::time::interval(WATCH_TICK);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                tokio::select! {
                    _ = font_shutdown.changed() => return,
                    _ = interval.tick() => {
                        let snap = font_store.load();
                        let Some(desired_url) = font_cfg
                            .load()
                            .server_url()
                            .and_then(|u| normalize_server_url(u).ok())
                        else {
                            continue;
                        };
                        let url_changed = last_synced_url.as_deref() != Some(desired_url.as_str());
                        if url_changed {
                            fail_streak = 0;
                        }
                        if snap.in_battle && last_synced_version.is_some() && !url_changed {
                            continue;
                        }
                        let backoff = match fail_streak {
                            0 => Duration::from_secs(60),
                            1 => Duration::from_secs(180),
                            _ => Duration::from_secs(600),
                        };
                        let version_changed = !snap.in_battle
                            && snap
                                .server_fonts_version
                                .as_ref()
                                .is_some_and(|v| last_synced_version.as_deref() != Some(v.as_str()));
                        if version_changed {
                            fail_streak = 0;
                        }
                        let periodic_due = !snap.in_battle
                            && last_attempt_at.is_none_or(|t| t.elapsed() >= PERIODIC_SYNC_INTERVAL);
                        let initial_retry = last_synced_version.is_none()
                            && last_attempt_at.is_none_or(|t| t.elapsed() >= backoff);

                        if !(url_changed || version_changed || periodic_due || initial_retry) {
                            continue;
                        }
                        if fail_streak > 0
                            && !version_changed
                            && last_attempt_at.is_some_and(|t| t.elapsed() < backoff)
                        {
                            continue;
                        }
                        last_attempt_at = Some(Instant::now());
                        match wt_fonts::sync_fonts_from_server(&desired_url, &font_path).await {
                            Ok(Some(loaded)) => {
                                fail_streak = 0;
                                last_synced_version.clone_from(&loaded.version);
                                last_synced_url = Some(desired_url);
                                wt_fonts::publish_fonts(loaded);
                                font_store.update(|s| s.wt_fonts_loaded = true);
                                font_repaint();
                            }
                            Ok(None) => {
                                fail_streak = 0;
                                last_synced_url = Some(desired_url);
                                if let Some(v) = snap.server_fonts_version.clone() {
                                    last_synced_version = Some(v);
                                }
                            }
                            Err(err) => {
                                fail_streak = fail_streak.saturating_add(1);
                                eprintln!("[fonts] War Thunder font sync deferred ({desired_url}): {err}");
                            }
                        }
                    }
                }
            }
        });
    }

    // Background War Thunder icon atlas sync: fetches the packed War Thunder UI & nation flag
    // sprite atlas (`atlas.png` + `manifest.json`) from wtbot on startup, whenever /me advertises
    // a new `iconsVersion` after a War Thunder patch, on server URL change, and every 6 hours.
    {
        let icon_cfg = config_store.clone();
        let icon_path = config_path.clone();
        let icon_store = store.clone();
        let icon_repaint = on_repaint.clone();
        let mut icon_shutdown = shutdown.clone();
        tokio::spawn(async move {
            const PERIODIC_SYNC_INTERVAL: Duration = Duration::from_secs(6 * 3_600);
            const WATCH_TICK: Duration = Duration::from_secs(15);
            let mut last_attempt_at: Option<Instant> = None;
            let mut fail_streak: u8 = 0;
            let mut last_synced_url: Option<String> = None;
            let mut last_synced_version: Option<String> =
                wt_icons::current_snapshot().version.clone();
            let mut interval = tokio::time::interval(WATCH_TICK);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                tokio::select! {
                    _ = icon_shutdown.changed() => return,
                    _ = interval.tick() => {
                        let snap = icon_store.load();
                        let Some(desired_url) = icon_cfg
                            .load()
                            .server_url()
                            .and_then(|u| normalize_server_url(u).ok())
                        else {
                            continue;
                        };
                        let url_changed = last_synced_url.as_deref() != Some(desired_url.as_str());
                        if url_changed {
                            fail_streak = 0;
                        }
                        if snap.in_battle && last_synced_version.is_some() && !url_changed {
                            continue;
                        }
                        let backoff = match fail_streak {
                            0 => Duration::from_secs(60),
                            1 => Duration::from_secs(180),
                            _ => Duration::from_secs(600),
                        };
                        let version_changed = !snap.in_battle
                            && snap
                                .server_icons_version
                                .as_ref()
                                .is_some_and(|v| last_synced_version.as_deref() != Some(v.as_str()));
                        if version_changed {
                            fail_streak = 0;
                        }
                        let periodic_due = !snap.in_battle
                            && last_attempt_at.is_none_or(|t| t.elapsed() >= PERIODIC_SYNC_INTERVAL);
                        let initial_retry = last_synced_version.is_none()
                            && last_attempt_at.is_none_or(|t| t.elapsed() >= backoff);

                        if !(url_changed || version_changed || periodic_due || initial_retry) {
                            continue;
                        }
                        if fail_streak > 0
                            && !version_changed
                            && last_attempt_at.is_some_and(|t| t.elapsed() < backoff)
                        {
                            continue;
                        }
                        last_attempt_at = Some(Instant::now());
                        match wt_icons::sync_icon_atlas_from_server(&desired_url, &icon_path).await {
                            Ok(Some(loaded)) => {
                                fail_streak = 0;
                                last_synced_version.clone_from(&loaded.version);
                                last_synced_url = Some(desired_url);
                                wt_icons::publish_icon_atlas(loaded);
                                icon_store.update(|s| s.wt_icons_loaded = true);
                                icon_repaint();
                            }
                            Ok(None) => {
                                fail_streak = 0;
                                last_synced_url = Some(desired_url);
                                if let Some(v) = snap.server_icons_version.clone() {
                                    last_synced_version = Some(v);
                                }
                            }
                            Err(err) => {
                                fail_streak = fail_streak.saturating_add(1);
                                eprintln!("[icons] War Thunder icon atlas sync deferred ({desired_url}): {err}");
                            }
                        }
                    }
                }
            }
        });
    }

    // Smart adaptive auto-updater loop:
    // - checks immediately on startup (with fast 30s / 120s retry if offline at boot);
    // - re-checks periodically at the user's configured interval (default 15 minutes);
    // - reacts immediately when `/api/overlay/v1/me` advertises a newer `minClientVersion`.
    {
        let upd_cfg = config_store.clone();
        let upd_cfg_path = config_path.clone();
        let upd_store = store.clone();
        let upd_repaint = on_repaint.clone();
        let upd_flag = update_in_flight.clone();
        let upd_exit = exit_flag.clone();
        let upd_relaunch = pending_relaunch.clone();
        let mut upd_shutdown = shutdown.clone();
        tokio::spawn(async move {
            let mut last_attempt: Option<Instant> = None;
            let mut last_ok = false;
            let mut fail_streak: u8 = 0;
            let mut triggered_min_ver: Option<String> = None;
            let mut tick = tokio::time::interval(Duration::from_secs(20));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            loop {
                tokio::select! {
                    _ = upd_shutdown.changed() => return,
                    _ = tick.tick() => {
                        let cfg = upd_cfg.load();
                        let snap = upd_store.load();

                        let server_requires_newer = snap
                            .server_min_client_version
                            .as_ref()
                            .is_some_and(|min_v| {
                                overlay_net::updater::parse_semver_full(CURRENT_VERSION)
                                    .zip(overlay_net::updater::parse_semver_full(min_v))
                                    .is_some_and(|(cur, min)| cur < min)
                            });

                        let policy = cfg.effective_update_policy();
                        let background_allowed = cfg!(feature = "self-updater")
                            && !snap.updater_disabled_by_env
                            && cfg.privacy_notice_accepted()
                            && policy.allows_background_checks();

                        if !background_allowed {
                            // Never bypass ManualOnly or an unaccepted Privacy Notice with hidden
                            // GitHub requests: surface a manual update notice banner instead.
                            if server_requires_newer && !snap.update_required {
                                upd_store.update(|s| s.update_required = true);
                                upd_repaint();
                            }
                            continue;
                        }

                        let server_forces_check = server_requires_newer
                            && snap
                                .server_min_client_version
                                .as_deref()
                                .is_some_and(|min_v| triggered_min_ver.as_deref() != Some(min_v));

                        if snap.in_battle && !server_forces_check && last_attempt.is_some() {
                            continue;
                        }

                        let interval = Duration::from_secs(
                            cfg.updater.check_interval_minutes.clamp(5, 1_440) * 60,
                        );
                        let retry_delay = match fail_streak {
                            1 => Duration::from_secs(30),
                            2 => Duration::from_secs(120),
                            _ => interval,
                        };
                        let due = server_forces_check
                            || last_attempt.is_none()
                            || last_attempt.is_some_and(|t| {
                                t.elapsed() >= if last_ok { interval } else { retry_delay }
                            });
                        if !due {
                            continue;
                        }

                        if server_forces_check {
                            triggered_min_ver.clone_from(&snap.server_min_client_version);
                        }
                        last_attempt = Some(Instant::now());
                        let ok = check_for_updates_once(
                            &upd_cfg,
                            &upd_cfg_path,
                            backend,
                            &upd_store,
                            &upd_repaint,
                            &upd_flag,
                            &upd_exit,
                            &upd_relaunch,
                            true,
                            false,
                        )
                        .await;
                        last_ok = ok;
                        fail_streak = if ok {
                            0
                        } else {
                            fail_streak.saturating_add(1)
                        };
                    }
                }
            }
        });
    }

    let mut active_auth_task: Option<tokio::task::JoinHandle<()>> = None;
    let secret_codec = platform::secrets::platform_secret_codec();
    let import_payload_seq = Arc::new(AtomicU64::new(0));
    // Coalesced off-thread v2 persistence (`settings.json` + `local.json`) so rapid HUD/slider
    // edits never block the async coordinator or GPU render loop.
    let hud_save_notify = Arc::new(Notify::new());
    let hud_save_announce = Arc::new(AtomicBool::new(false));
    let save_local_flag = Arc::new(AtomicBool::new(false));
    // Debounced auto-backup state: edits arm a 15s idle settle window (reset on each new edit)
    // and flush immediately when closing Edit Mode / exiting so each editing burst yields one
    // clean, content-deduplicated auto-backup inside `backups/auto/`.
    let auto_backup_dirty = Arc::new(AtomicBool::new(false));
    let auto_backup_armed = Arc::new(Notify::new());
    {
        let ab_cfg = config_store.clone();
        let ab_config_path = config_path.clone();
        let ab_store = store.clone();
        let ab_repaint = on_repaint.clone();
        let ab_dirty = auto_backup_dirty.clone();
        let ab_armed = auto_backup_armed.clone();
        let mut ab_shutdown = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = ab_shutdown.changed() => return,
                    () = ab_armed.notified() => {}
                }
                // Wait for 15 seconds of quiet after the latest overlay edit.
                loop {
                    tokio::select! {
                        _ = ab_shutdown.changed() => return,
                        () = ab_armed.notified() => {}
                        () = tokio::time::sleep(Duration::from_secs(15)) => break,
                    }
                }
                if !ab_dirty.swap(false, Ordering::AcqRel) {
                    continue;
                }
                let safe_mode_now = ab_store.load().safe_mode;
                let cfg_now = ab_cfg.load();
                if safe_mode_now || !cfg_now.backup.auto_backup_enabled {
                    continue;
                }
                let ws_now = ab_cfg.hud_workspace().load();
                let portable = PortableSettings::from_runtime(&cfg_now, &ws_now);
                let max_bytes = cfg_now.backup.auto_backup_max_bytes();
                let paths = ConfigPaths::from_config_path(&ab_config_path);
                let res = tokio::task::spawn_blocking(move || {
                    let created =
                        create_auto_backup(&paths, &portable, BackupReason::AutoEdit, max_bytes);
                    match created {
                        Ok(Some(_)) => Some(list_settings_backups(&paths)),
                        _ => None,
                    }
                })
                .await;
                if let Ok(Some(list)) = res {
                    ab_store.update(|s| s.available_backups = list);
                    ab_repaint();
                }
            }
        });
    }
    {
        let hs_cfg = config_store.clone();
        let hs_config_path = config_path.clone();
        let hs_codec = secret_codec.clone();
        let hs_store = store.clone();
        let hs_repaint = on_repaint.clone();
        let hs_notify = hud_save_notify.clone();
        let hs_announce = hud_save_announce.clone();
        let hs_local = save_local_flag.clone();
        let hs_ab_dirty = auto_backup_dirty.clone();
        let hs_ab_armed = auto_backup_armed.clone();
        let mut hs_shutdown = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = hs_shutdown.changed() => return,
                    () = hs_notify.notified() => {
                        // Coalesce back-to-back config + HUD workspace save notifications from the
                        // same frame/hotkey action into a single atomic `settings.json` write.
                        tokio::time::sleep(Duration::from_millis(25)).await;
                        let announce = hs_announce.swap(false, Ordering::AcqRel);
                        let include_local = hs_local.swap(false, Ordering::AcqRel);
                        let safe_mode_now = hs_store.load().safe_mode;
                        let cfg_clone = hs_cfg.clone();
                        let path_clone = hs_config_path.clone();
                        let codec_clone = hs_codec.clone();
                        let scope = PersistScope {
                            settings: true,
                            local: include_local,
                            secrets: false,
                        };
                        let res = tokio::task::spawn_blocking(move || {
                            persist_v2_storage(
                                &path_clone,
                                &cfg_clone,
                                codec_clone.as_ref(),
                                safe_mode_now,
                                scope,
                            )
                        })
                        .await;
                        match res {
                            Ok(Ok(read_only_hit)) => {
                                if !safe_mode_now && hs_cfg.load().backup.auto_backup_enabled {
                                    hs_ab_dirty.store(true, Ordering::Release);
                                    hs_ab_armed.notify_one();
                                }
                                if read_only_hit {
                                    hs_store.update(|s| {
                                        s.settings_read_only = true;
                                    });
                                    hs_repaint();
                                } else if announce {
                                    let target_display = ConfigPaths::from_config_path(&hs_config_path)
                                        .settings_json
                                        .display()
                                        .to_string();
                                    hs_store.update(|s| {
                                        s.status_banner = Some(StatusBanner::HudSaved(target_display));
                                    });
                                    hs_repaint();
                                }
                            }
                            Ok(Err(err)) => {
                                hs_store.update(|s| {
                                    s.status_banner = Some(StatusBanner::HudSaveFailed(err));
                                });
                                hs_repaint();
                            }
                            Err(err) => {
                                hs_store.update(|s| {
                                    s.status_banner =
                                        Some(StatusBanner::HudSaveFailed(err.to_string()));
                                });
                                hs_repaint();
                            }
                        }
                    }
                }
            }
        });
    }

    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if let Some(handle) = active_auth_task.take() {
                    handle.abort();
                }
                if let Some(active) = session_slot.lock().await.take() {
                    let _ = active.shutdown_tx.send(true);
                }
                return;
            }
            Some(ev) = wt_rx.recv() => {
                {
                    let mut ctx = battle_ctx.lock().await;
                    match &ev {
                        Wt8111Event::BattleStarted { map_generation, started_at_ms }
                        | Wt8111Event::BattleSwitched { map_generation, started_at_ms } => {
                            pending_idle_close.store(false, Ordering::Release);
                            ctx.map_generation = Some(*map_generation);
                            ctx.started_at_ms = Some(*started_at_ms);
                            ctx.local_map = None;
                            last_flags_refresh_ms.store(0, Ordering::Release);
                        }
                        Wt8111Event::BattleEnded => {
                            *ctx = InitialBattleContext::default();
                            last_flags_refresh_ms.store(0, Ordering::Release);
                            let cfg_now = config_store.load();
                            let snap_now = store.load();
                            let updater_allowed = cfg!(feature = "self-updater")
                                && !snap_now.updater_disabled_by_env
                                && !overlay_net::updater::is_flatpak_sandbox()
                                && cfg_now.privacy_notice_accepted();
                            let policy = cfg_now.effective_update_policy();
                            if updater_allowed
                                && policy.allows_auto_install()
                                && snap_now.available_update_version.is_some()
                                && !snap_now.manual_update_required
                            {
                                spawn_apply_verified_update(
                                    &config_store,
                                    config_path.clone(),
                                    backend,
                                    store.clone(),
                                    on_repaint.clone(),
                                    update_in_flight.clone(),
                                    exit_flag.clone(),
                                    pending_relaunch.clone(),
                                    false,
                                    false,
                                );
                            } else if updater_allowed && policy.allows_background_checks() {
                                let interval_ms =
                                    cfg_now.updater.check_interval_minutes.clamp(5, 1_440) * 60_000;
                                let stale = snap_now.last_update_check_ms.is_none_or(|ts| {
                                    now_unix_ms().saturating_sub(ts) >= interval_ms
                                });
                                if stale {
                                    let u_cfg = config_store.clone();
                                    let u_cfg_path = config_path.clone();
                                    let u_store = store.clone();
                                    let u_repaint = on_repaint.clone();
                                    let u_flag = update_in_flight.clone();
                                    let u_exit = exit_flag.clone();
                                    let u_relaunch = pending_relaunch.clone();
                                    tokio::spawn(async move {
                                        let _ = check_for_updates_once(
                                            &u_cfg,
                                            &u_cfg_path,
                                            backend,
                                            &u_store,
                                            &u_repaint,
                                            &u_flag,
                                            &u_exit,
                                            &u_relaunch,
                                            true,
                                            false,
                                        )
                                        .await;
                                    });
                                }
                            }
                        }
                        Wt8111Event::LocalMapReady(map) => {
                            ctx.local_map = Some(map.clone());
                        }
                        Wt8111Event::HudMessages { .. } | Wt8111Event::UrgentTelemetry => {}
                    }
                }

                let fwd = {
                    let guard = session_slot.lock().await;
                    guard.as_ref().map(|s| s.wt_forward_tx.clone())
                };
                if let Some(tx) = fwd {
                    // Use bounded async send for all events (including `/hudmsg` and
                    // `UrgentTelemetry`) so burst load does not silently drop already-advanced
                    // killfeed cursors or urgent combat telemetry.
                    let wait = if matches!(
                        ev,
                        Wt8111Event::HudMessages { .. } | Wt8111Event::UrgentTelemetry
                    ) {
                        Duration::from_millis(100)
                    } else {
                        Duration::from_millis(250)
                    };
                    let _ = tokio::time::timeout(wait, tx.send(ev)).await;
                }
            }
            Some(()) = tab_rx.recv() => {
                if config_store.load().capture.auto_capture_tab {
                    tokio::spawn(attempt_capture_and_queue(
                        backend,
                        config_store.clone(),
                        store.clone(),
                        session_slot.clone(),
                        capture_in_flight.clone(),
                        last_flags_refresh_ms.clone(),
                        on_repaint.clone(),
                        true,
                        false,
                    ));
                }
            }
            Some(action) = action_rx.recv() => {
                match action {
                    UiAction::ReconnectServer => {
                        if let Some(handle) = active_auth_task.take() {
                            handle.abort();
                        }
                        if let Some(prev) = session_slot.lock().await.take() {
                            let retire_open = prev.is_open_session;
                            prev.shutdown_and_retire(retire_open).await;
                        }
                        let existing_tok = config_store.load().session_token().map(str::to_owned);
                        let is_discord_token = existing_tok
                            .as_deref()
                            .is_some_and(|t| !t.is_empty() && !t.starts_with("wto_open_"));
                        if !is_discord_token {
                            config_store.update(|c| c.server.session_token.clear());
                        }
                        store.update(|s| {
                            s.auth_in_progress = false;
                            s.connection = ConnectionState::Connecting;
                            s.status_banner = Some(StatusBanner::ConnectingToServer);
                        });
                        on_repaint();
                        if is_discord_token {
                            let seed = battle_ctx.lock().await.clone();
                            let mut guard = session_slot.lock().await;
                            *guard = spawn_session_tasks(
                                config_store.clone(),
                                store.clone(),
                                on_repaint.clone(),
                                on_audio.clone(),
                                seed,
                                None,
                                sync_wakeup.clone(),
                            );
                        } else {
                            reconnect_notify.notify_one();
                        }
                    }
                    UiAction::StartDiscordOAuth => {
                        if let Some(handle) = active_auth_task.take() {
                            handle.abort();
                        }
                        let Some(server_url) = config_store
                            .load()
                            .server_url()
                            .and_then(|u| normalize_server_url(u).ok())
                        else {
                            store.update(|s| {
                                s.auth_in_progress = false;
                                s.status_banner = Some(StatusBanner::ConnectionFailed(
                                    "Server URL is not configured".to_owned(),
                                ));
                            });
                            on_repaint();
                            continue;
                        };
                        store.update(|s| {
                            s.auth_in_progress = true;
                            s.active_link_code = None;
                            s.status_banner = Some(StatusBanner::ConnectingToServer);
                        });
                        on_repaint();
                        let t_cfg = config_store.clone();
                        let t_path = config_path.clone();
                        let t_store = store.clone();
                        let t_slot = session_slot.clone();
                        let t_battle = battle_ctx.clone();
                        let t_repaint = on_repaint.clone();
                        let t_audio = on_audio.clone();
                        let t_sync_wake = sync_wakeup.clone();
                        let device_lbl = resolved_device_label(&config_store.load());
                        active_auth_task = Some(tokio::spawn(async move {
                            let res = login_via_discord_oauth(
                                &server_url,
                                &device_lbl,
                                Duration::from_secs(180),
                            )
                            .await;
                            match res {
                                Ok(auth) => {
                                    let _ = t_cfg.update(|c| {
                                        c.server.url.clone_from(&server_url);
                                        c.server.session_token = auth.token;
                                    });
                                    let codec = platform::secrets::platform_secret_codec();
                                    let _ = persist_v2_storage(
                                        &t_path,
                                        &t_cfg,
                                        codec.as_ref(),
                                        false,
                                        PersistScope::LOCAL_AND_SECRETS,
                                    );
                                    let prev_session = t_slot.lock().await.take();
                                    if let Some(prev) = prev_session {
                                        let retire_open = prev.is_open_session;
                                        prev.shutdown_and_retire(retire_open).await;
                                    }
                                    let seed = t_battle.lock().await.clone();
                                    t_store.clear_server_session_state();
                                    {
                                        let mut guard = t_slot.lock().await;
                                        *guard = spawn_session_tasks(
                                            t_cfg,
                                            t_store.clone(),
                                            t_repaint.clone(),
                                            t_audio,
                                            seed,
                                            None,
                                            t_sync_wake,
                                        );
                                    }
                                    t_store.update(|s| {
                                        s.connection = ConnectionState::Connecting;
                                        s.auth_in_progress = false;
                                        s.status_banner = Some(StatusBanner::ConnectedToServer);
                                    });
                                }
                                Err(err) => {
                                    t_store.update(|s| {
                                        s.auth_in_progress = false;
                                        s.status_banner =
                                            Some(StatusBanner::ConnectionFailed(err));
                                    });
                                }
                            }
                            t_repaint();
                        }));
                    }
                    UiAction::StartDiscordLinkCode => {
                        if let Some(handle) = active_auth_task.take() {
                            handle.abort();
                        }
                        let Some(server_url) = config_store
                            .load()
                            .server_url()
                            .and_then(|u| normalize_server_url(u).ok())
                        else {
                            store.update(|s| {
                                s.auth_in_progress = false;
                                s.status_banner = Some(StatusBanner::ConnectionFailed(
                                    "Server URL is not configured".to_owned(),
                                ));
                            });
                            on_repaint();
                            continue;
                        };
                        store.update(|s| {
                            s.auth_in_progress = true;
                            s.active_link_code = None;
                            s.status_banner = Some(StatusBanner::ConnectingToServer);
                        });
                        on_repaint();
                        let t_cfg = config_store.clone();
                        let t_path = config_path.clone();
                        let t_store = store.clone();
                        let t_slot = session_slot.clone();
                        let t_battle = battle_ctx.clone();
                        let t_repaint = on_repaint.clone();
                        let t_audio = on_audio.clone();
                        let t_sync_wake = sync_wakeup.clone();
                        let device_lbl = resolved_device_label(&config_store.load());
                        active_auth_task = Some(tokio::spawn(async move {
                            match start_discord_link_code(&server_url, &device_lbl).await {
                                Ok(link) => {
                                    t_store.update(|s| {
                                        s.active_link_code = Some(link.code.clone());
                                        s.status_banner = Some(StatusBanner::CustomInfo(format!(
                                            "/overlay link {}",
                                            link.code
                                        )));
                                    });
                                    t_repaint();
                                    match poll_discord_link_code(
                                        &server_url,
                                        &link.link_id,
                                        &link.poll_secret,
                                        Duration::from_secs(300),
                                    )
                                    .await
                                    {
                                        Ok(token) => {
                                            let _ = t_cfg.update(|c| {
                                                c.server.url.clone_from(&server_url);
                                                c.server.session_token = token;
                                            });
                                            let codec = platform::secrets::platform_secret_codec();
                                            let _ = persist_v2_storage(
                                                &t_path,
                                                &t_cfg,
                                                codec.as_ref(),
                                                false,
                                                PersistScope::LOCAL_AND_SECRETS,
                                            );
                                            let prev_session = t_slot.lock().await.take();
                                            if let Some(prev) = prev_session {
                                                let retire_open = prev.is_open_session;
                                                prev.shutdown_and_retire(retire_open).await;
                                            }
                                            let seed = t_battle.lock().await.clone();
                                            t_store.clear_server_session_state();
                                            {
                                                let mut guard = t_slot.lock().await;
                                                *guard = spawn_session_tasks(
                                                    t_cfg,
                                                    t_store.clone(),
                                                    t_repaint.clone(),
                                                    t_audio,
                                                    seed,
                                                    None,
                                                    t_sync_wake,
                                                );
                                            }
                                            t_store.update(|s| {
                                                s.connection = ConnectionState::Connecting;
                                                s.auth_in_progress = false;
                                                s.active_link_code = None;
                                                s.status_banner =
                                                    Some(StatusBanner::ConnectedToServer);
                                            });
                                        }
                                        Err(err) => {
                                            t_store.update(|s| {
                                                s.auth_in_progress = false;
                                                s.active_link_code = None;
                                                s.status_banner =
                                                    Some(StatusBanner::ConnectionFailed(err));
                                            });
                                        }
                                    }
                                }
                                Err(err) => {
                                    t_store.update(|s| {
                                        s.auth_in_progress = false;
                                        s.status_banner =
                                            Some(StatusBanner::ConnectionFailed(err));
                                    });
                                }
                            }
                            t_repaint();
                        }));
                    }
                    UiAction::StartWtVerify => {
                        let client = {
                            let guard = session_slot.lock().await;
                            guard.as_ref().map(|s| s.client.clone())
                        };
                        if let Some(client) = client {
                            let t_store = store.clone();
                            let t_repaint = on_repaint.clone();
                            tokio::spawn(async move {
                                match client.start_wt_link().await {
                                    Ok(resp) => {
                                        t_store.update(|s| {
                                            s.active_wt_verify_code = Some(resp.code.clone());
                                            s.status_banner = Some(StatusBanner::CustomInfo(
                                                format!(
                                                    "{} -> {}",
                                                    resp.code, resp.target_hint
                                                ),
                                            ));
                                        });
                                    }
                                    Err(err) => {
                                        t_store.update(|s| {
                                            s.status_banner =
                                                Some(StatusBanner::ConnectionFailed(err));
                                        });
                                    }
                                }
                                t_repaint();
                            });
                        } else {
                            store.update(|s| {
                                s.status_banner = Some(StatusBanner::NotConnectedYet);
                            });
                            on_repaint();
                        }
                    }
                    UiAction::LogoutSession => {
                        if let Some(handle) = active_auth_task.take() {
                            handle.abort();
                        }
                        if let Some(active) = session_slot.lock().await.take() {
                            active.shutdown_and_retire(true).await;
                        }
                        let _ = config_store.update(|c| c.server.session_token.clear());
                        let _ = persist_v2_storage(
                            &config_path,
                            &config_store,
                            secret_codec.as_ref(),
                            false,
                            PersistScope::LOCAL_AND_SECRETS,
                        );
                        store.clear_server_session_state();
                        store.update(|s| {
                            s.connection = ConnectionState::Revoked {
                                reason: "logout".to_owned(),
                            };
                            s.auth_in_progress = false;
                            s.status_banner = None;
                        });
                        on_repaint();
                    }
                    UiAction::ManualTabCapture { force_refresh } => {
                        tokio::spawn(attempt_capture_and_queue(
                            backend,
                            config_store.clone(),
                            store.clone(),
                            session_slot.clone(),
                            capture_in_flight.clone(),
                            last_flags_refresh_ms.clone(),
                            on_repaint.clone(),
                            false,
                            force_refresh,
                        ));
                    }
                    UiAction::CommanderAction {
                        action,
                        sector,
                        note,
                        map_pos,
                    } => {
                        let client = {
                            let guard = session_slot.lock().await;
                            guard.as_ref().map(|s| s.client.clone())
                        };
                        if let Some(client) = client {
                            let snap = store.load();
                            let fp = snap
                                .match_fingerprint
                                .as_deref()
                                .filter(|f| !f.is_empty() && *f != "primary")
                                .map(str::to_owned);
                            let decision_id = matches!(
                                action,
                                overlay_core::protocol::CommanderActionKind::AcceptPlan
                                    | overlay_core::protocol::CommanderActionKind::OwnPlan
                            )
                            .then(|| {
                                snap.setup_hints
                                    .as_ref()
                                    .and_then(|h| h.decision_id.clone())
                            })
                            .flatten();
                            let task_store = store.clone();
                            let task_repaint = on_repaint.clone();
                            tokio::spawn(async move {
                                let req = CommanderActionRequest {
                                    action,
                                    match_fingerprint: fp,
                                    decision_id,
                                    sector,
                                    note,
                                    map_pos,
                                };
                                match client.send_commander_action(&req).await {
                                    Ok(resp) => {
                                        task_store.update(|s| {
                                            s.last_commander_ping = Some(resp.ping);
                                            s.status_banner = Some(StatusBanner::CommanderActionSent);
                                        });
                                    }
                                    Err(err) => {
                                        task_store.update(|s| {
                                            s.status_banner =
                                                Some(StatusBanner::CommanderActionFailed(err));
                                        });
                                    }
                                }
                                task_repaint();
                            });
                        } else {
                            store.update(|s| {
                                s.status_banner = Some(StatusBanner::NotConnectedYet);
                            });
                            on_repaint();
                        }
                    }
                    UiAction::SquadSync { action, code } => {
                        let client = {
                            let guard = session_slot.lock().await;
                            guard.as_ref().map(|s| s.client.clone())
                        };
                        if let Some(client) = client {
                            let task_store = store.clone();
                            let task_repaint = on_repaint.clone();
                            tokio::spawn(async move {
                                let req = SquadSyncRequest { action, code };
                                match client.send_squad_sync(&req).await {
                                    Ok(resp) => {
                                        task_store.update(|s| {
                                            s.active_squad_code = resp.code;
                                            s.recompute_resolved_mode();
                                        });
                                    }
                                    Err(err) => {
                                        task_store.update(|s| {
                                            s.status_banner = Some(StatusBanner::CustomError(err));
                                        });
                                    }
                                }
                                task_repaint();
                            });
                        } else {
                            store.update(|s| {
                                s.status_banner = Some(StatusBanner::NotConnectedYet);
                            });
                            on_repaint();
                        }
                    }
                    UiAction::JumpReplay { session_id, timestamp_sec } => {
                        let api_url = config_store.load().war_thunder.local_api_url.clone();
                        let wt_uid = store.load().active_game_wt_user_id().map(str::to_owned);
                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            match trigger_local_replay_jump(
                                &api_url,
                                &session_id,
                                wt_uid.as_deref(),
                                timestamp_sec,
                            )
                            .await
                            {
                                Ok(()) => {
                                    task_store.update(|s| {
                                        s.status_banner =
                                            Some(StatusBanner::ReplayOpened(session_id));
                                    });
                                }
                                Err(err) => {
                                    task_store.update(|s| {
                                        s.status_banner = Some(StatusBanner::ReplayJumpFailed(err));
                                    });
                                }
                            }
                            task_repaint();
                        });
                    }
                    UiAction::QueryLocalLoc { key, fmt_js } => {
                        let api_url = config_store.load().war_thunder.local_api_url.clone();
                        let active_url = store.load().wt_active_url.clone();
                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            let res = fetch_local_loc_key_with_fmt(
                                &api_url,
                                active_url.as_deref(),
                                &key,
                                fmt_js,
                            )
                            .await;
                            task_store.update(|s| {
                                if res.value.is_some() {
                                    s.local_api_health.loc_ok = true;
                                }
                                s.last_loc_lookup = Some(res);
                            });
                            task_repaint();
                        });
                    }
                    UiAction::RefreshLocalReplayStatus => {
                        let api_url = config_store.load().war_thunder.local_api_url.clone();
                        let active_url = store.load().wt_active_url.clone();
                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            if let Ok(rs) =
                                fetch_local_replay_status_once(&api_url, active_url.as_deref())
                                    .await
                            {
                                task_store.update(|s| {
                                    s.local_api_health.replay_status_ok = true;
                                    s.replay_status = Some(rs);
                                });
                                task_repaint();
                            }
                        });
                    }
                    UiAction::RefreshLocalDmLog => {
                        let api_url = config_store.load().war_thunder.local_api_url.clone();
                        let active_url = store.load().wt_active_url.clone();
                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            if let Ok((enabled, entries)) =
                                fetch_local_dm_log_once(&api_url, active_url.as_deref()).await
                            {
                                task_store.update(|s| {
                                    s.dm_log.enabled = enabled;
                                    s.dm_log.total_seen = entries.len() as u64;
                                    s.dm_log.entries = entries;
                                    s.dm_log.last_polled_ms = now_unix_ms();
                                    s.local_api_health.dm_log_enabled = enabled;
                                });
                                task_repaint();
                            }
                        });
                    }
                    UiAction::ClearLocalDmLog => {
                        let api_url = config_store.load().war_thunder.local_api_url.clone();
                        let active_url = store.load().wt_active_url.clone();
                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            let _ = clear_local_dm_log(&api_url, active_url.as_deref()).await;
                            task_store.update(|s| {
                                s.dm_log.entries.clear();
                                s.dm_log.total_seen = 0;
                            });
                            task_repaint();
                        });
                    }
                    UiAction::RefreshLocalWebLog => {
                        let api_url = config_store.load().war_thunder.local_api_url.clone();
                        let active_url = store.load().wt_active_url.clone();
                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            if let Ok(entries) =
                                fetch_local_weblog_once(&api_url, active_url.as_deref()).await
                            {
                                task_store.update(|s| {
                                    s.weblog.total_seen = entries.len() as u64;
                                    s.weblog.entries = entries;
                                    s.weblog.last_polled_ms = now_unix_ms();
                                    s.local_api_health.weblog_ok = true;
                                });
                                task_repaint();
                            }
                        });
                    }
                    UiAction::ClearLocalWebLog => {
                        let api_url = config_store.load().war_thunder.local_api_url.clone();
                        let active_url = store.load().wt_active_url.clone();
                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            let _ = clear_local_weblog(&api_url, active_url.as_deref()).await;
                            task_store.update(|s| {
                                s.weblog.entries.clear();
                                s.weblog.total_seen = 0;
                            });
                            task_repaint();
                        });
                    }
                    UiAction::RefreshLocalFmProperties => {
                        let api_url = config_store.load().war_thunder.local_api_url.clone();
                        let active_url = store.load().wt_active_url.clone();
                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            if let Ok(props) =
                                fetch_local_fm_properties_once(&api_url, active_url.as_deref())
                                    .await
                            {
                                task_store.update(|s| {
                                    s.local_api_health.fm_commands_ok = props.available;
                                    s.fm_properties = Some(props);
                                });
                                task_repaint();
                            }
                        });
                    }
                    UiAction::RefreshLocalFmLog => {
                        let api_url = config_store.load().war_thunder.local_api_url.clone();
                        let active_url = store.load().wt_active_url.clone();
                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            if let Ok(log_state) =
                                fetch_local_fm_log_once(&api_url, active_url.as_deref()).await
                            {
                                task_store.update(|s| {
                                    s.local_api_health.fm_log_ok = log_state.available;
                                    s.fm_log = log_state;
                                });
                                task_repaint();
                            }
                        });
                    }
                    UiAction::InvokeLocalRpc { func, params_json } => {
                        let api_url = config_store.load().war_thunder.local_api_url.clone();
                        let active_url = store.load().wt_active_url.clone();
                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            let params: serde_json::Value = serde_json::from_str(&params_json)
                                .unwrap_or_else(|_| serde_json::json!({}));
                            let res =
                                call_local_web_rpc(&api_url, active_url.as_deref(), &func, params)
                                    .await;
                            task_store.update(|s| {
                                if res.ok {
                                    s.local_api_health.rpc_ok = true;
                                }
                                s.last_rpc_result = Some(res);
                            });
                            task_repaint();
                        });
                    }
                    UiAction::ConfirmOwnLoadout {
                        decision_id,
                        vehicle_id,
                        ground_rb_br,
                    } => {
                        let client = {
                            let guard = session_slot.lock().await;
                            guard.as_ref().map(|s| s.client.clone())
                        };
                        if let Some(client) = client {
                            let task_store = store.clone();
                            let task_repaint = on_repaint.clone();
                            tokio::spawn(async move {
                                let req = ConfirmSetupLoadoutsRequest {
                                    decision_id,
                                    loadouts: vec![ConfirmLoadoutEntry {
                                        wt_user_id: None,
                                        source: Some("overlay".to_owned()),
                                        vehicles: vec![ConfirmLoadoutVehicle {
                                            id: vehicle_id.clone(),
                                            ground_rb_br,
                                            scout_uav: None,
                                        }],
                                    }],
                                };
                                match client.confirm_setup_loadouts(&req).await {
                                    Ok(()) => {
                                        task_store.update(|s| {
                                            s.status_banner =
                                                Some(StatusBanner::LoadoutConfirmed(vehicle_id));
                                        });
                                    }
                                    Err(err) => {
                                        task_store.update(|s| {
                                            s.status_banner =
                                                Some(StatusBanner::ConfirmLoadoutFailed(err));
                                        });
                                    }
                                }
                                task_repaint();
                            });
                        }
                    }
                    UiAction::LogOwnReserveHold {
                        decision_id,
                        subrole,
                        reason,
                    } => {
                        let client = {
                            let guard = session_slot.lock().await;
                            guard.as_ref().map(|s| s.client.clone())
                        };
                        if let Some(client) = client {
                            let task_store = store.clone();
                            let task_repaint = on_repaint.clone();
                            let now_sec = (now_unix_ms() / 1_000).max(1);
                            tokio::spawn(async move {
                                let req = RecordSetupHoldRequest {
                                    decision_id,
                                    wt_user_id: None,
                                    subrole,
                                    hold_started_at: now_sec,
                                    observed_at: Some(now_sec),
                                    released_at: None,
                                    reason,
                                    propensity: None,
                                    spawned_vehicle_id: None,
                                };
                                match client.record_setup_hold(&req).await {
                                    Ok(()) => {
                                        task_store.update(|s| {
                                            s.status_banner =
                                                Some(StatusBanner::ReserveHoldLogged);
                                        });
                                    }
                                    Err(err) => {
                                        task_store.update(|s| {
                                            s.status_banner =
                                                Some(StatusBanner::ReserveHoldFailed(err));
                                        });
                                    }
                                }
                                task_repaint();
                            });
                        }
                    }
                    UiAction::SelectEditLayoutPreset(preset) => {
                        store.update(|s| s.edit_layout_preset = preset);
                        on_repaint();
                    }
                    UiAction::ToggleAudioMute => {
                        store.update(|s| s.audio_muted = !s.audio_muted);
                        on_repaint();
                    }
                    UiAction::ToggleOverlayVisibility => {
                        store.update(|s| {
                            s.overlay_visible = !s.overlay_visible;
                            if !s.overlay_visible {
                                s.hotkey_recording = false;
                                s.recording_hotkey_preview = None;
                                s.recorded_hotkey_chord = None;
                                s.recorded_hotkey_cancelled = false;
                            }
                        });
                        on_repaint();
                    }
                    UiAction::ToggleEditMode => {
                        let closing = store.load().edit_mode;
                        store.update(|s| {
                            s.edit_mode = !closing;
                            if closing {
                                s.hotkey_recording = false;
                                s.recording_hotkey_preview = None;
                                s.recorded_hotkey_chord = None;
                                s.recorded_hotkey_cancelled = false;
                            } else {
                                s.overlay_visible = true;
                            }
                        });
                        if closing {
                            save_local_flag.store(true, Ordering::Release);
                            hud_save_notify.notify_one();
                            if pending_idle_close.swap(false, Ordering::AcqRel) {
                                let snap_now = store.load();
                                let local_url = config_store.load().war_thunder.local_api_url.clone();
                                if !snap_now.wt_connected && !snap_now.in_battle {
                                    let wt = platform::wt_detect::detect_war_thunder_running(&local_url).await;
                                    if !wt.running {
                                        exit_flag.store(true, Ordering::Release);
                                    }
                                }
                            }
                        }
                        on_repaint();
                    }
                    UiAction::SetAutoLaunchWithGame(enable) => {
                        let cfg_path_clone = config_path.clone();
                        let save_path = config_path.clone();
                        let custom_cfg_clone = custom_config_path.clone();
                        let cfg_store_clone = config_store.clone();
                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            let res = tokio::task::spawn_blocking(move || {
                                let exe = resolve_replaceable_binary_path()
                                    .map_err(|e| format!("failed to resolve binary path: {e}"))?;
                                let status = autostart::sync_autostart(
                                    enable,
                                    &exe,
                                    custom_cfg_clone.as_deref(),
                                )?;
                                let watcher_active = if enable {
                                    autostart::ensure_background_watcher_running(
                                        &exe,
                                        &cfg_path_clone,
                                        custom_cfg_clone.as_deref(),
                                    )?
                                } else {
                                    let _ = instance::request_stop_instance(
                                        &cfg_path_clone,
                                        InstanceKind::Watcher,
                                    );
                                    false
                                };
                                Ok::<_, String>((status, watcher_active))
                            })
                            .await;

                            match res {
                                Ok(Ok((status, watcher_active))) => {
                                    let _ = cfg_store_clone.update(|c| {
                                        c.startup.auto_launch_with_game = enable;
                                    });
                                    let codec = platform::secrets::platform_secret_codec();
                                    let _ = persist_v2_storage(
                                        &save_path,
                                        &cfg_store_clone,
                                        codec.as_ref(),
                                        false,
                                        PersistScope::LOCAL_ONLY,
                                    );
                                    task_store.update(|s| {
                                        s.autostart_registered = status.enabled;
                                        s.autostart_status = status.detail;
                                        s.watcher_active = watcher_active;
                                        s.status_banner = Some(if enable {
                                            StatusBanner::AutoLaunchEnabled(status.detail)
                                        } else {
                                            StatusBanner::AutoLaunchDisabled
                                        });
                                    });
                                }
                                Ok(Err(err)) => {
                                    task_store.update(|s| {
                                        s.status_banner = Some(StatusBanner::AutoLaunchError(err));
                                    });
                                }
                                Err(err) => {
                                    task_store.update(|s| {
                                        s.status_banner =
                                            Some(StatusBanner::AutoLaunchError(err.to_string()));
                                    });
                                }
                            }
                            task_repaint();
                        });
                    }
                    UiAction::StopBackgroundWatcher => {
                        let cfg_path_clone = config_path.clone();
                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            let stopped = tokio::task::spawn_blocking(move || {
                                instance::request_stop_instance(
                                    &cfg_path_clone,
                                    InstanceKind::Watcher,
                                )
                            })
                            .await
                            .unwrap_or(false);
                            task_store.update(|s| {
                                s.watcher_active = false;
                                s.status_banner = Some(if stopped {
                                    StatusBanner::WatcherStopped
                                } else {
                                    StatusBanner::WatcherNotRunning
                                });
                            });
                            task_repaint();
                        });
                    }
                    UiAction::ResetRoom => {
                        let client = {
                            let guard = session_slot.lock().await;
                            guard.as_ref().map(|s| s.client.clone())
                        };
                        if let Some(client) = client {
                            let fp = store
                                .load()
                                .match_fingerprint
                                .as_deref()
                                .filter(|f| !f.is_empty() && *f != "primary")
                                .map(str::to_owned);
                            let task_store = store.clone();
                            let task_repaint = on_repaint.clone();
                            tokio::spawn(async move {
                                match client.reset_room_for_match(fp.as_deref()).await {
                                    Ok(()) => {
                                        task_store.update(|s| {
                                            s.status_banner = Some(StatusBanner::RoomReset);
                                        });
                                    }
                                    Err(err) => {
                                        task_store.update(|s| {
                                            s.status_banner =
                                                Some(StatusBanner::RoomResetFailed(err));
                                        });
                                    }
                                }
                                task_repaint();
                            });
                        }
                    }
                    UiAction::SaveConfig => {
                        let current_cfg = config_store.load();
                        let active_lang =
                            current_cfg.effective_language(store.load().system_language);
                        let desired_url = current_cfg
                            .server_url()
                            .and_then(|u| normalize_server_url(u).ok());
                        let mut guard = session_slot.lock().await;
                        if let Some(active) = guard.as_ref() {
                            active.client.set_language(active_lang);
                        }
                        let server_url_changed = match (guard.as_ref(), desired_url.as_deref()) {
                            (Some(active), Some(url)) => active.server_url != url,
                            (Some(_), None) => true,
                            (None, Some(_) | None) => false,
                        };
                        let needs_restart = match (guard.as_ref(), desired_url.as_deref()) {
                            (Some(active), Some(url)) => active.server_url != url,
                            (None, Some(_)) | (Some(_), None) => true,
                            (None, None) => false,
                        };
                        let safe_mode_now = store.load().safe_mode;
                        let settings_display = ConfigPaths::from_config_path(&config_path)
                            .settings_json
                            .display()
                            .to_string();
                        if server_url_changed {
                            if let Some(handle) = active_auth_task.take() {
                                handle.abort();
                            }
                            let prev = guard.take();
                            drop(guard);
                            if let Some(prev) = prev {
                                prev.shutdown_and_retire(false).await;
                            }
                            // Clear stale session token BEFORE persisting so an old server's
                            // Bearer token is never written alongside or sent to a new server URL.
                            let _ = config_store.update(|c| c.server.session_token.clear());
                            store.clear_server_session_state();
                            match persist_v2_storage(
                                &config_path,
                                &config_store,
                                secret_codec.as_ref(),
                                safe_mode_now,
                                PersistScope::ALL,
                            ) {
                                Ok(read_only_hit) => {
                                    if desired_url.is_some() {
                                        reconnect_notify.notify_one();
                                    }
                                    store.update(|s| {
                                        s.auth_in_progress = false;
                                        s.settings_read_only = read_only_hit;
                                        s.status_banner =
                                            Some(StatusBanner::ConfigSaved(settings_display));
                                    });
                                }
                                Err(err) => {
                                    store.update(|s| {
                                        s.status_banner =
                                            Some(StatusBanner::ConfigSaveFailed(err));
                                    });
                                }
                            }
                        } else {
                            drop(guard);
                            match persist_v2_storage(
                                &config_path,
                                &config_store,
                                secret_codec.as_ref(),
                                safe_mode_now,
                                PersistScope {
                                    settings: true,
                                    local: true,
                                    secrets: false,
                                },
                            ) {
                                Ok(read_only_hit) => {
                                    if !safe_mode_now
                                        && config_store.load().backup.auto_backup_enabled
                                    {
                                        auto_backup_dirty.store(true, Ordering::Release);
                                        auto_backup_armed.notify_one();
                                    }
                                    if needs_restart {
                                        reconnect_notify.notify_one();
                                    }
                                    store.update(|s| {
                                        s.settings_read_only = read_only_hit;
                                        s.status_banner =
                                            Some(StatusBanner::ConfigSaved(settings_display));
                                    });
                                }
                                Err(err) => {
                                    store.update(|s| {
                                        s.status_banner =
                                            Some(StatusBanner::ConfigSaveFailed(err));
                                    });
                                }
                            }
                        }
                        on_repaint();
                    }
                    UiAction::SaveConfigQuiet => {
                        let current_cfg = config_store.load();
                        let active_lang =
                            current_cfg.effective_language(store.load().system_language);
                        if let Some(active) = session_slot.lock().await.as_ref() {
                            active.client.set_language(active_lang);
                        }
                        save_local_flag.store(true, Ordering::Release);
                        hud_save_notify.notify_one();
                    }
                    UiAction::SaveHudWorkspace => {
                        hud_save_announce.store(true, Ordering::Release);
                        hud_save_notify.notify_one();
                    }
                    UiAction::SaveHudWorkspaceQuiet => {
                        hud_save_notify.notify_one();
                    }
                    UiAction::CheckForUpdates => {
                        store.update(|s| {
                            s.status_banner = Some(StatusBanner::CheckingForUpdates);
                        });
                        on_repaint();
                        let upd_cfg = config_store.clone();
                        let upd_cfg_path = config_path.clone();
                        let upd_store = store.clone();
                        let upd_repaint = on_repaint.clone();
                        let upd_flag = update_in_flight.clone();
                        let upd_exit = exit_flag.clone();
                        let upd_relaunch = pending_relaunch.clone();
                        tokio::spawn(async move {
                            let _ = check_for_updates_once(
                                &upd_cfg,
                                &upd_cfg_path,
                                backend,
                                &upd_store,
                                &upd_repaint,
                                &upd_flag,
                                &upd_exit,
                                &upd_relaunch,
                                false,
                                true,
                            )
                            .await;
                        });
                    }
                    UiAction::ApplyUpdate { force_in_battle } => {
                        spawn_apply_verified_update(
                            &config_store,
                            config_path.clone(),
                            backend,
                            store.clone(),
                            on_repaint.clone(),
                            update_in_flight.clone(),
                            exit_flag.clone(),
                            pending_relaunch.clone(),
                            force_in_battle,
                            true,
                        );
                    }
                    UiAction::SyncUiMode {
                        hud_studio,
                        settings_tab,
                        workspace_tab,
                    } => {
                        store.update(|s| {
                            s.ui_hud_studio = hud_studio;
                            s.ui_settings_tab = settings_tab;
                            s.ui_workspace_tab = workspace_tab;
                        });
                    }
                    UiAction::OpenReleasesPage => {
                        let repo = config_store.load().updater.github_repo.clone();
                        let url = github_releases_page_url(&repo);
                        let _ = open::that_detached(&url);
                    }
                    UiAction::AcceptPrivacyNotice {
                        update_policy,
                        crash_mode,
                    } => {
                        let _ = config_store.update(|c| {
                            c.privacy.notice_version = CURRENT_PRIVACY_NOTICE_VERSION;
                            c.privacy.crash_reporting = crash_mode;
                            c.set_update_policy(update_policy);
                        });
                        let safe_mode_now = store.load().safe_mode;
                        let _ = persist_v2_storage(
                            &config_path,
                            &config_store,
                            secret_codec.as_ref(),
                            safe_mode_now,
                            PersistScope {
                                settings: true,
                                local: true,
                                secrets: false,
                            },
                        );
                        if crash_mode == CrashReportMode::Off {
                            if let Some(pending) = store.load().pending_crash.clone() {
                                delete_pending_crash(&config_path, &pending.file_name);
                                store.update(|s| s.pending_crash = None);
                            }
                        } else if crash_mode == CrashReportMode::Auto
                            && !store.load().in_battle
                            && let Some(pending) = store.load().pending_crash.clone()
                            && let Some(srv) = config_store
                                .load()
                                .server_url()
                                .and_then(|u| normalize_server_url(u).ok())
                        {
                            spawn_upload_pending_crash(
                                config_path.clone(),
                                srv,
                                pending,
                                store.clone(),
                                on_repaint.clone(),
                                true,
                            );
                        }
                        on_repaint();
                    }
                    UiAction::SendPendingCrash { enable_auto } => {
                        if enable_auto {
                            let _ = config_store.update(|c| {
                                c.privacy.crash_reporting = CrashReportMode::Auto;
                                c.privacy.notice_version =
                                    c.privacy.notice_version.max(CURRENT_PRIVACY_NOTICE_VERSION);
                            });
                            let safe_mode_now = store.load().safe_mode;
                            let _ = persist_v2_storage(
                                &config_path,
                                &config_store,
                                secret_codec.as_ref(),
                                safe_mode_now,
                                PersistScope {
                                    settings: false,
                                    local: true,
                                    secrets: false,
                                },
                            );
                        }
                        let snap_now = store.load();
                        if let Some(pending) = snap_now.pending_crash.clone()
                            && let Some(srv) = config_store
                                .load()
                                .server_url()
                                .and_then(|u| normalize_server_url(u).ok())
                        {
                            spawn_upload_pending_crash(
                                config_path.clone(),
                                srv,
                                pending,
                                store.clone(),
                                on_repaint.clone(),
                                false,
                            );
                        }
                    }
                    UiAction::CopyPendingCrash => {
                        if let Some(pending) = store.load().pending_crash.as_ref() {
                            let md = format_github_issue_markdown(&pending.report);
                            platform::clipboard::write_text(md);
                            store.update(|s| {
                                s.status_banner = Some(StatusBanner::CustomInfo(
                                    "Anonymous crash report copied to clipboard".to_owned(),
                                ));
                            });
                            on_repaint();
                        }
                    }
                    UiAction::DismissPendingCrash => {
                        if let Some(pending) = store.load().pending_crash.clone() {
                            delete_pending_crash(&config_path, &pending.file_name);
                            store.update(|s| s.pending_crash = None);
                            on_repaint();
                        }
                    }
                    UiAction::ClearLocalDiagnostics => {
                        clear_local_diagnostics(&config_path);
                        store.update(|s| {
                            s.pending_crash = None;
                            s.last_sent_crash = None;
                            s.status_banner = Some(StatusBanner::CustomInfo(
                                "Local diagnostic logs & crash files cleared".to_owned(),
                            ));
                        });
                        on_repaint();
                    }
                    UiAction::DeleteServerData => {
                        if let Some(handle) = active_auth_task.take() {
                            handle.abort();
                        }
                        let api_client = {
                            let guard = session_slot.lock().await;
                            if let Some(active) = guard.as_ref() {
                                Some(active.client.clone())
                            } else {
                                let cfg_now = config_store.load();
                                cfg_now
                                    .server_url()
                                    .zip(cfg_now.session_token())
                                    .and_then(|(u, tok)| {
                                        OverlayApiClient::new(u, Some(tok.to_owned())).ok()
                                    })
                            }
                        };
                        let t_slot = session_slot.clone();
                        let t_cfg = config_store.clone();
                        let t_path = config_path.clone();
                        let t_store = store.clone();
                        let t_repaint = on_repaint.clone();
                        store.update(|s| s.auth_in_progress = true);
                        on_repaint();
                        tokio::spawn(async move {
                            let outcome = if let Some(client) = api_client {
                                client.delete_my_server_data().await
                            } else {
                                Err("not connected to a companion server".to_owned())
                            };
                            match outcome {
                                Ok(_) => {
                                    if let Some(active) = t_slot.lock().await.take() {
                                        active.shutdown_and_retire(false).await;
                                    }
                                    let _ = t_cfg.update(|c| c.server.session_token.clear());
                                    let codec = platform::secrets::platform_secret_codec();
                                    let _ = persist_v2_storage(
                                        &t_path,
                                        &t_cfg,
                                        codec.as_ref(),
                                        false,
                                        PersistScope::LOCAL_AND_SECRETS,
                                    );
                                    t_store.clear_server_session_state();
                                    t_store.update(|s| {
                                        s.connection = ConnectionState::Revoked {
                                            reason: "logout".to_owned(),
                                        };
                                        s.auth_in_progress = false;
                                        s.status_banner = Some(StatusBanner::CustomInfo(
                                            "Server overlay data erased & signed out".to_owned(),
                                        ));
                                    });
                                }
                                Err(err) => {
                                    t_store.update(|s| {
                                        s.auth_in_progress = false;
                                        s.status_banner = Some(StatusBanner::CustomError(err));
                                    });
                                }
                            }
                            t_repaint();
                        });
                    }
                    UiAction::ResetLayout => {
                        let pre_cfg = config_store.load();
                        let pre_ws = config_store.hud_workspace().load();
                        if !store.load().safe_mode && pre_cfg.backup.auto_backup_enabled {
                            let pre_portable = PortableSettings::from_runtime(&pre_cfg, &pre_ws);
                            let max_bytes = pre_cfg.backup.auto_backup_max_bytes();
                            let paths = ConfigPaths::from_config_path(&config_path);
                            let t_store = store.clone();
                            let t_repaint = on_repaint.clone();
                            tokio::spawn(async move {
                                let res = tokio::task::spawn_blocking(move || {
                                    let _ = create_auto_backup(
                                        &paths,
                                        &pre_portable,
                                        BackupReason::PreReset,
                                        max_bytes,
                                    );
                                    list_settings_backups(&paths)
                                })
                                .await;
                                if let Ok(list) = res {
                                    t_store.update(|s| s.available_backups = list);
                                    t_repaint();
                                }
                            });
                        }
                        let hud_ws = config_store.hud_workspace();
                        hud_ws.update(|ws| {
                            let active = ws.active_profile().clone();
                            let origin_id = active
                                .source_template_id
                                .clone()
                                .unwrap_or_else(|| active.id.clone());
                            let mut replacement = builtin_templates()
                                .into_iter()
                                .find(|p| p.id == origin_id || p.id == active.id)
                                .unwrap_or_else(preset_default_tactical);
                            let matched_tpl_id = replacement.id.clone();
                            replacement.id = active.id;
                            replacement.name = active.name;
                            replacement.source_template_id = Some(matched_tpl_id);
                            *ws.active_profile_mut() = replacement;
                            ws.sanitize();
                        });
                        hud_save_announce.store(true, Ordering::Release);
                        hud_save_notify.notify_one();
                        on_repaint();
                    }
                    UiAction::ClearVehicleLayoutPreset(preset) => {
                        let hud_ws = config_store.hud_workspace();
                        hud_ws.update(|ws| {
                            match preset {
                                overlay_core::wt8111::HudVehiclePreset::Air => {
                                    ws.bindings.air_profile_id = None;
                                }
                                overlay_core::wt8111::HudVehiclePreset::Heli => {
                                    ws.bindings.heli_profile_id = None;
                                }
                                overlay_core::wt8111::HudVehiclePreset::Ground => {
                                    ws.bindings.ground_profile_id = None;
                                }
                                overlay_core::wt8111::HudVehiclePreset::Naval => {
                                    ws.bindings.naval_profile_id = None;
                                }
                            }
                            ws.sanitize();
                        });
                        hud_save_notify.notify_one();
                        on_repaint();
                    }
                    UiAction::SetManualGameMode(mode) => {
                        store.update(|s| {
                            s.manual_mode_override = mode;
                            s.recompute_resolved_mode();
                        });
                        sync_wakeup.notify_one();
                        on_repaint();
                    }
                    UiAction::CloseEditMode => {
                        store.update(|s| {
                            s.edit_mode = false;
                            s.hotkey_recording = false;
                            s.recording_hotkey_preview = None;
                            s.recorded_hotkey_chord = None;
                            s.recorded_hotkey_cancelled = false;
                        });
                        save_local_flag.store(true, Ordering::Release);
                        hud_save_notify.notify_one();
                        if auto_backup_dirty.swap(false, Ordering::AcqRel)
                            && !store.load().safe_mode
                        {
                            let cfg_now = config_store.load();
                            if cfg_now.backup.auto_backup_enabled {
                                let ws_now = config_store.hud_workspace().load();
                                let portable = PortableSettings::from_runtime(&cfg_now, &ws_now);
                                let max_bytes = cfg_now.backup.auto_backup_max_bytes();
                                let paths = ConfigPaths::from_config_path(&config_path);
                                let t_store = store.clone();
                                let t_repaint = on_repaint.clone();
                                tokio::spawn(async move {
                                    let res = tokio::task::spawn_blocking(move || {
                                        let _ = create_auto_backup(
                                            &paths,
                                            &portable,
                                            BackupReason::AutoEdit,
                                            max_bytes,
                                        );
                                        list_settings_backups(&paths)
                                    })
                                    .await;
                                    if let Ok(list) = res {
                                        t_store.update(|s| s.available_backups = list);
                                        t_repaint();
                                    }
                                });
                            }
                        }
                        if pending_idle_close.swap(false, Ordering::AcqRel) {
                            let snap_now = store.load();
                            let local_url = config_store.load().war_thunder.local_api_url.clone();
                            if !snap_now.wt_connected && !snap_now.in_battle {
                                let wt = platform::wt_detect::detect_war_thunder_running(&local_url)
                                    .await;
                                if !wt.running {
                                    exit_flag.store(true, Ordering::Release);
                                }
                            }
                        }
                        on_repaint();
                    }
                    UiAction::SetHotkeyRecording(active) => {
                        store.update(|s| {
                            s.hotkey_recording = active;
                            if !active {
                                s.recording_hotkey_preview = None;
                                s.recorded_hotkey_chord = None;
                                s.recorded_hotkey_cancelled = false;
                            }
                        });
                        on_repaint();
                    }
                    UiAction::ClearRecordedHotkey => {
                        store.update(|s| {
                            s.recording_hotkey_preview = None;
                            s.recorded_hotkey_chord = None;
                            s.recorded_hotkey_cancelled = false;
                        });
                    }
                    UiAction::OpenExportFileDialog {
                        suggested_name,
                        content,
                    } => {
                        let fallback_dir = ConfigPaths::from_config_path(&config_path)
                            .dir
                            .join("exports");
                        let t_store = store.clone();
                        let t_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            let target_path = match platform::file_dialog::pick_export_file(
                                suggested_name.clone(),
                            )
                            .await
                            {
                                Ok(Some(chosen)) => Some(chosen),
                                Ok(None) => None,
                                Err(_) => {
                                    // Graceful headless/minimal-WM fallback: save inside `<config_dir>/exports/`.
                                    let safe_name = overlay_core::storage::sanitize_single_line(
                                        &suggested_name,
                                        64,
                                    )
                                    .replace(['/', '\\'], "_");
                                    let fname = if safe_name.is_empty() {
                                        "wtbot-overlay-export.wtov.json".to_owned()
                                    } else {
                                        safe_name
                                    };
                                    Some(fallback_dir.join(fname))
                                }
                            };
                            if let Some(target_path) = target_path {
                                let write_path = target_path.clone();
                                let bytes = format!("{content}\n").into_bytes();
                                let res = tokio::task::spawn_blocking(move || {
                                    atomic_write_private(&write_path, &bytes)
                                        .map_err(|err| err.to_string())
                                })
                                .await;
                                match res {
                                    Ok(Ok(())) => {
                                        t_store.update(|s| {
                                            s.status_banner = Some(StatusBanner::ConfigSaved(
                                                target_path.display().to_string(),
                                            ));
                                        });
                                    }
                                    Ok(Err(err)) => {
                                        t_store.update(|s| {
                                            s.status_banner =
                                                Some(StatusBanner::ConfigSaveFailed(err));
                                        });
                                    }
                                    Err(err) => {
                                        t_store.update(|s| {
                                            s.status_banner = Some(StatusBanner::ConfigSaveFailed(
                                                err.to_string(),
                                            ));
                                        });
                                    }
                                }
                                t_repaint();
                            }
                        });
                    }
                    UiAction::OpenImportFileDialog => {
                        let t_store = store.clone();
                        let t_repaint = on_repaint.clone();
                        let t_seq = import_payload_seq.clone();
                        tokio::spawn(async move {
                            match platform::file_dialog::pick_import_file().await {
                                Ok(Some(path)) => {
                                    let label = path.file_name().map_or_else(
                                        || path.display().to_string(),
                                        |n| n.to_string_lossy().into_owned(),
                                    );
                                    let read_res = tokio::task::spawn_blocking(move || {
                                        let bytes =
                                            read_bounded_file(&path, MAX_CONFIG_FILE_BYTES)?;
                                        String::from_utf8(bytes)
                                            .map_err(|err| format!("invalid UTF-8: {err}"))
                                    })
                                    .await;
                                    match read_res {
                                        Ok(Ok(text)) => {
                                            let seq = t_seq.fetch_add(1, Ordering::AcqRel) + 1;
                                            t_store.update(|s| {
                                                s.pending_import_payload = Some((seq, label, text));
                                            });
                                        }
                                        Ok(Err(err)) => {
                                            t_store.update(|s| {
                                                s.status_banner =
                                                    Some(StatusBanner::ConfigSaveFailed(err));
                                            });
                                        }
                                        Err(err) => {
                                            t_store.update(|s| {
                                                s.status_banner =
                                                    Some(StatusBanner::ConfigSaveFailed(
                                                        err.to_string(),
                                                    ));
                                            });
                                        }
                                    }
                                    t_repaint();
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    t_store.update(|s| {
                                        s.status_banner =
                                            Some(StatusBanner::CustomInfo(err));
                                    });
                                    t_repaint();
                                }
                            }
                        });
                    }
                    UiAction::LoadImportFilePath { path } => {
                        let t_store = store.clone();
                        let t_repaint = on_repaint.clone();
                        let t_seq = import_payload_seq.clone();
                        tokio::spawn(async move {
                            let label = path.file_name().map_or_else(
                                || path.display().to_string(),
                                |n| n.to_string_lossy().into_owned(),
                            );
                            let read_res = tokio::task::spawn_blocking(move || {
                                let bytes = read_bounded_file(&path, MAX_CONFIG_FILE_BYTES)?;
                                String::from_utf8(bytes)
                                    .map_err(|err| format!("invalid UTF-8: {err}"))
                            })
                            .await;
                            match read_res {
                                Ok(Ok(text)) => {
                                    let seq = t_seq.fetch_add(1, Ordering::AcqRel) + 1;
                                    t_store.update(|s| {
                                        s.pending_import_payload = Some((seq, label, text));
                                    });
                                }
                                Ok(Err(err)) => {
                                    t_store.update(|s| {
                                        s.status_banner =
                                            Some(StatusBanner::ConfigSaveFailed(err));
                                    });
                                }
                                Err(err) => {
                                    t_store.update(|s| {
                                        s.status_banner = Some(StatusBanner::ConfigSaveFailed(
                                            err.to_string(),
                                        ));
                                    });
                                }
                            }
                            t_repaint();
                        });
                    }
                    UiAction::SavePreImportBackup(portable) => {
                        let paths = ConfigPaths::from_config_path(&config_path);
                        let max_bytes = config_store.load().backup.auto_backup_max_bytes();
                        let t_store = store.clone();
                        let t_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            let res = tokio::task::spawn_blocking(move || {
                                let _ = create_auto_backup(
                                    &paths,
                                    &portable,
                                    BackupReason::PreImport,
                                    max_bytes,
                                );
                                list_settings_backups(&paths)
                            })
                            .await;
                            if let Ok(list) = res {
                                t_store.update(|s| s.available_backups = list);
                                t_repaint();
                            }
                        });
                    }
                    UiAction::CreateManualBackup { label } => {
                        let paths = ConfigPaths::from_config_path(&config_path);
                        let cfg_now = config_store.load();
                        let ws_now = config_store.hud_workspace().load();
                        let portable = PortableSettings::from_runtime(&cfg_now, &ws_now);
                        let t_store = store.clone();
                        let t_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            let res = tokio::task::spawn_blocking(move || {
                                let lbl_opt = (!label.trim().is_empty()).then_some(label.as_str());
                                let entry = create_manual_backup(&paths, &portable, lbl_opt)?;
                                let list = list_settings_backups(&paths);
                                Ok::<_, String>((entry, list))
                            })
                            .await;
                            match res {
                                Ok(Ok((entry, list))) => {
                                    t_store.update(|s| {
                                        s.available_backups = list;
                                        s.status_banner =
                                            Some(StatusBanner::ConfigSaved(entry.file_name));
                                    });
                                }
                                Ok(Err(err)) => {
                                    t_store.update(|s| {
                                        s.status_banner =
                                            Some(StatusBanner::ConfigSaveFailed(err));
                                    });
                                }
                                Err(err) => {
                                    t_store.update(|s| {
                                        s.status_banner = Some(StatusBanner::ConfigSaveFailed(
                                            err.to_string(),
                                        ));
                                    });
                                }
                            }
                            t_repaint();
                        });
                    }
                    UiAction::RestoreSettingsBackup { kind, file_name } => {
                        let paths = ConfigPaths::from_config_path(&config_path);
                        let cfg_store_bg = config_store.clone();
                        let codec_bg = secret_codec.clone();
                        let t_store = store.clone();
                        let t_repaint = on_repaint.clone();
                        let cfg_path_bg = config_path.clone();
                        tokio::spawn(async move {
                            let safe_mode_now = t_store.load().safe_mode;
                            let res = tokio::task::spawn_blocking(move || {
                                let restored =
                                    load_settings_backup_by_kind(&paths, kind, &file_name)?;
                                // Save safety auto-snapshot of current state before restoring.
                                let cur_cfg = cfg_store_bg.load();
                                let cur_ws = cfg_store_bg.hud_workspace().load();
                                let pre = PortableSettings::from_runtime(&cur_cfg, &cur_ws);
                                let _ = create_auto_backup(
                                    &paths,
                                    &pre,
                                    BackupReason::PreRestore,
                                    cur_cfg.backup.auto_backup_max_bytes(),
                                );

                                let mut next_ws = HudWorkspace::default();
                                cfg_store_bg.update(|c| {
                                    restored.apply_to_runtime(c, &mut next_ws);
                                });
                                cfg_store_bg.hud_workspace().replace(next_ws);
                                let read_only_hit = persist_v2_storage(
                                    &cfg_path_bg,
                                    &cfg_store_bg,
                                    codec_bg.as_ref(),
                                    safe_mode_now,
                                    PersistScope::SETTINGS_ONLY,
                                )?;
                                let list = list_settings_backups(&paths);
                                Ok::<_, String>((file_name, read_only_hit, list))
                            })
                            .await;
                            match res {
                                Ok(Ok((name, read_only_hit, list))) => {
                                    t_store.update(|s| {
                                        s.settings_read_only = read_only_hit;
                                        s.available_backups = list;
                                        s.status_banner = Some(StatusBanner::ConfigSaved(name));
                                    });
                                }
                                Ok(Err(err)) => {
                                    t_store.update(|s| {
                                        s.status_banner =
                                            Some(StatusBanner::ConfigSaveFailed(err));
                                    });
                                }
                                Err(err) => {
                                    t_store.update(|s| {
                                        s.status_banner = Some(StatusBanner::ConfigSaveFailed(
                                            err.to_string(),
                                        ));
                                    });
                                }
                            }
                            t_repaint();
                        });
                    }
                    UiAction::DeleteSettingsBackup { kind, file_name } => {
                        let paths = ConfigPaths::from_config_path(&config_path);
                        let t_store = store.clone();
                        let t_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            let res = tokio::task::spawn_blocking(move || {
                                delete_settings_backup(&paths, kind, &file_name)?;
                                Ok::<_, String>(list_settings_backups(&paths))
                            })
                            .await;
                            match res {
                                Ok(Ok(list)) => {
                                    t_store.update(|s| {
                                        s.available_backups = list;
                                    });
                                }
                                Ok(Err(err)) => {
                                    t_store.update(|s| {
                                        s.status_banner =
                                            Some(StatusBanner::ConfigSaveFailed(err));
                                    });
                                }
                                Err(err) => {
                                    t_store.update(|s| {
                                        s.status_banner = Some(StatusBanner::ConfigSaveFailed(
                                            err.to_string(),
                                        ));
                                    });
                                }
                            }
                            t_repaint();
                        });
                    }
                    UiAction::ClearAutoBackups => {
                        let paths = ConfigPaths::from_config_path(&config_path);
                        let t_store = store.clone();
                        let t_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            let res = tokio::task::spawn_blocking(move || {
                                let _ = clear_auto_backups(&paths)?;
                                Ok::<_, String>(list_settings_backups(&paths))
                            })
                            .await;
                            match res {
                                Ok(Ok(list)) => {
                                    t_store.update(|s| {
                                        s.available_backups = list;
                                    });
                                }
                                Ok(Err(err)) => {
                                    t_store.update(|s| {
                                        s.status_banner =
                                            Some(StatusBanner::ConfigSaveFailed(err));
                                    });
                                }
                                Err(err) => {
                                    t_store.update(|s| {
                                        s.status_banner = Some(StatusBanner::ConfigSaveFailed(
                                            err.to_string(),
                                        ));
                                    });
                                }
                            }
                            t_repaint();
                        });
                    }
                    UiAction::PruneAutoBackups => {
                        let paths = ConfigPaths::from_config_path(&config_path);
                        let max_bytes = config_store.load().backup.auto_backup_max_bytes();
                        let t_store = store.clone();
                        let t_repaint = on_repaint.clone();
                        tokio::spawn(async move {
                            let res = tokio::task::spawn_blocking(move || {
                                let _ = prune_auto_backups(&paths, max_bytes, false);
                                list_settings_backups(&paths)
                            })
                            .await;
                            if let Ok(list) = res {
                                t_store.update(|s| s.available_backups = list);
                                t_repaint();
                            }
                        });
                    }
                    UiAction::ClearPendingImportPayload => {
                        store.update(|s| s.pending_import_payload = None);
                    }
                    UiAction::ExitOverlay => {
                        let safe_mode_now = store.load().safe_mode;
                        let _ = persist_v2_storage(
                            &config_path,
                            &config_store,
                            secret_codec.as_ref(),
                            safe_mode_now,
                            PersistScope::ALL,
                        );
                        if auto_backup_dirty.swap(false, Ordering::AcqRel) && !safe_mode_now {
                            let cfg_now = config_store.load();
                            if cfg_now.backup.auto_backup_enabled {
                                let ws_now = config_store.hud_workspace().load();
                                let portable = PortableSettings::from_runtime(&cfg_now, &ws_now);
                                let paths = ConfigPaths::from_config_path(&config_path);
                                let _ = create_auto_backup(
                                    &paths,
                                    &portable,
                                    BackupReason::AutoEdit,
                                    cfg_now.backup.auto_backup_max_bytes(),
                                );
                            }
                        }
                        exit_flag.store(true, Ordering::Release);
                        on_repaint();
                    }
                    UiAction::ExitOverlayAndWatcher => {
                        let safe_mode_now = store.load().safe_mode;
                        let _ = persist_v2_storage(
                            &config_path,
                            &config_store,
                            secret_codec.as_ref(),
                            safe_mode_now,
                            PersistScope::ALL,
                        );
                        let cfg_clone = config_path.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            instance::request_stop_instance(&cfg_clone, InstanceKind::Watcher)
                        })
                        .await;
                        exit_flag.store(true, Ordering::Release);
                        on_repaint();
                    }
                }
            }
        }
    }
}

/// Self-reliant auto-close watchdog for `--managed-by-watcher` GUI processes.
///
/// Guarantees the overlay still exits cleanly when War Thunder closes even if the parent
/// watcher reloaded (`--after-update`) or IPC delivery was missed.
async fn run_managed_auto_close_watchdog(
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    exit_flag: Arc<AtomicBool>,
    mut shutdown: watch::Receiver<bool>,
) {
    const STARTUP_GRACE: Duration = Duration::from_secs(15);
    const POLL_INTERVAL: Duration = Duration::from_secs(3);
    const ABSENT_EXIT_DEBOUNCE: Duration = Duration::from_secs(8);

    tokio::select! {
        _ = shutdown.changed() => return,
        () = tokio::time::sleep(STARTUP_GRACE) => {}
    }

    let mut absent_since: Option<Instant> = None;
    let mut tick = tokio::time::interval(POLL_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = tick.tick() => {
                let cfg = config_store.load();
                let snap = store.load();
                if !cfg.startup.auto_close_with_game || snap.edit_mode || snap.in_battle {
                    absent_since = None;
                    continue;
                }
                let wt = platform::wt_detect::detect_war_thunder_running(
                    &cfg.war_thunder.local_api_url,
                )
                .await;
                if wt.running {
                    absent_since = None;
                } else {
                    let since = *absent_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= ABSENT_EXIT_DEBOUNCE {
                        println!("[overlay] War Thunder exited — closing managed overlay");
                        exit_flag.store(true, Ordering::Release);
                        on_repaint();
                        return;
                    }
                }
            }
        }
    }
}

fn main() -> ExitCode {
    let opts = match parse_cli(std::env::args()) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("error: {err}\nRun `wtbot-overlay --help` for usage.");
            return ExitCode::FAILURE;
        }
    };

    #[cfg(target_os = "windows")]
    attach_parent_console_if_cli(&opts);

    if opts.show_help {
        print_help();
        return ExitCode::SUCCESS;
    }
    if opts.show_version {
        println!("wtbot-overlay {CURRENT_VERSION}");
        return ExitCode::SUCCESS;
    }
    if opts.cleanup_old {
        cleanup_old_binary();
    }

    let custom_config_path = opts.config_path.clone();
    let config_path = opts.config_path.unwrap_or_else(default_config_path);
    let config_paths = ConfigPaths::from_config_path(&config_path);
    let secret_codec = platform::secrets::platform_secret_codec();

    if let Some(validate_path) = opts.validate_config_path.as_deref() {
        return run_cli_validate(validate_path, &config_paths, secret_codec.as_ref());
    }
    if let Some(export_path) = opts.export_path.as_deref() {
        return run_cli_export(
            export_path,
            opts.export_parts.as_deref(),
            &config_paths,
            secret_codec.as_ref(),
        );
    }
    if let Some(import_path) = opts.import_path.as_deref() {
        return run_cli_import(
            import_path,
            opts.import_mode.unwrap_or(ImportMergeMode::Merge),
            opts.allow_quarantined_hotkeys,
            &config_paths,
            secret_codec.as_ref(),
        );
    }

    if opts.quit_all {
        let stopped_gui = instance::request_stop_instance(&config_path, InstanceKind::Gui);
        let stopped_watcher = instance::request_stop_instance(&config_path, InstanceKind::Watcher);
        match (stopped_gui, stopped_watcher) {
            (true, true) => println!("Stopped wtbot-overlay GUI and background watcher."),
            (true, false) => {
                println!("Stopped wtbot-overlay GUI (background watcher was not running).");
            }
            (false, true) => {
                println!("Stopped wtbot-overlay background watcher (GUI was not running).");
            }
            (false, false) => println!("wtbot-overlay is not running."),
        }
        return ExitCode::SUCCESS;
    }
    if opts.quit_gui {
        if instance::request_stop_instance(&config_path, InstanceKind::Gui) {
            println!("Stopped wtbot-overlay GUI.");
        } else {
            println!("wtbot-overlay GUI is not running.");
        }
        return ExitCode::SUCCESS;
    }
    if opts.toggle_visibility {
        if instance::request_toggle_visibility(&config_path) {
            println!("Toggled wtbot-overlay visibility.");
            return ExitCode::SUCCESS;
        }
        eprintln!("wtbot-overlay GUI is not running.");
        return ExitCode::FAILURE;
    }
    if opts.open_settings {
        if instance::try_activate_existing(&config_path) {
            println!("Opened wtbot-overlay Settings.");
            return ExitCode::SUCCESS;
        }
        eprintln!("wtbot-overlay GUI is not running.");
        return ExitCode::FAILURE;
    }

    let loaded_storage = match load_storage(&config_paths, secret_codec.as_ref()) {
        Ok(loaded) => loaded,
        Err(err) => {
            eprintln!("error loading config: {err}");
            #[cfg(target_os = "windows")]
            show_windows_error_dialog("wtbot-overlay", &format!("Failed to load config:\n{err}"));
            return ExitCode::FAILURE;
        }
    };
    for warn in &loaded_storage.warnings {
        eprintln!("[overlay] warning: {warn}");
    }
    if loaded_storage.migrated_from_v1 {
        println!(
            "[overlay] migrated legacy v1 config to {} + {} + {}",
            config_paths.settings_json.display(),
            config_paths.local_json.display(),
            config_paths.secrets_json.display()
        );
    }
    let config_existed = loaded_storage.existed;
    let settings_read_only = loaded_storage.read_only_settings;
    let device_id = loaded_storage.device_id;
    let mut config = loaded_storage.config;
    let hud_workspace = if opts.safe_mode {
        println!(
            "[overlay] --safe-mode active: using default HUD in memory; settings.json will not be overwritten"
        );
        HudWorkspace::default()
    } else {
        loaded_storage.workspace
    };
    if let Some(lang) = opts.language_override {
        config.overlay.language = lang;
    }
    if let Some(mode) = opts.display_mode_override {
        config.overlay.display_mode = mode;
        if opts.backend_override.is_none() {
            match mode {
                DisplayMode::Windowed => config.overlay.backend = OverlayBackend::Windowed,
                DisplayMode::Overlay => {
                    if matches!(config.overlay.backend, OverlayBackend::Windowed) {
                        config.overlay.backend = OverlayBackend::Auto;
                    }
                }
            }
        }
    }
    if let Some(backend) = opts.backend_override {
        config.overlay.backend = backend;
    }
    if let Some(server) = opts.server_override {
        config.server.url = server;
    }
    if let Some(token) = opts
        .token_override
        .or_else(|| std::env::var("WTBOT_OVERLAY_TOKEN").ok())
    {
        config.server.session_token = token;
    }
    config.clamp();

    let env_caps = relaunch::EnvironmentCapabilities::detect();
    let restored_mode: Option<relaunch::ResolvedPostUpdateMode> = if opts.after_update
        && !opts.watch_game
        && !opts.probe_8111
        && !opts.test_capture
    {
        match relaunch::take_resume_state(&config_path) {
            Ok(Some(saved)) => Some(relaunch::resolve_post_update_mode(&saved, env_caps)),
            Ok(None) => None,
            Err(err) => {
                eprintln!(
                    "[overlay] warning: invalid post-update resume state ({err}); falling back to Overlay mode"
                );
                Some(relaunch::plain_overlay_fallback(env_caps))
            }
        }
    } else {
        if !opts.watch_game {
            relaunch::purge_stale_resume_state(&config_path);
        }
        None
    };

    let (resolved_backend, effective_display_mode) = if let Some(restored) = restored_mode {
        (restored.backend, restored.display_mode)
    } else {
        let mut backend =
            platform::resolve_backend(config.overlay.backend, config.overlay.display_mode);
        let mut mode = config.overlay.display_mode;
        if opts.after_update && !env_caps.is_backend_available(backend) {
            eprintln!(
                "[overlay] warning: backend {backend:?} unavailable after update; falling back to Overlay mode"
            );
            backend = env_caps.default_plain_overlay_backend();
            mode = DisplayMode::Overlay;
        }
        (backend, mode)
    };
    let _ = effective_display_mode;

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            eprintln!("failed to start async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };

    // Delayed cleanup retry so Windows `.exe.old` handles released right after parent exit are purged.
    if opts.cleanup_old {
        rt.spawn(async {
            for delay_ms in [600_u64, 2_500] {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                let _ = tokio::task::spawn_blocking(cleanup_old_binary).await;
            }
        });
    }

    if opts.watch_game {
        let max_duration = opts.duration_secs.map(Duration::from_secs);
        let watch_res = rt.block_on(watcher::run_game_watcher(
            config_path,
            custom_config_path.clone(),
            opts.after_update,
            opts.disable_updater,
            max_duration,
        ));
        rt.shutdown_timeout(Duration::from_secs(2));
        return match watch_res {
            Ok(Some(relaunch_exe)) => {
                let mut relaunch_args: Vec<String> = vec!["--watch-game".to_owned()];
                if opts.disable_updater {
                    relaunch_args.push("--disable-updater".to_owned());
                }
                if let Some(cfg) = custom_config_path {
                    relaunch_args.push("--config".to_owned());
                    relaunch_args.push(cfg.to_string_lossy().into_owned());
                }
                let arg_refs: Vec<&str> = relaunch_args.iter().map(String::as_str).collect();
                if let Err(err) = exec_or_spawn_relaunch(&relaunch_exe, &arg_refs) {
                    eprintln!("[watcher] post-update relaunch failed: {err}");
                    return ExitCode::FAILURE;
                }
                ExitCode::SUCCESS
            }
            Ok(None) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("[watcher] error: {err}");
                ExitCode::FAILURE
            }
        };
    }

    if opts.probe_8111 {
        return rt.block_on(run_probe_8111(&config.war_thunder.local_api_url));
    }
    if opts.test_capture {
        return rt.block_on(run_test_capture(resolved_backend, &config));
    }

    if opts.duration_secs.is_none() && !matches!(resolved_backend, OverlayBackend::NoOverlay) {
        if opts.after_update {
            // Never bail out as a duplicate after a self-update: wait for the old instance to
            // finish shutting down and deleting `.instance`, then take over cleanly.
            instance::wait_for_previous_instance_exit(
                &config_path,
                InstanceKind::Gui,
                Duration::from_secs(4),
            );
        } else if instance::try_activate_existing(&config_path) {
            println!(
                "wtbot-overlay is already running — opened Settings panel in the running instance."
            );
            return ExitCode::SUCCESS;
        }
    }

    // Keep OS login autostart path & background watcher in sync if user enabled auto-launch
    // (skip redundant systemd daemon-reload work when already launched by the watcher).
    if config.startup.auto_launch_with_game
        && opts.duration_secs.is_none()
        && !opts.managed_by_watcher
        && let Ok(exe) = resolve_replaceable_binary_path()
    {
        let _ = autostart::sync_autostart(true, &exe, custom_config_path.as_deref());
        let _ = autostart::ensure_background_watcher_running(
            &exe,
            &config_path,
            custom_config_path.as_deref(),
        );
    }

    let autostart_status = autostart::query_autostart_status();
    let watcher_active = opts.managed_by_watcher
        || instance::is_instance_running(&config_path, InstanceKind::Watcher);

    let available_backups = list_settings_backups(&config_paths);
    let config_store = Arc::new(ConfigStore::new_with_metadata(
        config,
        hud_workspace,
        device_id,
        settings_read_only,
    ));

    let wt_already_running = !opts.start_edit_mode
        && !opts.after_update
        && !opts.managed_by_watcher
        && opts.duration_secs.is_none()
        && !matches!(resolved_backend, OverlayBackend::NoOverlay)
        && platform::wt_detect::find_running_war_thunder_pid().is_some();
    // Open Settings automatically on first launch (no saved config yet), and on Windows when
    // manually launched while War Thunder is not running, so double-clicking the `.exe` always
    // shows immediate UI feedback instead of starting silently in the tray.
    // On post-update relaunch (`--after-update`), preserve the exact pre-update mode instead.
    let auto_open_edit = if let Some(restored) = restored_mode {
        restored.edit_mode
    } else {
        should_auto_open_edit(StartupEditContext {
            start_edit_mode: opts.start_edit_mode,
            after_update: opts.after_update,
            managed_by_watcher: opts.managed_by_watcher,
            has_duration: opts.duration_secs.is_some(),
            backend: resolved_backend,
            config_existed,
            is_windows: cfg!(target_os = "windows"),
            wt_already_running,
        })
    };
    let initial_hud_studio = restored_mode.is_some_and(|r| r.hud_studio);
    let initial_settings_tab = restored_mode
        .map_or(overlay_core::state::SettingsTab::Overview, |r| {
            r.settings_tab
        });
    let initial_workspace_tab = restored_mode
        .map_or(overlay_core::state::WorkspaceTab::Battle, |r| {
            r.workspace_tab
        });
    let initial_overlay_visible = restored_mode.is_none_or(|r| r.overlay_visible);

    let wt_fonts_loaded = if let Some(cached_fonts) = wt_fonts::load_cached_fonts(&config_path) {
        wt_fonts::publish_fonts(cached_fonts);
        true
    } else {
        false
    };
    let wt_icons_loaded = if let Some(cached_icons) = wt_icons::load_cached_icon_atlas(&config_path)
    {
        wt_icons::publish_icon_atlas(cached_icons);
        true
    } else {
        false
    };

    let system_language = platform::detect_system_language();
    let initial_ui_lang = config_store.load().effective_language(system_language);

    let initial_banner = if opts.after_update {
        if restored_mode.is_some_and(|r| r.fell_back_to_overlay) {
            Some(StatusBanner::UpdatedWithModeFallback(
                CURRENT_VERSION.to_owned(),
            ))
        } else {
            Some(StatusBanner::UpdatedToVersion(CURRENT_VERSION.to_owned()))
        }
    } else {
        None
    };

    let updater_disabled_by_env =
        opts.disable_updater || !cfg!(feature = "self-updater") || is_updater_disabled_by_env();
    let initial_crash_mode = config_store.load().privacy.crash_reporting;
    if initial_crash_mode == CrashReportMode::Off
        && let Some(stale) = load_latest_pending_crash(&config_path)
    {
        delete_pending_crash(&config_path, &stale.file_name);
    }
    let pending_crash = if initial_crash_mode == CrashReportMode::Off {
        None
    } else {
        load_latest_pending_crash(&config_path)
    };
    let last_sent_crash = load_latest_sent_crash(&config_path);

    let store = Arc::new(StateStore::new(AppSnapshot {
        edit_mode: auto_open_edit,
        ui_hud_studio: initial_hud_studio,
        ui_settings_tab: initial_settings_tab,
        ui_workspace_tab: initial_workspace_tab,
        overlay_visible: initial_overlay_visible,
        system_language,
        wt_fonts_loaded,
        wt_icons_loaded,
        autostart_registered: autostart_status.enabled,
        autostart_status: autostart_status.detail,
        watcher_active,
        settings_read_only,
        safe_mode: opts.safe_mode,
        available_backups,
        status_banner: initial_banner,
        pending_crash: pending_crash.clone(),
        last_sent_crash,
        updater_disabled_by_env,
        ..AppSnapshot::default()
    }));
    install_crash_panic_hook(config_path.clone(), config_store.clone(), resolved_backend);
    let repaint_flag = Arc::new(AtomicBool::new(true));
    let exit_flag = Arc::new(AtomicBool::new(false));
    let pending_idle_close = Arc::new(AtomicBool::new(false));
    let pending_relaunch: Arc<StdMutex<Option<PendingRelaunch>>> = Arc::new(StdMutex::new(None));
    let on_repaint: Arc<dyn Fn() + Send + Sync> = {
        let flag = repaint_flag.clone();
        Arc::new(move || flag.store(true, Ordering::Release))
    };
    if initial_crash_mode == CrashReportMode::Auto
        && config_store.load().privacy_notice_accepted()
        && let Some(pending_item) = pending_crash
        && let Some(srv) = config_store
            .load()
            .server_url()
            .and_then(|u| normalize_server_url(u).ok())
    {
        let _rt_guard = rt.enter();
        spawn_upload_pending_crash(
            config_path.clone(),
            srv,
            pending_item,
            store.clone(),
            on_repaint.clone(),
            true,
        );
    }
    let audio_player = Arc::new(AudioAlertPlayer::new(config_store.clone(), store.clone()));
    let on_audio: Arc<dyn Fn(SseAudioCue) + Send + Sync> = {
        let player = audio_player.clone();
        Arc::new(move |cue| player.play(cue))
    };

    {
        let flag = exit_flag.clone();
        rt.spawn(async move {
            #[cfg(unix)]
            {
                use tokio::signal::unix::{SignalKind, signal};
                let mut term = signal(SignalKind::terminate()).ok();
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    () = async {
                        if let Some(s) = term.as_mut() {
                            let _ = s.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {}
                }
            }
            #[cfg(not(unix))]
            {
                let _ = tokio::signal::ctrl_c().await;
            }
            flag.store(true, Ordering::Release);
        });
    }

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (wt_tx, wt_rx) = mpsc::channel(128);
    let (action_tx, action_rx) = mpsc::channel(32);
    let (tab_tx, tab_rx) = mpsc::channel(8);
    let sync_wakeup = Arc::new(Notify::new());
    let identity_wakeup = Arc::new(Notify::new());

    rt.spawn(run_wt8111_poller(
        config_store.clone(),
        store.clone(),
        wt_tx,
        on_repaint.clone(),
        shutdown_rx.clone(),
    ));

    rt.spawn(run_wt_identity_watcher_with_provider(
        store.clone(),
        config_store.load().war_thunder.local_api_url.clone(),
        Arc::new(platform::collect_local_wt_path_hints),
        on_repaint.clone(),
        Some(sync_wakeup.clone()),
        Some(identity_wakeup.clone()),
        shutdown_rx.clone(),
    ));

    let config_path_display = config_path.display().to_string();

    let instance_guard =
        if opts.duration_secs.is_none() && !matches!(resolved_backend, OverlayBackend::NoOverlay) {
            rt.block_on(instance::start_gui_instance_server(
                &config_path,
                opts.managed_by_watcher,
                store.clone(),
                on_repaint.clone(),
                exit_flag.clone(),
                pending_idle_close.clone(),
                shutdown_rx.clone(),
            ))
        } else {
            None
        };

    if opts.managed_by_watcher && opts.duration_secs.is_none() {
        rt.spawn(run_managed_auto_close_watchdog(
            config_store.clone(),
            store.clone(),
            on_repaint.clone(),
            exit_flag.clone(),
            shutdown_rx.clone(),
        ));
    }

    #[cfg(target_os = "linux")]
    if opts.duration_secs.is_none() && !matches!(resolved_backend, OverlayBackend::NoOverlay) {
        rt.spawn(tray::run_linux_tray(
            config_store.clone(),
            store.clone(),
            on_repaint.clone(),
            action_tx.clone(),
            shutdown_rx.clone(),
        ));
    }
    #[cfg(target_os = "windows")]
    if opts.duration_secs.is_none() && !matches!(resolved_backend, OverlayBackend::NoOverlay) {
        tray_win32::spawn_windows_tray(
            config_store.clone(),
            store.clone(),
            on_repaint.clone(),
            action_tx.clone(),
            exit_flag.clone(),
        );
    }

    rt.spawn(run_coordinator(
        config_store.clone(),
        config_path.clone(),
        custom_config_path,
        resolved_backend,
        store.clone(),
        on_repaint.clone(),
        on_audio,
        exit_flag.clone(),
        pending_idle_close,
        pending_relaunch.clone(),
        wt_rx,
        action_rx,
        tab_rx,
        sync_wakeup,
        identity_wakeup,
        shutdown_rx.clone(),
    ));

    #[cfg(target_os = "linux")]
    if matches!(resolved_backend, OverlayBackend::LinuxWayland) {
        rt.spawn(platform::linux_wayland::run_wayland_compositor_watcher(
            store.clone(),
            on_repaint.clone(),
            shutdown_rx.clone(),
        ));
    }

    #[cfg(target_os = "linux")]
    let evdev_active = config_store.load().capture.wayland_evdev_tab
        && !matches!(resolved_backend, OverlayBackend::LinuxX11)
        && platform::linux_evdev::has_readable_keyboard();
    #[cfg(not(target_os = "linux"))]
    let evdev_active = false;
    store.update(|s| s.evdev_active = evdev_active);

    #[cfg(target_os = "linux")]
    if matches!(resolved_backend, OverlayBackend::LinuxWayland) && !evdev_active {
        rt.spawn(platform::linux_wayland::run_xdg_global_shortcuts(
            config_store.clone(),
            store.clone(),
            on_repaint.clone(),
            action_tx.clone(),
            shutdown_rx.clone(),
        ));
    }
    let _ = initial_ui_lang;

    #[cfg(unix)]
    {
        let sig_store = store.clone();
        let sig_repaint = on_repaint.clone();
        let sig_action_tx = action_tx.clone();
        let mut sig_shutdown = shutdown_rx;
        rt.spawn(async move {
            use tokio::signal::unix::{SignalKind, signal};
            let Ok(mut usr1) = signal(SignalKind::user_defined1()) else {
                return;
            };
            let Ok(mut usr2) = signal(SignalKind::user_defined2()) else {
                return;
            };
            let Ok(mut hup) = signal(SignalKind::hangup()) else {
                return;
            };
            loop {
                tokio::select! {
                    _ = sig_shutdown.changed() => return,
                    _ = usr1.recv() => {
                        let opening = !sig_store.load().edit_mode;
                        sig_store.update(|s| {
                            s.edit_mode = opening;
                            if opening {
                                s.overlay_visible = true;
                            }
                        });
                        if !opening {
                            let _ = sig_action_tx.try_send(UiAction::CloseEditMode);
                        }
                        sig_repaint();
                    }
                    _ = usr2.recv() => {
                        let snap = sig_store.load();
                        let force = snap.scout_state != ScoutState::Needed
                            && snap.permissions().contains(Capability::ForceRescout);
                        let _ = sig_action_tx.try_send(UiAction::ManualTabCapture {
                            force_refresh: force,
                        });
                    }
                    _ = hup.recv() => {
                        sig_store.update(|s| {
                            s.overlay_visible = !s.overlay_visible;
                            if !s.overlay_visible {
                                s.hotkey_recording = false;
                                s.recording_hotkey_preview = None;
                                s.recorded_hotkey_chord = None;
                                s.recorded_hotkey_cancelled = false;
                            }
                        });
                        sig_repaint();
                    }
                }
            }
        });
    }
    #[cfg(not(unix))]
    let _ = shutdown_rx;

    #[cfg(target_os = "linux")]
    if evdev_active {
        let handle_global_hotkeys = !matches!(resolved_backend, OverlayBackend::Windowed);
        platform::linux_evdev::spawn_evdev_watcher(
            config_store.clone(),
            store.clone(),
            on_repaint.clone(),
            exit_flag.clone(),
            tab_tx.clone(),
            action_tx.clone(),
            handle_global_hotkeys,
        );
    }
    #[cfg(target_os = "windows")]
    platform::win32::spawn_win32_input_watcher(
        config_store.clone(),
        store.clone(),
        on_repaint.clone(),
        exit_flag.clone(),
        tab_tx.clone(),
        action_tx.clone(),
        !matches!(resolved_backend, OverlayBackend::Windowed),
    );

    let max_duration = opts.duration_secs.map(Duration::from_secs);
    let run_host_guarded = |host_backend: OverlayBackend| -> Result<(), String> {
        let cfg_arg = config_store.clone();
        let store_arg = store.clone();
        let repaint_arg = repaint_flag.clone();
        let exit_arg = exit_flag.clone();
        let action_arg = action_tx.clone();
        let tab_arg = tab_tx.clone();
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            platform::run_overlay_host(
                host_backend,
                cfg_arg,
                store_arg,
                repaint_arg,
                exit_arg,
                action_arg,
                tab_arg,
                evdev_active,
                max_duration,
            )
        })) {
            Ok(res) => res,
            Err(panic_payload) => {
                let msg = panic_payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_owned())
                    .or_else(|| panic_payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unexpected panic in overlay host".to_owned());
                Err(format!("overlay host panicked: {msg}"))
            }
        }
    };

    let result = if matches!(resolved_backend, OverlayBackend::NoOverlay) {
        let srv_url = config_store.load().server_url().map(str::to_owned);
        rt.block_on(web_fallback::run_no_overlay_daemon(
            srv_url.as_deref(),
            config_store.clone(),
            store.clone(),
            exit_flag.clone(),
            max_duration,
        ));
        Ok(())
    } else {
        println!(
            "wtbot-overlay {CURRENT_VERSION} starting (config={}, backend={resolved_backend:?}, capture={:?}, edit_mode={auto_open_edit}, hud_studio={initial_hud_studio})",
            config_path_display,
            capture::default_capture_backend(resolved_backend),
        );
        if !auto_open_edit
            && !matches!(resolved_backend, OverlayBackend::Windowed)
            && config_store.load().overlay.hide_when_unfocused
        {
            println!(
                "Overlay armed (auto-hides when War Thunder is not focused; press Alt+O or run with --edit to configure)"
            );
        }
        if matches!(resolved_backend, OverlayBackend::LinuxWayland) && !evdev_active {
            println!(
                "Wayland controls: System Tray, XDG GlobalShortcuts (Alt+O / F9 / Alt+H / Alt+Shift+Q), CLI (--settings / --toggle / --quit / --quit-all), or SIGUSR1/SIGUSR2/SIGHUP"
            );
        }
        #[cfg(target_os = "windows")]
        init_windows_log(
            &config_path,
            &format!(
                "wtbot-overlay {CURRENT_VERSION} starting (backend={resolved_backend:?}, edit_mode={auto_open_edit}, hud_studio={initial_hud_studio})"
            ),
        );

        let primary_res = run_host_guarded(resolved_backend);
        if let Err(primary_err) = primary_res {
            let snap_failed = store.load();
            if opts.after_update
                && let Some(fallback) = relaunch::compute_runtime_fallback(
                    resolved_backend,
                    snap_failed.edit_mode,
                    snap_failed.ui_hud_studio,
                    env_caps,
                )
            {
                eprintln!(
                    "[overlay] warning: post-update mode {resolved_backend:?} failed ({primary_err}); falling back to plain Overlay ({:?})",
                    fallback.backend
                );
                #[cfg(target_os = "windows")]
                append_windows_log(
                    &config_path,
                    &format!(
                        "post-update mode {resolved_backend:?} failed ({primary_err}); falling back to plain Overlay ({:?})",
                        fallback.backend
                    ),
                );
                exit_flag.store(false, Ordering::Release);
                repaint_flag.store(true, Ordering::Release);
                store.update(|s| {
                    s.edit_mode = false;
                    s.ui_hud_studio = false;
                    s.overlay_visible = true;
                    s.status_banner = Some(StatusBanner::UpdatedWithModeFallback(
                        CURRENT_VERSION.to_owned(),
                    ));
                });
                run_host_guarded(fallback.backend)
            } else {
                Err(primary_err)
            }
        } else {
            Ok(())
        }
    };

    // Completely release GUI host, single-instance `.instance` lock, IPC listener, and Tokio
    // runtime BEFORE executing any post-update relaunch so the new process NEVER collides with
    // the exiting instance.
    exit_flag.store(true, Ordering::Release);
    let _ = shutdown_tx.send(true);
    drop(instance_guard);
    drop(action_tx);
    drop(tab_tx);
    drop(on_repaint);
    rt.shutdown_timeout(Duration::from_secs(2));

    let scheduled_relaunch = pending_relaunch
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(mut relaunch_job) = scheduled_relaunch {
        // Only ask the background `--watch-game` supervisor to reopen the updated GUI when this
        // GUI is managed by it; manual GUIs relaunch themselves directly so both never spawn two
        // overlapping overlays after an update.
        relaunch_job.resume.force_reopen_gui = opts.managed_by_watcher;
        if let Err(err) = relaunch::write_resume_state(&config_path, &relaunch_job.resume) {
            eprintln!(
                "[overlay] warning: failed to save post-update resume state ({err}); using CLI fallback flags"
            );
            #[cfg(target_os = "windows")]
            append_windows_log(
                &config_path,
                &format!("warning: failed to save post-update resume state ({err})"),
            );
        }
        // Notify any active background watcher to reload onto the newly replaced binary,
        // even when `managed_by_watcher` (covers orphaned GUI after a prior watcher reload).
        let watcher_notified = instance::request_watcher_relaunch_updated(&config_path);
        if opts.managed_by_watcher && watcher_notified {
            // Hand off cleanly to `--watch-game` supervisor so BOTH watcher and GUI upgrade
            // and the reloaded watcher immediately reopens the GUI in its previous mode.
            return ExitCode::from(watcher::EXIT_CODE_RELAUNCH_UPDATED);
        }
        let backup_flags = relaunch_job.resume.backup_cli_flags();
        if let Err(err) = exec_or_spawn_relaunch(&relaunch_job.exe_path, &backup_flags) {
            relaunch::clear_resume_state(&config_path);
            eprintln!("post-update relaunch failed: {err}");
            #[cfg(target_os = "windows")]
            {
                append_windows_log(&config_path, &format!("post-update relaunch failed: {err}"));
                show_windows_error_dialog(
                    "wtbot-overlay — Update Relaunch Error",
                    &format!("Updated binary installed, but automatic restart failed:\n{err}"),
                );
            }
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            record_local_crash_if_enabled(
                &config_path,
                &config_store.load(),
                resolved_backend,
                CrashKind::StartupError,
                "crates/overlay-app/src/main.rs:run_overlay_host",
                &err,
                &[],
            );
            eprintln!("overlay runtime error: {err}");
            #[cfg(target_os = "windows")]
            {
                append_windows_log(&config_path, &format!("overlay runtime error: {err}"));
                if !matches!(resolved_backend, OverlayBackend::NoOverlay) {
                    let log_file = windows_log_path(&config_path);
                    show_windows_error_dialog(
                        "wtbot-overlay — Startup Error",
                        &format!(
                            "Overlay failed to start:\n{err}\n\n\
                             Tip: You can also launch with --windowed for a standard desktop window.\n\
                             Diagnostic log: {}",
                            log_file.display()
                        ),
                    );
                }
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_open_edit_shows_settings_on_first_run_and_windows_idle_launch() {
        let base = |override_fn: fn(&mut StartupEditContext)| {
            let mut ctx = StartupEditContext {
                start_edit_mode: false,
                after_update: false,
                managed_by_watcher: false,
                has_duration: false,
                backend: OverlayBackend::Win32,
                config_existed: true,
                is_windows: true,
                wt_already_running: true,
            };
            override_fn(&mut ctx);
            should_auto_open_edit(ctx)
        };
        // Explicit `--edit` always opens Settings.
        assert!(base(|c| {
            c.start_edit_mode = true;
            c.managed_by_watcher = true;
            c.has_duration = true;
        }));
        // First-ever launch (no config.toml yet) opens Settings on all platforms.
        assert!(base(|c| c.config_existed = false));
        assert!(base(|c| {
            c.backend = OverlayBackend::LinuxWayland;
            c.is_windows = false;
            c.config_existed = false;
        }));
        // Manual Windows launch when War Thunder is not running opens Settings for immediate UX.
        assert!(base(|c| c.wt_already_running = false));
        // Manual Windows launch when War Thunder IS already running starts cleanly in HUD mode.
        assert!(!base(|_| {}));
        // Watcher-managed launches, smoke tests (`--duration`), and `--no-overlay` stay quiet.
        assert!(!base(|c| {
            c.managed_by_watcher = true;
            c.config_existed = false;
            c.wt_already_running = false;
        }));
        assert!(!base(|c| {
            c.has_duration = true;
            c.config_existed = false;
            c.wt_already_running = false;
        }));
        assert!(!base(|c| {
            c.backend = OverlayBackend::NoOverlay;
            c.config_existed = false;
            c.wt_already_running = false;
        }));
        // Post-update relaunch never unexpectedly pops open Settings on Windows when the user
        // was in plain HUD mode before updating.
        assert!(!base(|c| {
            c.after_update = true;
            c.wt_already_running = false;
        }));
    }

    #[test]
    fn cli_parses_v2_storage_export_import_validate_and_safe_mode_flags() {
        let args = [
            "wtbot-overlay",
            "--safe-mode",
            "--export",
            "/tmp/out.wtov.json",
            "--parts",
            "audio,hotkeys,hud",
            "--import",
            "/tmp/in.wtov.json",
            "--import-mode",
            "replace",
            "--allow-quarantined-hotkeys",
            "--validate-config",
            "/tmp/check.json",
        ]
        .into_iter()
        .map(str::to_owned);
        let parsed = parse_cli(args).expect("parse v2 cli flags");
        assert!(parsed.safe_mode);
        assert_eq!(
            parsed.export_path,
            Some(PathBuf::from("/tmp/out.wtov.json"))
        );
        assert_eq!(parsed.export_parts.as_deref(), Some("audio,hotkeys,hud"));
        assert_eq!(parsed.import_path, Some(PathBuf::from("/tmp/in.wtov.json")));
        assert_eq!(parsed.import_mode, Some(ImportMergeMode::Replace));
        assert!(parsed.allow_quarantined_hotkeys);
        assert_eq!(
            parsed.validate_config_path,
            Some(PathBuf::from("/tmp/check.json"))
        );
    }
}
