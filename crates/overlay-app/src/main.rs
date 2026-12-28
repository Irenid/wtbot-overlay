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
mod ui;
mod watcher;
mod web_fallback;
mod wt_fonts;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use overlay_core::config::{
    ClientConfig, ConfigStore, DEFAULT_SERVER_URL, DisplayMode, OverlayBackend,
    normalize_server_url,
};
#[cfg(unix)]
use overlay_core::permissions::Capability;
use overlay_core::protocol::{
    CommanderActionRequest, ConfirmLoadoutEntry, ConfirmLoadoutVehicle,
    ConfirmSetupLoadoutsRequest, RecordSetupHoldRequest, ScoutState,
};
use overlay_core::state::{AppSnapshot, ConnectionState, StateStore};
use overlay_net::auth::{login_via_discord_oauth, poll_discord_link_code, start_discord_link_code};
use overlay_net::client::OverlayApiClient;
use overlay_net::sse::{SseAudioCue, run_sse_loop};
use overlay_net::sync::{
    InitialBattleContext, TabUploadJob, TabUploadKind, run_sync_loop, should_attempt_flags_refresh,
    should_attempt_tab_capture,
};
use overlay_net::updater::{
    CURRENT_VERSION, DEFAULT_RELEASE_PUBKEY_HEX, UpdateDecision, cleanup_old_binary,
    current_target_key, download_and_replace_binary, evaluate_update, exec_or_spawn_relaunch,
    fetch_signed_manifest, github_releases_page_url, is_install_dir_writable,
    parse_ed25519_pubkey_hex, parse_semver, resolve_replaceable_binary_path,
};
use overlay_net::wt8111_poller::{
    Wt8111Event, probe_once, run_wt8111_poller, trigger_local_replay_jump,
};
use tokio::sync::{Mutex, mpsc, watch};
use tokio::task::AbortHandle;

use crate::audio::AudioAlertPlayer;
use crate::instance::InstanceKind;
use crate::ui::edit_mode::UiAction;

#[derive(Debug, Default)]
struct CliOptions {
    config_path: Option<PathBuf>,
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
    login_discord: bool,
    login_code: bool,
    cleanup_old: bool,
    show_help: bool,
    show_version: bool,
}

#[derive(Debug, Clone)]
struct PendingRelaunch {
    exe_path: PathBuf,
    reopen_edit: bool,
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
            "--login-discord" => opts.login_discord = true,
            "--login-code" => opts.login_code = true,
            "--cleanup-old" => opts.cleanup_old = true,
            "-h" | "--help" => opts.show_help = true,
            "-V" | "--version" => opts.show_version = true,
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
    --config <PATH>      Path to config.toml (default: ~/.config/wtbot-overlay/config.toml)
    --mode <MODE>        Display mode: overlay | windowed (2nd monitor / GNOME / commander)
    --windowed           Shorthand for --mode windowed
    --overlay            Shorthand for --mode overlay
    --backend <MODE>     Host backend: auto | win32 | x11 | wayland | windowed | no-overlay
    --no-overlay         Run headless companion mode (console only)
    --watch-game         Run lightweight zero-GPU background watcher that launches overlay with War Thunder
    --server <URL>       Override server base URL for this run
    --token <TOKEN>      Override overlay session token (or set WTBOT_OVERLAY_TOKEN)
    --edit               Start in interactive Alt+O tabbed Settings & layout mode
    --duration <SECS>    Exit cleanly after <SECS> seconds (useful for smoke tests)
    --probe-8111         Probe http://127.0.0.1:{{8111,9222,10333}} once and print live telemetry
    --test-capture       Capture War Thunder window once as lossless PNG and verify scoreboard detection
    --login-discord      Authenticate via browser Discord OAuth2 (Method A) and save token
    --login-code         Authenticate via /overlay link <code> (Method B) and save token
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
        || opts.login_discord
        || opts.login_code
        || matches!(opts.backend_override, Some(OverlayBackend::NoOverlay));
    if wants_console {
        use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        // SAFETY: Attaching to an existing parent console is a safe Win32 call; fails harmlessly if none exists.
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn default_config_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA")
            && !appdata.trim().is_empty()
        {
            return PathBuf::from(appdata)
                .join("wtbot-overlay")
                .join("config.toml");
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("wtbot-overlay").join("config.toml");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join(".config")
                .join("wtbot-overlay")
                .join("config.toml");
        }
    }
    PathBuf::from("config.toml")
}

fn device_hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| format!("wtbot-overlay-{}", std::env::consts::OS))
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

async fn run_cli_login_discord(config: &mut ClientConfig, config_path: &Path) -> ExitCode {
    let server_url = config
        .server_url()
        .map_or_else(|| DEFAULT_SERVER_URL.to_owned(), str::to_owned);
    if config.server.url.trim().is_empty() {
        config.server.url.clone_from(&server_url);
    }
    println!("Opening browser for Discord OAuth2 login at {server_url}...");
    match login_via_discord_oauth(&server_url, &device_hostname(), Duration::from_secs(180)).await {
        Ok(resp) => {
            config.server.session_token = resp.token;
            if let Err(err) = config.save(config_path) {
                eprintln!(
                    "Authenticated, but failed to save {}: {err}",
                    config_path.display()
                );
                return ExitCode::FAILURE;
            }
            println!(
                "Discord OAuth2 login succeeded (session_id={}). Saved to {}.",
                resp.session_id,
                config_path.display()
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("Discord OAuth2 login failed: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run_cli_login_code(config: &mut ClientConfig, config_path: &Path) -> ExitCode {
    let server_url = config
        .server_url()
        .map_or_else(|| DEFAULT_SERVER_URL.to_owned(), str::to_owned);
    if config.server.url.trim().is_empty() {
        config.server.url.clone_from(&server_url);
    }
    let link = match start_discord_link_code(&server_url, &device_hostname()).await {
        Ok(link) => link,
        Err(err) => {
            eprintln!("Failed to request link code: {err}");
            return ExitCode::FAILURE;
        }
    };
    println!("Run this command in your squadron Discord server:");
    println!("    /overlay link {}", link.code);
    println!("Waiting for confirmation...");
    match poll_discord_link_code(
        &server_url,
        &link.link_id,
        &link.poll_secret,
        Duration::from_secs(300),
    )
    .await
    {
        Ok(token) => {
            config.server.session_token = token;
            if let Err(err) = config.save(config_path) {
                eprintln!(
                    "Linked, but failed to save {}: {err}",
                    config_path.display()
                );
                return ExitCode::FAILURE;
            }
            println!(
                "Discord link succeeded. Saved to {}.",
                config_path.display()
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("Link code confirmation failed: {err}");
            ExitCode::FAILURE
        }
    }
}

struct ActiveSession {
    server_url: String,
    client: OverlayApiClient,
    shutdown_tx: watch::Sender<bool>,
    wt_forward_tx: mpsc::Sender<Wt8111Event>,
    upload_tx: mpsc::Sender<TabUploadJob>,
}

fn spawn_session_tasks(
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    on_audio: Arc<dyn Fn(SseAudioCue) + Send + Sync>,
    initial_battle: InitialBattleContext,
) -> Option<ActiveSession> {
    let cfg = config_store.load();
    let server_url = normalize_server_url(cfg.server_url()?).ok()?;
    let token = cfg.session_token()?.to_owned();
    let client = OverlayApiClient::new(&server_url, Some(token)).ok()?;

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (wt_forward_tx, wt_forward_rx) = mpsc::channel(128);
    let (upload_tx, upload_rx) = mpsc::channel(8);

    tokio::spawn(run_sse_loop(
        client.clone(),
        store.clone(),
        on_repaint.clone(),
        on_audio,
        shutdown_rx.clone(),
    ));
    tokio::spawn(run_sync_loop(
        config_store,
        client.clone(),
        store,
        on_repaint,
        initial_battle,
        wt_forward_rx,
        upload_rx,
        shutdown_rx,
    ));

    Some(ActiveSession {
        server_url,
        client,
        shutdown_tx,
        wt_forward_tx,
        upload_tx,
    })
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

    let upload_kind =
        if should_attempt_tab_capture(snap.in_battle, snap.scout_state, perms, force_refresh) {
            TabUploadKind::FullScout
        } else if !force_refresh
            && should_attempt_flags_refresh(
                snap.in_battle,
                snap.scout_state,
                snap.wants_flags_refresh,
                perms,
                last_flags_refresh_ms.load(Ordering::Acquire),
                now_ms,
            )
        {
            TabUploadKind::FlagsRefresh
        } else if !require_wt_focus {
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
    let capture_res =
        capture::capture_war_thunder_png(backend, &cfg_snapshot, require_wt_focus, false).await;

    store.update(|s| s.capture_hidden = false);
    on_repaint();

    match capture_res {
        Ok(frame) => {
            if require_wt_focus && !frame.looks_like_table {
                return;
            }
            if !frame.looks_like_table {
                store.update(|s| {
                    s.status_banner = Some(format!(
                        "Captured {}x{} frame, but scoreboard table was not detected (hold Tab first).",
                        frame.width, frame.height
                    ));
                });
                return;
            }

            if matches!(upload_kind, TabUploadKind::FlagsRefresh) {
                last_flags_refresh_ms.store(now_unix_ms(), Ordering::Release);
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
                        if matches!(upload_kind, TabUploadKind::FullScout) {
                            store.update(|s| {
                                s.status_banner = Some(format!(
                                    "Uploading {}x{} scoreboard PNG to squadron room...",
                                    frame.width, frame.height
                                ));
                            });
                        }
                    }
                    Err(_) => {
                        store.update(|s| {
                            s.status_banner = Some("Upload queue busy; try again.".to_owned());
                        });
                    }
                }
            } else {
                store.update(|s| {
                    s.status_banner = Some(format!(
                        "Scoreboard verified ({}x{} PNG), sign in to upload.",
                        frame.width, frame.height
                    ));
                });
            }
        }
        Err(err) => {
            if !require_wt_focus {
                store.update(|s| {
                    s.status_banner = Some(format!("Capture failed: {err}"));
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
    config_store: &ConfigStore,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    update_in_flight: Arc<AtomicBool>,
    exit_flag: Arc<AtomicBool>,
    pending_relaunch: Arc<StdMutex<Option<PendingRelaunch>>>,
    reopen_edit: bool,
) {
    if store.load().in_battle {
        store.update(|s| {
            s.status_banner = Some("Wait until hangar to apply update.".to_owned());
        });
        on_repaint();
        return;
    }
    let repo = config_store.load().updater.github_repo.trim().to_owned();
    if repo.is_empty() {
        store.update(|s| {
            s.status_banner = Some("Updater repository not configured.".to_owned());
        });
        on_repaint();
        return;
    }
    let Some(pubkey) = parse_release_pubkey() else {
        store.update(|s| {
            s.status_banner = Some("Release public key not configured in this build.".to_owned());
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
        s.status_banner = Some("Downloading verified update...".to_owned());
    });
    on_repaint();

    tokio::spawn(async move {
        match fetch_signed_manifest(&repo, &pubkey).await {
            Ok(manifest) => {
                let target = current_target_key();
                if let Some(asset) = manifest.targets.get(target) {
                    let battle_check_store = store.clone();
                    match download_and_replace_binary(asset, move || {
                        battle_check_store.load().in_battle
                    })
                    .await
                    {
                        Ok(replaced_path) => {
                            let version = manifest.version.clone();
                            {
                                let mut slot = pending_relaunch
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                                *slot = Some(PendingRelaunch {
                                    exe_path: replaced_path,
                                    reopen_edit,
                                });
                            }
                            store.update(|s| {
                                s.update_apply_in_progress = false;
                                s.available_update_version = None;
                                s.available_update_notes = None;
                                s.update_required = false;
                                s.status_banner =
                                    Some(format!("Updated to v{version} — restarting..."));
                            });
                            on_repaint();
                            // Signal main loop to tear down GPU + `.instance`, then relaunch cleanly.
                            exit_flag.store(true, Ordering::Release);
                        }
                        Err(err) => {
                            store.update(|s| {
                                s.update_apply_in_progress = false;
                                s.status_banner = Some(format!("Update failed: {err}"));
                            });
                        }
                    }
                } else {
                    store.update(|s| {
                        s.update_apply_in_progress = false;
                        s.status_banner = Some(format!("No release asset for {target}."));
                    });
                }
            }
            Err(err) => {
                store.update(|s| {
                    s.update_apply_in_progress = false;
                    s.status_banner = Some(format!("Manifest verify failed: {err}"));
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
                s.status_banner = Some("Updater repository not configured.".to_owned());
            });
            on_repaint();
        }
        return false;
    }
    let Some(pubkey) = parse_release_pubkey() else {
        if manual_feedback {
            store.update(|s| {
                s.status_banner =
                    Some("Release public key not configured in this build.".to_owned());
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
            match evaluate_update(
                CURRENT_VERSION,
                &manifest.version,
                snap.server_min_client_version.as_deref(),
                snap.in_battle,
                writable,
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
                        if mandatory {
                            s.update_required = true;
                        }
                        if manual_feedback {
                            s.status_banner = Some(format!("Update v{target_version} available."));
                        }
                    });
                    on_repaint();
                    if allow_auto_apply && cfg.updater.auto_apply_in_hangar {
                        let reopen_edit = store.load().edit_mode;
                        spawn_apply_verified_update(
                            config_store,
                            store.clone(),
                            on_repaint.clone(),
                            update_in_flight.clone(),
                            exit_flag.clone(),
                            pending_relaunch.clone(),
                            reopen_edit,
                        );
                    }
                }
                UpdateDecision::DeferredUntilHangar {
                    target_version,
                    mandatory,
                }
                | UpdateDecision::ManualUpdateRequired {
                    target_version,
                    mandatory,
                } => {
                    store.update(|s| {
                        s.update_check_in_progress = false;
                        s.last_update_check_ms = Some(checked_ms);
                        s.available_update_version = Some(target_version.clone());
                        s.available_update_notes = notes;
                        if mandatory {
                            s.update_required = true;
                        }
                        if manual_feedback {
                            s.status_banner = Some(format!("Update v{target_version} available."));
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
                        if manual_feedback {
                            s.status_banner = Some(format!("Up to date (v{CURRENT_VERSION})."));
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
                    s.status_banner = Some(format!("Update check failed: {err}"));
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
        )));
    let capture_in_flight = Arc::new(AtomicBool::new(false));
    let last_flags_refresh_ms = Arc::new(AtomicU64::new(0));
    let update_in_flight = Arc::new(AtomicBool::new(false));
    let mut auth_abort: Option<AbortHandle> = None;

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
                        let desired_url = font_cfg
                            .load()
                            .server_url()
                            .and_then(|u| normalize_server_url(u).ok())
                            .unwrap_or_else(|| DEFAULT_SERVER_URL.to_owned());
                        let url_changed = last_synced_url.as_deref() != Some(desired_url.as_str());
                        let version_changed = snap
                            .server_fonts_version
                            .as_ref()
                            .is_some_and(|v| last_synced_version.as_deref() != Some(v.as_str()));
                        let periodic_due = !snap.in_battle
                            && last_attempt_at.is_none_or(|t| t.elapsed() >= PERIODIC_SYNC_INTERVAL);
                        let initial_retry = last_synced_version.is_none()
                            && last_attempt_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(60));

                        if !(url_changed || version_changed || periodic_due || initial_retry) {
                            continue;
                        }
                        last_attempt_at = Some(Instant::now());
                        match wt_fonts::sync_fonts_from_server(&desired_url, &font_path).await {
                            Ok(Some(loaded)) => {
                                last_synced_version.clone_from(&loaded.version);
                                last_synced_url = Some(desired_url);
                                wt_fonts::publish_fonts(loaded);
                                font_store.update(|s| s.wt_fonts_loaded = true);
                                font_repaint();
                            }
                            Ok(None) => {
                                last_synced_url = Some(desired_url);
                                if let Some(v) = snap.server_fonts_version.clone() {
                                    last_synced_version = Some(v);
                                }
                            }
                            Err(err) => {
                                eprintln!("[fonts] War Thunder font sync deferred ({desired_url}): {err}");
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

                        let server_forces_check = snap
                            .server_min_client_version
                            .as_ref()
                            .is_some_and(|min_v| {
                                let newer_than_cur = parse_semver(CURRENT_VERSION)
                                    .zip(parse_semver(min_v))
                                    .is_some_and(|(cur, min)| cur < min);
                                newer_than_cur && triggered_min_ver.as_deref() != Some(min_v.as_str())
                            });

                        if !cfg.updater.check_on_startup && !server_forces_check {
                            continue;
                        }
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

    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                if let Some(handle) = auth_abort.take() {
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
                            if cfg_now.updater.auto_apply_in_hangar
                                && snap_now.available_update_version.is_some()
                            {
                                spawn_apply_verified_update(
                                    &config_store,
                                    store.clone(),
                                    on_repaint.clone(),
                                    update_in_flight.clone(),
                                    exit_flag.clone(),
                                    pending_relaunch.clone(),
                                    snap_now.edit_mode,
                                );
                            } else if cfg_now.updater.check_on_startup {
                                let interval_ms =
                                    cfg_now.updater.check_interval_minutes.clamp(5, 1_440) * 60_000;
                                let stale = snap_now.last_update_check_ms.is_none_or(|ts| {
                                    now_unix_ms().saturating_sub(ts) >= interval_ms
                                });
                                if stale {
                                    let u_cfg = config_store.clone();
                                    let u_store = store.clone();
                                    let u_repaint = on_repaint.clone();
                                    let u_flag = update_in_flight.clone();
                                    let u_exit = exit_flag.clone();
                                    let u_relaunch = pending_relaunch.clone();
                                    tokio::spawn(async move {
                                        let _ = check_for_updates_once(
                                            &u_cfg,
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
                        Wt8111Event::HudMessages { .. } => {}
                    }
                }

                let fwd = {
                    let guard = session_slot.lock().await;
                    guard.as_ref().map(|s| s.wt_forward_tx.clone())
                };
                if let Some(tx) = fwd {
                    let _ = tx.try_send(ev);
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
                    UiAction::StartDiscordOAuth { server_url } => {
                        let url = match normalize_server_url(&server_url) {
                            Ok(u) => u,
                            Err(err) => {
                                store.update(|s| s.status_banner = Some(err));
                                on_repaint();
                                continue;
                            }
                        };
                        if let Some(prev) = auth_abort.take() {
                            prev.abort();
                        }
                        config_store.update(|c| c.server.url.clone_from(&url));
                        store.update(|s| {
                            s.auth_in_progress = true;
                            s.active_link_code = None;
                            s.status_banner = Some("Browser opened for Discord OAuth2...".to_owned());
                        });
                        on_repaint();

                        let task_cfg = config_store.clone();
                        let task_path = config_path.clone();
                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        let task_audio = on_audio.clone();
                        let task_slot = session_slot.clone();
                        let task_battle = battle_ctx.clone();
                        let join = tokio::spawn(async move {
                            match login_via_discord_oauth(&url, &device_hostname(), Duration::from_secs(180)).await {
                                Ok(resp) => {
                                    let saved_cfg = task_cfg.update(|c| {
                                        c.server.url = url;
                                        c.server.session_token = resp.token;
                                    });
                                    let save_warn = saved_cfg.save(&task_path).err();
                                    let seed = task_battle.lock().await.clone();
                                    let mut guard = task_slot.lock().await;
                                    if let Some(prev) = guard.take() {
                                        let _ = prev.shutdown_tx.send(true);
                                    }
                                    *guard = spawn_session_tasks(
                                        task_cfg,
                                        task_store.clone(),
                                        task_repaint.clone(),
                                        task_audio,
                                        seed,
                                    );
                                    task_store.update(|s| {
                                        s.auth_in_progress = false;
                                        s.active_link_code = None;
                                        s.status_banner = Some(match save_warn {
                                            Some(err) => format!("Signed in, but config save failed: {err}"),
                                            None => "Signed in via Discord OAuth2!".to_owned(),
                                        });
                                    });
                                }
                                Err(err) => {
                                    task_store.update(|s| {
                                        s.auth_in_progress = false;
                                        s.status_banner = Some(format!("Discord OAuth2 failed: {err}"));
                                    });
                                }
                            }
                            task_repaint();
                        });
                        auth_abort = Some(join.abort_handle());
                    }
                    UiAction::StartLinkCode { server_url } => {
                        let url = match normalize_server_url(&server_url) {
                            Ok(u) => u,
                            Err(err) => {
                                store.update(|s| s.status_banner = Some(err));
                                on_repaint();
                                continue;
                            }
                        };
                        if let Some(prev) = auth_abort.take() {
                            prev.abort();
                        }
                        config_store.update(|c| c.server.url.clone_from(&url));
                        store.update(|s| {
                            s.auth_in_progress = true;
                            s.active_link_code = None;
                            s.status_banner = Some("Requesting Discord link code...".to_owned());
                        });
                        on_repaint();

                        let task_cfg = config_store.clone();
                        let task_path = config_path.clone();
                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        let task_audio = on_audio.clone();
                        let task_slot = session_slot.clone();
                        let task_battle = battle_ctx.clone();
                        let join = tokio::spawn(async move {
                            let link = match start_discord_link_code(&url, &device_hostname()).await {
                                Ok(link) => link,
                                Err(err) => {
                                    task_store.update(|s| {
                                        s.auth_in_progress = false;
                                        s.status_banner = Some(format!("Link code error: {err}"));
                                    });
                                    task_repaint();
                                    return;
                                }
                            };
                            task_store.update(|s| {
                                s.active_link_code = Some(link.code.clone());
                                s.status_banner = Some("Waiting for /overlay link in Discord...".to_owned());
                            });
                            task_repaint();

                            match poll_discord_link_code(
                                &url,
                                &link.link_id,
                                &link.poll_secret,
                                Duration::from_secs(300),
                            )
                            .await
                            {
                                Ok(token) => {
                                    let saved_cfg = task_cfg.update(|c| {
                                        c.server.url = url;
                                        c.server.session_token = token;
                                    });
                                    let save_warn = saved_cfg.save(&task_path).err();
                                    let seed = task_battle.lock().await.clone();
                                    let mut guard = task_slot.lock().await;
                                    if let Some(prev) = guard.take() {
                                        let _ = prev.shutdown_tx.send(true);
                                    }
                                    *guard = spawn_session_tasks(
                                        task_cfg,
                                        task_store.clone(),
                                        task_repaint.clone(),
                                        task_audio,
                                        seed,
                                    );
                                    task_store.update(|s| {
                                        s.auth_in_progress = false;
                                        s.active_link_code = None;
                                        s.status_banner = Some(match save_warn {
                                            Some(err) => format!("Linked, but config save failed: {err}"),
                                            None => "Linked via /overlay link!".to_owned(),
                                        });
                                    });
                                }
                                Err(err) => {
                                    task_store.update(|s| {
                                        s.auth_in_progress = false;
                                        s.active_link_code = None;
                                        s.status_banner = Some(format!("Link code failed: {err}"));
                                    });
                                }
                            }
                            task_repaint();
                        });
                        auth_abort = Some(join.abort_handle());
                    }
                    UiAction::CancelAuth => {
                        if let Some(prev) = auth_abort.take() {
                            prev.abort();
                        }
                        store.update(|s| {
                            s.auth_in_progress = false;
                            s.active_link_code = None;
                            s.status_banner = Some("Login cancelled.".to_owned());
                        });
                        on_repaint();
                    }
                    UiAction::Logout => {
                        if let Some(prev) = auth_abort.take() {
                            prev.abort();
                        }
                        let active = session_slot.lock().await.take();
                        if let Some(prev) = active {
                            let _ = prev.shutdown_tx.send(true);
                            let client = prev.client;
                            tokio::spawn(async move {
                                let _ = client.logout().await;
                            });
                        }
                        let saved_cfg = config_store.update(|c| c.server.session_token.clear());
                        let save_warn = saved_cfg.save(&config_path).err();
                        store.update(|s| {
                            s.auth_in_progress = false;
                            s.connection = ConnectionState::Disconnected;
                            s.member = None;
                            s.match_fingerprint = None;
                            s.scout_state = ScoutState::Needed;
                            s.scout_submitted_by = None;
                            s.wants_flags_refresh = false;
                            s.wants_flags_refresh_reason = None;
                            s.scout_view = None;
                            s.allies.clear();
                            s.battle_state = None;
                            s.tactical_advice = None;
                            s.last_commander_ping = None;
                            s.hangar_checklist = None;
                            s.setup_hints = None;
                            s.active_link_code = None;
                            s.active_wt_verify_code = None;
                            s.status_banner = Some(match save_warn {
                                Some(err) => format!("Logged out, but config save failed: {err}"),
                                None => "Logged out.".to_owned(),
                            });
                        });
                        on_repaint();
                    }
                    UiAction::StartWtVerify => {
                        let client = {
                            let guard = session_slot.lock().await;
                            guard.as_ref().map(|s| s.client.clone())
                        };
                        if let Some(client) = client {
                            let task_store = store.clone();
                            let task_repaint = on_repaint.clone();
                            tokio::spawn(async move {
                                match client.start_wt_link().await {
                                    Ok(resp) => {
                                        task_store.update(|s| {
                                            s.active_wt_verify_code = Some(resp.code);
                                            s.status_banner = Some(resp.target_hint);
                                        });
                                    }
                                    Err(err) => {
                                        task_store.update(|s| {
                                            s.status_banner = Some(format!("WT verify error: {err}"));
                                        });
                                    }
                                }
                                task_repaint();
                            });
                        } else {
                            store.update(|s| s.status_banner = Some("Sign in first.".to_owned()));
                            on_repaint();
                        }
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
                    UiAction::CommanderAction { action, sector, note } => {
                        let client = {
                            let guard = session_slot.lock().await;
                            guard.as_ref().map(|s| s.client.clone())
                        };
                        if let Some(client) = client {
                            let fp = store.load().match_fingerprint.clone();
                            let task_store = store.clone();
                            let task_repaint = on_repaint.clone();
                            tokio::spawn(async move {
                                let req = CommanderActionRequest {
                                    action,
                                    match_fingerprint: fp,
                                    decision_id: None,
                                    sector,
                                    note,
                                };
                                match client.send_commander_action(&req).await {
                                    Ok(resp) => {
                                        task_store.update(|s| {
                                            s.last_commander_ping = Some(resp.ping);
                                            s.status_banner = Some("Commander action sent.".to_owned());
                                        });
                                    }
                                    Err(err) => {
                                        task_store.update(|s| {
                                            s.status_banner = Some(format!("Commander action failed: {err}"));
                                        });
                                    }
                                }
                                task_repaint();
                            });
                        } else {
                            store.update(|s| s.status_banner = Some("Sign in first.".to_owned()));
                            on_repaint();
                        }
                    }
                    UiAction::JumpReplay { session_id, timestamp_sec } => {
                        let api_url = config_store.load().war_thunder.local_api_url.clone();
                        let wt_uid = store
                            .load()
                            .member
                            .as_ref()
                            .and_then(|m| m.wt_account.as_ref())
                            .map(|a| a.wt_user_id.clone());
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
                                        s.status_banner = Some(format!("Opened replay {session_id} in War Thunder."));
                                    });
                                }
                                Err(err) => {
                                    task_store.update(|s| {
                                        s.status_banner = Some(format!("Replay jump failed: {err}"));
                                    });
                                }
                            }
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
                                            s.status_banner = Some(format!(
                                                "Confirmed pre-battle loadout: {vehicle_id}"
                                            ));
                                        });
                                    }
                                    Err(err) => {
                                        task_store.update(|s| {
                                            s.status_banner =
                                                Some(format!("Confirm loadout failed: {err}"));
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
                                    observed_at: None,
                                    released_at: None,
                                    reason,
                                    propensity: None,
                                    spawned_vehicle_id: None,
                                };
                                match client.record_setup_hold(&req).await {
                                    Ok(()) => {
                                        task_store.update(|s| {
                                            s.status_banner =
                                                Some("Reserve hold logged for DR-OPE.".to_owned());
                                        });
                                    }
                                    Err(err) => {
                                        task_store.update(|s| {
                                            s.status_banner =
                                                Some(format!("Reserve hold log failed: {err}"));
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
                        store.update(|s| s.overlay_visible = !s.overlay_visible);
                        on_repaint();
                    }
                    UiAction::ToggleEditMode => {
                        let closing = store.load().edit_mode;
                        store.update(|s| s.edit_mode = !closing);
                        if closing {
                            let _ = config_store.load().save(&config_path);
                            if pending_idle_close.swap(false, Ordering::AcqRel) {
                                exit_flag.store(true, Ordering::Release);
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
                                    let saved = cfg_store_clone.update(|c| {
                                        c.startup.auto_launch_with_game = enable;
                                    });
                                    let _ = saved.save(&save_path);
                                    task_store.update(|s| {
                                        s.autostart_registered = status.enabled;
                                        s.autostart_status.clone_from(&status.detail);
                                        s.watcher_active = watcher_active;
                                        s.status_banner = Some(if enable {
                                            format!(
                                                "Auto-launch enabled ({}) — game watcher active.",
                                                status.detail
                                            )
                                        } else {
                                            "Auto-launch disabled and game watcher stopped."
                                                .to_owned()
                                        });
                                    });
                                }
                                Ok(Err(err)) => {
                                    task_store.update(|s| {
                                        s.status_banner = Some(format!("Auto-launch error: {err}"));
                                    });
                                }
                                Err(err) => {
                                    task_store.update(|s| {
                                        s.status_banner =
                                            Some(format!("Auto-launch task error: {err}"));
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
                                    "Background game watcher stopped.".to_owned()
                                } else {
                                    "Background game watcher was not running.".to_owned()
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
                            let task_store = store.clone();
                            let task_repaint = on_repaint.clone();
                            tokio::spawn(async move {
                                match client.reset_room().await {
                                    Ok(()) => {
                                        task_store.update(|s| {
                                            s.status_banner = Some("Squadron room reset.".to_owned());
                                        });
                                    }
                                    Err(err) => {
                                        task_store.update(|s| {
                                            s.status_banner = Some(format!("Room reset failed: {err}"));
                                        });
                                    }
                                }
                                task_repaint();
                            });
                        }
                    }
                    UiAction::SaveConfig => {
                        let current_cfg = config_store.load();
                        match current_cfg.save(&config_path) {
                            Ok(()) => {
                                let desired_url = current_cfg
                                    .server_url()
                                    .and_then(|u| normalize_server_url(u).ok());
                                let has_token = current_cfg.session_token().is_some();
                                let mut guard = session_slot.lock().await;
                                let needs_restart = match (guard.as_ref(), desired_url.as_deref(), has_token) {
                                    (Some(active), Some(url), true) => active.server_url != url,
                                    (None, Some(_), true)
                                    | (Some(_), None, _)
                                    | (Some(_), _, false) => true,
                                    _ => false,
                                };
                                if needs_restart {
                                    if let Some(prev) = guard.take() {
                                        let _ = prev.shutdown_tx.send(true);
                                    }
                                    let seed = battle_ctx.lock().await.clone();
                                    *guard = spawn_session_tasks(
                                        config_store.clone(),
                                        store.clone(),
                                        on_repaint.clone(),
                                        on_audio.clone(),
                                        seed,
                                    );
                                }
                                store.update(|s| {
                                    s.status_banner = Some(format!("Saved {}", config_path.display()));
                                });
                            }
                            Err(err) => {
                                store.update(|s| s.status_banner = Some(format!("Save failed: {err}")));
                            }
                        }
                        on_repaint();
                    }
                    UiAction::SaveConfigQuiet => {
                        let current_cfg = config_store.load();
                        if let Err(err) = current_cfg.save(&config_path) {
                            store.update(|s| {
                                s.status_banner = Some(format!("Save failed: {err}"));
                            });
                            on_repaint();
                        }
                    }
                    UiAction::CheckForUpdates => {
                        store.update(|s| {
                            s.status_banner = Some("Checking for updates...".to_owned());
                        });
                        on_repaint();
                        let upd_cfg = config_store.clone();
                        let upd_store = store.clone();
                        let upd_repaint = on_repaint.clone();
                        let upd_flag = update_in_flight.clone();
                        let upd_exit = exit_flag.clone();
                        let upd_relaunch = pending_relaunch.clone();
                        tokio::spawn(async move {
                            let _ = check_for_updates_once(
                                &upd_cfg,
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
                    UiAction::ApplyUpdate => {
                        let reopen_edit = store.load().edit_mode;
                        spawn_apply_verified_update(
                            &config_store,
                            store.clone(),
                            on_repaint.clone(),
                            update_in_flight.clone(),
                            exit_flag.clone(),
                            pending_relaunch.clone(),
                            reopen_edit,
                        );
                    }
                    UiAction::OpenReleasesPage => {
                        let repo = config_store.load().updater.github_repo.clone();
                        let url = github_releases_page_url(&repo);
                        let _ = open::that_detached(&url);
                    }
                    UiAction::ResetLayout | UiAction::ClearVehicleLayoutPreset(_) => {}
                    UiAction::CloseEditMode => {
                        store.update(|s| s.edit_mode = false);
                        let _ = config_store.load().save(&config_path);
                        if pending_idle_close.swap(false, Ordering::AcqRel) {
                            exit_flag.store(true, Ordering::Release);
                        }
                        on_repaint();
                    }
                    UiAction::ExitOverlay => {
                        let _ = config_store.load().save(&config_path);
                        exit_flag.store(true, Ordering::Release);
                        on_repaint();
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
    let first_run = !config_path.exists();
    let mut config = match ClientConfig::load_or_default(&config_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("error loading config: {err}");
            return ExitCode::FAILURE;
        }
    };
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

    let resolved_backend =
        platform::resolve_backend(config.overlay.backend, config.overlay.display_mode);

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
            custom_config_path,
            opts.after_update,
            max_duration,
        ));
        rt.shutdown_timeout(Duration::from_secs(2));
        return match watch_res {
            Ok(Some(relaunch_exe)) => {
                if let Err(err) = exec_or_spawn_relaunch(&relaunch_exe, &["--watch-game"]) {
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
    if opts.login_discord {
        return rt.block_on(run_cli_login_discord(&mut config, &config_path));
    }
    if opts.login_code {
        return rt.block_on(run_cli_login_code(&mut config, &config_path));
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

    // Keep OS login autostart path & background watcher in sync if user enabled auto-launch.
    if config.startup.auto_launch_with_game
        && opts.duration_secs.is_none()
        && let Ok(exe) = resolve_replaceable_binary_path()
    {
        let _ = autostart::sync_autostart(true, &exe, custom_config_path.as_deref());
        if !opts.managed_by_watcher {
            let _ = autostart::ensure_background_watcher_running(
                &exe,
                &config_path,
                custom_config_path.as_deref(),
            );
        }
    }

    let autostart_status = autostart::query_autostart_status();
    let watcher_active = opts.managed_by_watcher
        || instance::is_instance_running(&config_path, InstanceKind::Watcher);

    let config_store = Arc::new(ConfigStore::new(config));

    let auto_open_edit = opts.start_edit_mode
        || (first_run
            && opts.duration_secs.is_none()
            && !opts.managed_by_watcher
            && !matches!(resolved_backend, OverlayBackend::NoOverlay)
            && config_store.load().session_token().is_none());

    let wt_fonts_loaded = if let Some(cached_fonts) = wt_fonts::load_cached_fonts(&config_path) {
        wt_fonts::publish_fonts(cached_fonts);
        true
    } else {
        false
    };

    let initial_banner = opts
        .after_update
        .then(|| format!("Updated to v{CURRENT_VERSION}!"));

    let store = Arc::new(StateStore::new(AppSnapshot {
        edit_mode: auto_open_edit,
        wt_fonts_loaded,
        autostart_registered: autostart_status.enabled,
        autostart_status: autostart_status.detail,
        watcher_active,
        status_banner: initial_banner,
        ..AppSnapshot::default()
    }));
    let repaint_flag = Arc::new(AtomicBool::new(true));
    let exit_flag = Arc::new(AtomicBool::new(false));
    let pending_idle_close = Arc::new(AtomicBool::new(false));
    let pending_relaunch: Arc<StdMutex<Option<PendingRelaunch>>> = Arc::new(StdMutex::new(None));
    let on_repaint: Arc<dyn Fn() + Send + Sync> = {
        let flag = repaint_flag.clone();
        Arc::new(move || flag.store(true, Ordering::Release))
    };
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

    rt.spawn(run_wt8111_poller(
        config_store.clone(),
        store.clone(),
        wt_tx,
        on_repaint.clone(),
        shutdown_rx.clone(),
    ));

    let config_path_display = config_path.display().to_string();

    let instance_guard =
        if opts.duration_secs.is_none() && !matches!(resolved_backend, OverlayBackend::NoOverlay) {
            rt.block_on(instance::start_gui_instance_server(
                &config_path,
                store.clone(),
                on_repaint.clone(),
                exit_flag.clone(),
                pending_idle_close.clone(),
                shutdown_rx.clone(),
            ))
        } else {
            None
        };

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
            store.clone(),
            on_repaint.clone(),
            action_tx.clone(),
            shutdown_rx.clone(),
        ));
    }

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
                        sig_store.update(|s| s.overlay_visible = !s.overlay_visible);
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
    let result = if matches!(resolved_backend, OverlayBackend::NoOverlay) {
        let srv_url = config_store.load().server_url().map(str::to_owned);
        rt.block_on(web_fallback::run_no_overlay_daemon(
            srv_url.as_deref(),
            store,
            exit_flag.clone(),
            max_duration,
        ));
        Ok(())
    } else {
        println!(
            "wtbot-overlay {CURRENT_VERSION} starting (config={}, backend={resolved_backend:?}, capture={:?}, edit_mode={auto_open_edit})",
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
                "Wayland controls: XDG GlobalShortcuts (Alt+O / F9 / Alt+H), SIGUSR1 (Settings), SIGUSR2 (Capture Tab), SIGHUP (Hide/Show), or --edit / --windowed"
            );
        }
        platform::run_overlay_host(
            resolved_backend,
            config_store,
            store,
            repaint_flag,
            exit_flag.clone(),
            action_tx.clone(),
            tab_tx.clone(),
            evdev_active,
            max_duration,
        )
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
    if let Some(relaunch) = scheduled_relaunch {
        if opts.managed_by_watcher {
            // Hand off cleanly to `--watch-game` supervisor so BOTH watcher and GUI upgrade!
            return ExitCode::from(watcher::EXIT_CODE_RELAUNCH_UPDATED);
        }
        // If a standalone background watcher is also active, ask it to reload onto the new binary.
        let _ = instance::request_watcher_relaunch_updated(&config_path);
        let extra: &[&str] = if relaunch.reopen_edit {
            &["--edit"]
        } else {
            &[]
        };
        if let Err(err) = exec_or_spawn_relaunch(&relaunch.exe_path, extra) {
            eprintln!("post-update relaunch failed: {err}");
            return ExitCode::FAILURE;
        }
        return ExitCode::SUCCESS;
    }

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("overlay runtime error: {err}");
            ExitCode::FAILURE
        }
    }
}
