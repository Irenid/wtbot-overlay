//! `wtbot-overlay` desktop binary entry point.
//!
//! Orchestrates:
//! - local `127.0.0.1:8111` adaptive War Thunder telemetry poller (20 Hz battle / 1 Hz hangar);
//! - `/api/overlay/v1/*` Discord `OAuth2` (Method A), `/overlay link` (Method B), WT IRC verify (1),
//!   SSE room sync, 1 Hz ally telemetry heartbeat, and 400 ms `/hudmsg` batching;
//! - native `Tab` scoreboard capture (Hyprland `grim` / XDG Portal / X11 / Win32) + PNG verification;
//! - native transparent click-through overlay host (Wayland `wlr-layer-shell` / X11 `XShape` / Win32);
//! - Ed25519 + SHA-256 in-app self-updater (never restarting mid-battle).

mod capture;
mod platform;
mod ui;
mod web_fallback;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use overlay_core::config::{ClientConfig, ConfigStore, OverlayBackend, normalize_server_url};
#[cfg(unix)]
use overlay_core::permissions::Capability;
use overlay_core::protocol::ScoutState;
use overlay_core::state::{AppSnapshot, ConnectionState, StateStore};
use overlay_net::auth::{login_via_discord_oauth, poll_discord_link_code, start_discord_link_code};
use overlay_net::client::OverlayApiClient;
use overlay_net::sse::run_sse_loop;
use overlay_net::sync::{
    InitialBattleContext, TabUploadJob, run_sync_loop, should_attempt_tab_capture,
};
use overlay_net::updater::{
    CURRENT_VERSION, DEFAULT_RELEASE_PUBKEY_HEX, UpdateDecision, cleanup_old_binary,
    current_target_key, download_and_replace_binary, evaluate_update, fetch_signed_manifest,
    is_install_dir_writable, parse_ed25519_pubkey_hex, resolve_replaceable_binary_path,
};
use overlay_net::wt8111_poller::{Wt8111Event, probe_once, run_wt8111_poller};
use tokio::sync::{Mutex, mpsc, watch};
use tokio::task::AbortHandle;

use crate::ui::edit_mode::UiAction;

#[derive(Debug, Default)]
struct CliOptions {
    config_path: Option<PathBuf>,
    backend_override: Option<OverlayBackend>,
    server_override: Option<String>,
    token_override: Option<String>,
    start_edit_mode: bool,
    duration_secs: Option<u64>,
    probe_8111: bool,
    test_capture: bool,
    login_discord: bool,
    login_code: bool,
    cleanup_old: bool,
    show_help: bool,
    show_version: bool,
}

fn parse_cli(args: impl IntoIterator<Item = String>) -> Result<CliOptions, String> {
    let mut opts = CliOptions::default();
    let mut iter = args.into_iter().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--no-overlay" => opts.backend_override = Some(OverlayBackend::NoOverlay),
            "--edit" => opts.start_edit_mode = true,
            "--probe-8111" => opts.probe_8111 = true,
            "--test-capture" => opts.test_capture = true,
            "--login-discord" => opts.login_discord = true,
            "--login-code" => opts.login_code = true,
            "--cleanup-old" => opts.cleanup_old = true,
            "-h" | "--help" => opts.show_help = true,
            "-V" | "--version" => opts.show_version = true,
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
External Rust desktop overlay for War Thunder squadron battles (WTRTI HUD + squadron scouting).

USAGE:
    wtbot-overlay [OPTIONS]

OPTIONS:
    --config <PATH>      Path to config.toml (default: ~/.config/wtbot-overlay/config.toml)
    --backend <MODE>     Overlay backend: auto | win32 | x11 | wayland | no-overlay
    --no-overlay         Run headless companion mode (GNOME Wayland / 2nd monitor / Steam Overlay)
    --server <URL>       Override server base URL for this run
    --token <TOKEN>      Override overlay session token (or set WTBOT_OVERLAY_TOKEN)
    --edit               Start in interactive Alt+O layout/login edit mode
    --duration <SECS>    Exit cleanly after <SECS> seconds (useful for smoke tests)
    --probe-8111         Probe http://127.0.0.1:8111 once and print live War Thunder telemetry
    --test-capture       Capture War Thunder window once as lossless PNG and verify scoreboard detection
    --login-discord      Authenticate via browser Discord OAuth2 (Method A) and save token
    --login-code         Authenticate via /overlay link <code> (Method B) and save token
    --cleanup-old        Remove leftover .old binary after an in-app self-update
    -V, --version        Print version
    -h, --help           Print help"
    );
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

fn parse_release_pubkey() -> Option<[u8; 32]> {
    // Optional env override for custom forks; otherwise use the embedded official release key.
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
                            "{}(color={},blink={})",
                            z.label.as_deref().unwrap_or("?"),
                            z.color,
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
                t.vehicle_name.as_deref().unwrap_or("-"),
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
    let Some(server_url) = config.server_url().map(str::to_owned) else {
        eprintln!(
            "Set [server].url in {} or pass --server <URL> first.",
            config_path.display()
        );
        return ExitCode::FAILURE;
    };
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
    let Some(server_url) = config.server_url().map(str::to_owned) else {
        eprintln!(
            "Set [server].url in {} or pass --server <URL> first.",
            config_path.display()
        );
        return ExitCode::FAILURE;
    };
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

/// RAII guard guaranteeing `capture_in_flight`, `capture_hidden`, and `capture_in_progress`
/// are ALWAYS restored even if the capture task returns early or is cancelled.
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
    if require_wt_focus
        && !should_attempt_tab_capture(snap.in_battle, snap.scout_state, perms, force_refresh)
    {
        return;
    }

    // Temporarily hide our own overlay surface so `grim` / X11 / BitBlt capture never occludes
    // War Thunder's top-left mission header or enemy rows.
    store.update(|s| {
        s.capture_hidden = true;
        s.capture_in_progress = true;
    });
    on_repaint();
    tokio::time::sleep(Duration::from_millis(85)).await;

    let cfg_snapshot = config_store.load();
    let capture_res =
        capture::capture_war_thunder_png(backend, &cfg_snapshot, require_wt_focus, false).await;

    // Reveal the overlay as soon as the frame has been grabbed.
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

            let upload_tx = {
                let guard = session_slot.lock().await;
                guard.as_ref().map(|s| s.upload_tx.clone())
            };
            if let Some(tx) = upload_tx {
                match tx.try_send(TabUploadJob {
                    png_bytes: frame.png_bytes,
                    captured_at_ms: frame.captured_at_ms,
                    force_refresh,
                    manual: !require_wt_focus,
                }) {
                    Ok(()) => {
                        store.update(|s| {
                            s.status_banner = Some(format!(
                                "Uploading {}x{} scoreboard PNG to squadron room...",
                                frame.width, frame.height
                            ));
                        });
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

async fn check_for_updates_once(
    config_store: &ConfigStore,
    store: &StateStore,
    on_repaint: &Arc<dyn Fn() + Send + Sync>,
) {
    let cfg = config_store.load();
    let repo = cfg.updater.github_repo.trim().to_owned();
    if repo.is_empty() {
        return;
    }
    let Some(pubkey) = parse_release_pubkey() else {
        return;
    };
    if let Ok(manifest) = fetch_signed_manifest(&repo, &pubkey).await {
        let writable = resolve_replaceable_binary_path().is_ok_and(|p| is_install_dir_writable(&p));
        let in_battle = store.load().in_battle;
        match evaluate_update(
            CURRENT_VERSION,
            &manifest.version,
            None,
            in_battle,
            writable,
        ) {
            UpdateDecision::ReadyToApply { target_version, .. }
            | UpdateDecision::DeferredUntilHangar { target_version, .. }
            | UpdateDecision::ManualUpdateRequired { target_version, .. } => {
                store.update(|s| s.available_update_version = Some(target_version));
                on_repaint();
            }
            UpdateDecision::UpToDate => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_coordinator(
    config_store: Arc<ConfigStore>,
    config_path: PathBuf,
    backend: OverlayBackend,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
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
            InitialBattleContext::default(),
        )));
    let capture_in_flight = Arc::new(AtomicBool::new(false));
    let update_in_flight = Arc::new(AtomicBool::new(false));
    let mut auth_abort: Option<AbortHandle> = None;

    // Periodic signed update check (on startup + every 6 hours while in hangar).
    if config_store.load().updater.check_on_startup {
        let upd_cfg = config_store.clone();
        let upd_store = store.clone();
        let upd_repaint = on_repaint.clone();
        let mut upd_shutdown = shutdown.clone();
        tokio::spawn(async move {
            check_for_updates_once(&upd_cfg, &upd_store, &upd_repaint).await;
            let mut interval = tokio::time::interval(Duration::from_secs(6 * 3_600));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            interval.tick().await;
            loop {
                tokio::select! {
                    _ = upd_shutdown.changed() => return,
                    _ = interval.tick() => {
                        if !upd_store.load().in_battle {
                            check_for_updates_once(&upd_cfg, &upd_store, &upd_repaint).await;
                        }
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
                // Keep latest battle context so signing in mid-battle seeds the new session immediately.
                {
                    let mut ctx = battle_ctx.lock().await;
                    match &ev {
                        Wt8111Event::BattleStarted { map_generation, started_at_ms }
                        | Wt8111Event::BattleSwitched { map_generation, started_at_ms } => {
                            ctx.map_generation = Some(*map_generation);
                            ctx.started_at_ms = Some(*started_at_ms);
                            ctx.local_map = None;
                        }
                        Wt8111Event::BattleEnded => {
                            *ctx = InitialBattleContext::default();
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
                            s.scout_state = ScoutState::Needed;
                            s.scout_submitted_by = None;
                            s.scout_view = None;
                            s.allies.clear();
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
                            on_repaint.clone(),
                            false,
                            force_refresh,
                        ));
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
                                // Restart session tasks if the configured server URL changed.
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
                    UiAction::ApplyUpdate => {
                        if store.load().in_battle {
                            store.update(|s| {
                                s.status_banner = Some("Wait until hangar to apply update.".to_owned());
                            });
                            on_repaint();
                            continue;
                        }
                        let repo = config_store.load().updater.github_repo.trim().to_owned();
                        if repo.is_empty() {
                            store.update(|s| {
                                s.status_banner = Some("Updater repository not configured.".to_owned());
                            });
                            on_repaint();
                            continue;
                        }
                        let Some(pubkey) = parse_release_pubkey() else {
                            store.update(|s| {
                                s.status_banner = Some("Release public key not configured in this build.".to_owned());
                            });
                            on_repaint();
                            continue;
                        };
                        if update_in_flight
                            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                            .is_err()
                        {
                            continue;
                        }
                        store.update(|s| {
                            s.status_banner = Some("Downloading verified update...".to_owned());
                        });
                        on_repaint();

                        let task_store = store.clone();
                        let task_repaint = on_repaint.clone();
                        let task_flag = update_in_flight.clone();
                        tokio::spawn(async move {
                            match fetch_signed_manifest(&repo, &pubkey).await {
                                Ok(manifest) => {
                                    let target = current_target_key();
                                    if let Some(asset) = manifest.targets.get(target) {
                                        let battle_check_store = task_store.clone();
                                        match download_and_replace_binary(asset, move || {
                                            battle_check_store.load().in_battle
                                        })
                                        .await
                                        {
                                            Ok(()) => {
                                                task_store.update(|s| {
                                                    s.available_update_version = None;
                                                    s.update_required = false;
                                                    s.status_banner = Some(format!(
                                                        "Updated to v{} — restart wtbot-overlay.",
                                                        manifest.version
                                                    ));
                                                });
                                            }
                                            Err(err) => {
                                                task_store.update(|s| {
                                                    s.status_banner = Some(format!("Update failed: {err}"));
                                                });
                                            }
                                        }
                                    } else {
                                        task_store.update(|s| {
                                            s.status_banner = Some(format!("No release asset for {target}."));
                                        });
                                    }
                                }
                                Err(err) => {
                                    task_store.update(|s| {
                                        s.status_banner = Some(format!("Manifest verify failed: {err}"));
                                    });
                                }
                            }
                            task_flag.store(false, Ordering::Release);
                            task_repaint();
                        });
                    }
                    UiAction::ResetLayout => {}
                    UiAction::CloseEditMode => {
                        store.update(|s| s.edit_mode = false);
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

    let config_path = opts.config_path.unwrap_or_else(default_config_path);
    let mut config = match ClientConfig::load_or_default(&config_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("error loading config: {err}");
            return ExitCode::FAILURE;
        }
    };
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

    let resolved_backend = platform::resolve_backend(config.overlay.backend);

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

    // One-shot utility / login subcommands.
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

    let config_store = Arc::new(ConfigStore::new(config));

    let store = Arc::new(StateStore::new(AppSnapshot {
        edit_mode: opts.start_edit_mode,
        ..AppSnapshot::default()
    }));
    let repaint_flag = Arc::new(AtomicBool::new(true));
    let exit_flag = Arc::new(AtomicBool::new(false));
    let on_repaint: Arc<dyn Fn() + Send + Sync> = {
        let flag = repaint_flag.clone();
        Arc::new(move || flag.store(true, Ordering::Release))
    };

    // Ensure Ctrl+C (SIGINT) and SIGTERM exit the Wayland/X11/Win32 GUI host cleanly.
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

    // Spawn local 127.0.0.1:8111 adaptive poller.
    rt.spawn(run_wt8111_poller(
        config_store.clone(),
        store.clone(),
        wt_tx,
        on_repaint.clone(),
        shutdown_rx.clone(),
    ));

    let config_path_display = config_path.display().to_string();

    // Spawn session, room sync, Tab capture, and UI action coordinator.
    rt.spawn(run_coordinator(
        config_store.clone(),
        config_path,
        resolved_backend,
        store.clone(),
        on_repaint.clone(),
        wt_rx,
        action_rx,
        tab_rx,
        shutdown_rx.clone(),
    ));

    // Spawn Hyprland real-time IPC focus watcher so `hide_when_unfocused` hides the overlay
    // immediately when switching to another workspace or window.
    #[cfg(target_os = "linux")]
    if matches!(resolved_backend, OverlayBackend::LinuxWayland) {
        rt.spawn(platform::linux_wayland::run_hyprland_focus_watcher(
            store.clone(),
            on_repaint.clone(),
            shutdown_rx.clone(),
        ));
    }

    // Linux Wayland compositor-friendly signal controls (zero input-group permissions required):
    //   SIGUSR1 -> toggle Alt+O interactive Edit Mode
    //   SIGUSR2 -> trigger manual F9 Tab scoreboard capture
    //   SIGHUP  -> toggle Alt+H overlay visibility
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
                        sig_store.update(|s| s.edit_mode = !s.edit_mode);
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

    // Optional Linux read-only evdev watcher (when opted in via `capture.wayland_evdev_tab`).
    // Keep `tab_tx` alive until shutdown so `tab_rx.recv()` never closes early in `tokio::select!`.
    #[cfg(target_os = "linux")]
    if config_store.load().capture.wayland_evdev_tab {
        platform::linux_evdev::spawn_evdev_watcher(
            config_store.clone(),
            store.clone(),
            on_repaint.clone(),
            exit_flag.clone(),
            tab_tx.clone(),
            action_tx.clone(),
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
            "wtbot-overlay {CURRENT_VERSION} starting (config={}, backend={resolved_backend:?}, capture={:?}, edit_mode={})",
            config_path_display,
            capture::default_capture_backend(resolved_backend),
            opts.start_edit_mode
        );
        if matches!(resolved_backend, OverlayBackend::LinuxWayland)
            && !config_store.load().capture.wayland_evdev_tab
        {
            println!(
                "Wayland controls: SIGUSR1 (Settings), SIGUSR2 (Capture Tab), SIGHUP (Hide/Show), or launch with --edit"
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
            max_duration,
        )
    };

    exit_flag.store(true, Ordering::Release);
    let _ = shutdown_tx.send(true);
    drop(action_tx);
    drop(tab_tx);
    drop(on_repaint);
    rt.shutdown_timeout(Duration::from_secs(2));

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("overlay runtime error: {err}");
            ExitCode::FAILURE
        }
    }
}
