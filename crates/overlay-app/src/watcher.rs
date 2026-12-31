//! Lightweight zero-GPU background War Thunder watcher (`--watch-game`).
//!
//! Runs silently at OS login (consuming ~0% GPU and negligible CPU/RAM), watches for ANY
//! War Thunder client (Steam native, Proton, Gamescope, Gaijin Launcher, Lutris/Wine, Flatpak,
//! Windows Steam/Standalone/Dev via process scan + `127.0.0.1:{8111,9222,10333}`), spawns the
//! overlay GUI the moment War Thunder launches, optionally closes the GUI back to 0% VRAM once
//! War Thunder exits, and keeps the overlay up to date automatically between sessions.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use overlay_core::config::ClientConfig;
use overlay_core::storage::{
    ConfigPaths, LocalConfig, MAX_CONFIG_FILE_BYTES, UpdaterPolicySettings, read_bounded_file,
    strip_jsonc,
};
use overlay_net::updater::{
    CURRENT_VERSION, DEFAULT_RELEASE_PUBKEY_HEX, UpdateDecision, download_and_replace_binary,
    evaluate_update, fetch_signed_manifest, is_flatpak_sandbox, is_install_dir_writable,
    is_updater_disabled_by_env, parse_ed25519_pubkey_hex, resolve_replaceable_binary_path,
};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, watch};

use crate::instance::{self, GuiRunningKind, InstanceKind, WatcherCommand};
use crate::platform::wt_detect;
use crate::relaunch;

/// Special exit code returned by a watcher-managed GUI child after it replaces the executable
/// on disk so the watcher upgrades itself onto the new binary and respawns the updated GUI.
pub(crate) const EXIT_CODE_RELAUNCH_UPDATED: u8 = 42;

const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(1_500);
const ACTIVE_POLL_INTERVAL: Duration = Duration::from_secs(2);
const GAME_EXIT_DEBOUNCE: Duration = Duration::from_secs(6);
const CLOSE_RETRY_INTERVAL: Duration = Duration::from_secs(5);
const CRASH_RETRY_BACKOFF: Duration = Duration::from_secs(5);
const MAX_CRASH_RESTARTS_PER_SESSION: u8 = 3;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Pure state machine driving watcher transitions (exhaustively unit-tested offline).
#[derive(Debug, Default)]
struct WatcherStateMachine {
    wt_seen_running: bool,
    wt_absent_since: Option<Instant>,
    last_close_sent_at: Option<Instant>,
    user_closed_for_session: bool,
    crash_restarts: u8,
    last_crash_at: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatcherAction {
    None,
    SpawnGui,
    CloseIdleGui,
}

impl WatcherStateMachine {
    fn on_child_exited(&mut self, exit_code: Option<i32>, now: Instant) -> bool {
        if exit_code == Some(i32::from(EXIT_CODE_RELAUNCH_UPDATED)) {
            return true;
        }
        if exit_code == Some(0) {
            // User explicitly closed the overlay GUI while War Thunder is still running:
            // do not respawn until the next War Thunder launch.
            if self.wt_seen_running {
                self.user_closed_for_session = true;
            }
        } else {
            self.crash_restarts = self.crash_restarts.saturating_add(1);
            self.last_crash_at = Some(now);
        }
        false
    }

    fn tick(
        &mut self,
        wt_running: bool,
        gui_kind: GuiRunningKind,
        auto_close_with_game: bool,
        now: Instant,
    ) -> WatcherAction {
        let gui_running = gui_kind != GuiRunningKind::NotRunning;
        let gui_is_managed = gui_kind == GuiRunningKind::Managed;
        if wt_running {
            self.wt_seen_running = true;
            self.wt_absent_since = None;
            self.last_close_sent_at = None;

            if !gui_running && !self.user_closed_for_session {
                let crash_ok = self.crash_restarts <= MAX_CRASH_RESTARTS_PER_SESSION
                    && self
                        .last_crash_at
                        .is_none_or(|t| now.saturating_duration_since(t) >= CRASH_RETRY_BACKOFF);
                if crash_ok {
                    return WatcherAction::SpawnGui;
                }
            }
            WatcherAction::None
        } else {
            if !gui_running {
                self.last_close_sent_at = None;
            }
            // Track absence either after a live War Thunder session OR when an orphaned
            // `--managed-by-watcher` GUI survived a watcher reload (`--after-update`).
            let should_debounce =
                self.wt_seen_running || (auto_close_with_game && gui_running && gui_is_managed);
            if should_debounce {
                let absent_since = *self.wt_absent_since.get_or_insert(now);
                if now.saturating_duration_since(absent_since) >= GAME_EXIT_DEBOUNCE {
                    self.wt_seen_running = false;
                    self.user_closed_for_session = false;
                    self.crash_restarts = 0;
                    self.last_crash_at = None;
                    if auto_close_with_game && gui_running && gui_is_managed {
                        let due = self.last_close_sent_at.is_none_or(|t| {
                            now.saturating_duration_since(t) >= CLOSE_RETRY_INTERVAL
                        });
                        if due {
                            self.last_close_sent_at = Some(now);
                            return WatcherAction::CloseIdleGui;
                        }
                    } else {
                        self.wt_absent_since = None;
                    }
                }
            } else {
                self.wt_absent_since = None;
            }
            WatcherAction::None
        }
    }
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

fn spawn_gui_child(
    exe_path: &Path,
    custom_config_path: Option<&Path>,
    wt_pid: Option<u32>,
    after_update: bool,
    disable_updater: bool,
) -> Result<Child, String> {
    let mut cmd = Command::new(exe_path);
    cmd.arg("--managed-by-watcher");
    if after_update {
        cmd.arg("--after-update");
    }
    if disable_updater {
        cmd.arg("--disable-updater");
    }
    if let Some(cfg) = custom_config_path {
        cmd.arg("--config").arg(cfg);
    }
    cmd.stdin(Stdio::null());
    #[cfg(unix)]
    {
        // Preserve stdout/stderr when running under systemd journald (or redirected to a log file)
        // so GUI crashes, wgpu errors, and capture diagnostics remain inspectable via journalctl.
        if std::env::var_os("JOURNAL_STREAM").is_some()
            || !std::io::IsTerminal::is_terminal(&std::io::stderr())
        {
            cmd.stdout(Stdio::inherit()).stderr(Stdio::inherit());
        } else {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    #[cfg(not(unix))]
    {
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
    }

    #[cfg(target_os = "linux")]
    {
        for (k, v) in wt_detect::discover_linux_display_env(wt_pid) {
            cmd.env(k, v);
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = wt_pid;

    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    cmd.spawn()
        .map_err(|err| format!("failed to launch wtbot-overlay GUI child: {err}"))
}

enum WatcherUpdateOutcome {
    Updated(PathBuf),
    CheckedNoUpdate,
    Failed,
}

async fn check_and_apply_watcher_update(
    cfg: ClientConfig,
    wt_active: Arc<AtomicBool>,
) -> WatcherUpdateOutcome {
    if !cfg!(feature = "self-updater")
        || is_updater_disabled_by_env()
        || is_flatpak_sandbox()
        || !cfg.privacy_notice_accepted()
        || !cfg.effective_update_policy().allows_auto_install()
    {
        return WatcherUpdateOutcome::CheckedNoUpdate;
    }
    let repo = cfg.updater.github_repo.trim();
    if repo.is_empty() {
        return WatcherUpdateOutcome::CheckedNoUpdate;
    }
    let Some(pubkey) = parse_release_pubkey() else {
        return WatcherUpdateOutcome::CheckedNoUpdate;
    };
    let Ok(manifest) = fetch_signed_manifest(repo, &pubkey).await else {
        return WatcherUpdateOutcome::Failed;
    };
    let Ok(exe_path) = resolve_replaceable_binary_path() else {
        return WatcherUpdateOutcome::CheckedNoUpdate;
    };
    let writable = is_install_dir_writable(&exe_path);
    match evaluate_update(CURRENT_VERSION, &manifest.version, None, false, writable) {
        UpdateDecision::ReadyToApply { target_version, .. } => {
            let target = overlay_net::updater::current_target_key();
            let Some(asset) = manifest.targets.get(target) else {
                return WatcherUpdateOutcome::CheckedNoUpdate;
            };
            // Final pre-download and pre-swap guard: abort if War Thunder launched while fetching.
            if wt_active.load(Ordering::Acquire) {
                return WatcherUpdateOutcome::CheckedNoUpdate;
            }
            let wt_guard = wt_active.clone();
            match download_and_replace_binary(asset, move || wt_guard.load(Ordering::Acquire)).await
            {
                Ok(replaced) => {
                    println!(
                        "[watcher] auto-updated to v{target_version} while idle — reloading watcher"
                    );
                    WatcherUpdateOutcome::Updated(replaced)
                }
                Err(err) => {
                    eprintln!("[watcher] background update failed: {err}");
                    WatcherUpdateOutcome::Failed
                }
            }
        }
        _ => WatcherUpdateOutcome::CheckedNoUpdate,
    }
}

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct WatcherSettingsSlice {
    updater_policy: UpdaterPolicySettings,
}

async fn load_config_cached(
    config_path: &Path,
    cached_mtime: &mut Option<(Option<SystemTime>, Option<SystemTime>)>,
    cached_cfg: &mut ClientConfig,
) -> ClientConfig {
    let paths = ConfigPaths::from_config_path(config_path);
    let prev_mtime = *cached_mtime;
    let reloaded = tokio::task::spawn_blocking(move || {
        let local_mt = std::fs::metadata(&paths.local_json)
            .ok()
            .and_then(|m| m.modified().ok());
        let settings_mt = std::fs::metadata(&paths.settings_json)
            .ok()
            .and_then(|m| m.modified().ok())
            .or_else(|| {
                std::fs::metadata(&paths.legacy_config_toml)
                    .ok()
                    .and_then(|m| m.modified().ok())
            });
        let cur_key = (local_mt, settings_mt);
        if prev_mtime.is_some_and(|prev| prev == cur_key) {
            return None;
        }
        let mut cfg = ClientConfig::default();
        if paths.local_json.exists() || paths.settings_json.exists() {
            let local = LocalConfig::load_for_watcher(&paths);
            local.apply_to_runtime(&mut cfg);
            if paths.settings_json.exists()
                && let Ok(bytes) = read_bounded_file(&paths.settings_json, MAX_CONFIG_FILE_BYTES)
                && let Ok(raw) = String::from_utf8(bytes)
                && let Ok(clean) = strip_jsonc(&raw)
                && let Ok(mut slice) = serde_json::from_str::<WatcherSettingsSlice>(&clean)
            {
                slice.updater_policy.clamp();
                cfg.updater.check_on_startup = slice.updater_policy.check_on_startup;
                cfg.updater.check_interval_minutes = slice.updater_policy.check_interval_minutes;
                cfg.updater.auto_apply_in_hangar = slice.updater_policy.auto_apply_in_hangar;
            }
        } else if paths.legacy_config_toml.exists() {
            cfg = ClientConfig::load_or_default(&paths.legacy_config_toml).unwrap_or_default();
        }
        cfg.clamp();
        Some((cur_key, cfg))
    })
    .await
    .ok()
    .flatten();
    if let Some((mtime, cfg)) = reloaded {
        *cached_mtime = Some(mtime);
        *cached_cfg = cfg;
    }
    cached_cfg.clone()
}

/// Runs the dormant War Thunder watcher until stopped or updated.
///
/// Returns `Ok(Some(exe_path))` when the watcher must relaunch itself on a newly replaced binary
/// (after `.watcher.instance` has been completely torn down by the caller).
pub(crate) async fn run_game_watcher(
    config_path: PathBuf,
    custom_config_path: Option<PathBuf>,
    after_update: bool,
    disable_updater: bool,
    max_duration: Option<Duration>,
) -> Result<Option<PathBuf>, String> {
    if after_update {
        let cfg_clone = config_path.clone();
        let _ = tokio::task::spawn_blocking(move || {
            instance::wait_for_previous_instance_exit(
                &cfg_clone,
                InstanceKind::Watcher,
                Duration::from_secs(4),
            );
        })
        .await;
    } else if instance::is_instance_running(&config_path, InstanceKind::Watcher) {
        // Another watcher is already active (e.g. both systemd user service & XDG autostart fired).
        return Ok(None);
    }

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<WatcherCommand>(8);
    let instance_guard =
        instance::start_watcher_instance_server(&config_path, cmd_tx, shutdown_rx.clone()).await;

    println!(
        "wtbot-overlay {CURRENT_VERSION} game watcher active (config={})",
        config_path.display()
    );

    let started = Instant::now();
    let mut sm = WatcherStateMachine::default();
    let mut child: Option<Child> = None;
    let mut last_update_check: Option<Instant> = None;
    let mut last_update_failed = false;
    let wt_active_flag = Arc::new(AtomicBool::new(false));
    let mut update_rx: Option<oneshot::Receiver<WatcherUpdateOutcome>> = None;
    let mut cached_cfg_mtime: Option<(Option<SystemTime>, Option<SystemTime>)> = None;
    let mut cached_cfg = ClientConfig::default();

    // When the watcher just reloaded after an in-app GUI update, wait briefly for the old GUI
    // instance lock to tear down and immediately reopen the updated GUI in its previous mode.
    if after_update && relaunch::has_fresh_gui_resume(&config_path) {
        let cfg_clone = config_path.clone();
        let _ = tokio::task::spawn_blocking(move || {
            instance::wait_for_previous_instance_exit(
                &cfg_clone,
                InstanceKind::Gui,
                Duration::from_secs(4),
            );
        })
        .await;
        if let Ok(exe) = resolve_replaceable_binary_path() {
            let cfg_now =
                load_config_cached(&config_path, &mut cached_cfg_mtime, &mut cached_cfg).await;
            let wt =
                wt_detect::detect_war_thunder_running(&cfg_now.war_thunder.local_api_url).await;
            match spawn_gui_child(
                &exe,
                custom_config_path.as_deref(),
                wt.pid,
                true,
                disable_updater,
            ) {
                Ok(spawned) => {
                    println!("[watcher] reopened updated overlay GUI in previous mode");
                    child = Some(spawned);
                    wt_active_flag.store(true, Ordering::Release);
                }
                Err(err) => {
                    eprintln!("[watcher] failed to reopen updated overlay GUI: {err}");
                }
            }
        }
    }

    #[cfg(unix)]
    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();

    let relaunch_path: Option<PathBuf> = loop {
        if let Some(limit) = max_duration
            && started.elapsed() >= limit
        {
            break None;
        }

        // Check completed non-blocking background update task first.
        if let Some(rx) = update_rx.as_mut() {
            match rx.try_recv() {
                Ok(WatcherUpdateOutcome::Updated(updated_exe)) => break Some(updated_exe),
                Ok(WatcherUpdateOutcome::CheckedNoUpdate) => {
                    last_update_failed = false;
                    update_rx = None;
                }
                Ok(WatcherUpdateOutcome::Failed) | Err(oneshot::error::TryRecvError::Closed) => {
                    last_update_failed = true;
                    update_rx = None;
                }
                Err(oneshot::error::TryRecvError::Empty) => {}
            }
        }

        // Check incoming watcher IPC commands non-blockingly first.
        if let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                WatcherCommand::Stop => break None,
                WatcherCommand::RelaunchUpdated => break resolve_replaceable_binary_path().ok(),
            }
        }

        // Check if our managed GUI child exited.
        if let Some(c) = child.as_mut()
            && let Ok(Some(status)) = c.try_wait()
        {
            child = None;
            if sm.on_child_exited(status.code(), Instant::now()) {
                break resolve_replaceable_binary_path().ok();
            }
        }

        let cfg = load_config_cached(&config_path, &mut cached_cfg_mtime, &mut cached_cfg).await;
        let wt = wt_detect::detect_war_thunder_running(&cfg.war_thunder.local_api_url).await;
        let gui_kind = {
            let cfg_clone = config_path.clone();
            tokio::task::spawn_blocking(move || instance::query_gui_running_kind(&cfg_clone))
                .await
                .unwrap_or(instance::GuiRunningKind::NotRunning)
        };
        let effective_gui_kind = if child.is_some() {
            GuiRunningKind::Managed
        } else {
            gui_kind
        };
        let external_gui_running = effective_gui_kind != GuiRunningKind::NotRunning;
        wt_active_flag.store(wt.running || external_gui_running, Ordering::Release);

        let now = Instant::now();
        match sm.tick(
            wt.running,
            effective_gui_kind,
            cfg.startup.auto_close_with_game,
            now,
        ) {
            WatcherAction::SpawnGui => {
                if let Ok(exe) = resolve_replaceable_binary_path() {
                    match spawn_gui_child(
                        &exe,
                        custom_config_path.as_deref(),
                        wt.pid,
                        false,
                        disable_updater,
                    ) {
                        Ok(spawned) => {
                            println!(
                                "[watcher] War Thunder detected (pid={:?}, via_8111={}) — launched overlay",
                                wt.pid, wt.via_8111
                            );
                            child = Some(spawned);
                            wt_active_flag.store(true, Ordering::Release);
                        }
                        Err(err) => {
                            eprintln!("[watcher] {err}");
                        }
                    }
                }
            }
            WatcherAction::CloseIdleGui => {
                let cfg_clone = config_path.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    instance::request_gui_shutdown_if_idle(&cfg_clone)
                })
                .await;
            }
            WatcherAction::None => {}
        }

        // Silent non-blocking idle auto-update while War Thunder & GUI are both closed so the
        // next game launch immediately runs the newest signed version without blocking detection.
        if update_rx.is_none()
            && !disable_updater
            && !wt.running
            && !external_gui_running
            && cfg!(feature = "self-updater")
            && !is_updater_disabled_by_env()
            && !is_flatpak_sandbox()
            && cfg.privacy_notice_accepted()
            && cfg.effective_update_policy().allows_auto_install()
        {
            let interval =
                Duration::from_secs(cfg.updater.check_interval_minutes.clamp(5, 1_440) * 60);
            let due = match last_update_check {
                None => true,
                Some(t) => {
                    let wait = if last_update_failed {
                        Duration::from_secs(45)
                    } else {
                        interval
                    };
                    t.elapsed() >= wait
                }
            };
            if due {
                last_update_check = Some(Instant::now());
                last_update_failed = false;
                let (tx, rx) = oneshot::channel();
                let cfg_bg = cfg.clone();
                let active_bg = wt_active_flag.clone();
                tokio::spawn(async move {
                    let _ = tx.send(check_and_apply_watcher_update(cfg_bg, active_bg).await);
                });
                update_rx = Some(rx);
            }
        }

        let sleep_dur = if wt.running || child.is_some() {
            ACTIVE_POLL_INTERVAL
        } else {
            IDLE_POLL_INTERVAL
        };

        #[cfg(unix)]
        {
            tokio::select! {
                () = tokio::time::sleep(sleep_dur) => {}
                _ = tokio::signal::ctrl_c() => break None,
                () = async {
                    if let Some(s) = sigterm.as_mut() {
                        s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => break None,
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(WatcherCommand::RelaunchUpdated) => {
                            break resolve_replaceable_binary_path().ok();
                        }
                        Some(WatcherCommand::Stop) | None => break None,
                    }
                }
            }
        }
        #[cfg(not(unix))]
        {
            tokio::select! {
                () = tokio::time::sleep(sleep_dur) => {}
                _ = tokio::signal::ctrl_c() => break None,
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(WatcherCommand::RelaunchUpdated) => {
                            break resolve_replaceable_binary_path().ok();
                        }
                        Some(WatcherCommand::Stop) | None => break None,
                    }
                }
            }
        }
    };

    let _ = shutdown_tx.send(true);
    drop(instance_guard);
    // Reap any managed GUI child BEFORE Unix `exec()` replaces this process image (which preserves
    // the watcher PID and parent-child kernel link while losing the userspace `Child` handle).
    if let Some(mut c) = child.take() {
        if relaunch_path.is_some() {
            let _ = tokio::time::timeout(Duration::from_secs(5), c.wait()).await;
        } else {
            let _ = c.try_wait();
        }
    }
    Ok(relaunch_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watcher_spawns_on_game_start_and_debounces_exit_before_closing_gui() {
        let mut sm = WatcherStateMachine::default();
        let t0 = Instant::now();

        // Idle with no game: nothing to do.
        assert_eq!(
            sm.tick(false, GuiRunningKind::NotRunning, true, t0),
            WatcherAction::None
        );

        // War Thunder starts: launch GUI immediately.
        assert_eq!(
            sm.tick(
                true,
                GuiRunningKind::NotRunning,
                true,
                t0 + Duration::from_secs(1)
            ),
            WatcherAction::SpawnGui
        );

        // While GUI is running and WT is running: stay steady.
        assert_eq!(
            sm.tick(
                true,
                GuiRunningKind::Managed,
                true,
                t0 + Duration::from_secs(3)
            ),
            WatcherAction::None
        );

        // Brief 2 s drop (e.g. launcher handoff): do NOT close GUI yet.
        assert_eq!(
            sm.tick(
                false,
                GuiRunningKind::Managed,
                true,
                t0 + Duration::from_secs(5)
            ),
            WatcherAction::None
        );
        assert_eq!(
            sm.tick(
                false,
                GuiRunningKind::Managed,
                true,
                t0 + Duration::from_secs(8)
            ),
            WatcherAction::None
        );

        // After full debounce (>= 6 s absent): close idle GUI cleanly.
        assert_eq!(
            sm.tick(
                false,
                GuiRunningKind::Managed,
                true,
                t0 + Duration::from_secs(12)
            ),
            WatcherAction::CloseIdleGui
        );

        // Next War Thunder session launches GUI again.
        assert_eq!(
            sm.tick(
                true,
                GuiRunningKind::NotRunning,
                true,
                t0 + Duration::from_secs(20)
            ),
            WatcherAction::SpawnGui
        );
    }

    #[test]
    fn watcher_respects_manual_user_exit_until_next_game_session() {
        let mut sm = WatcherStateMachine::default();
        let t0 = Instant::now();

        assert_eq!(
            sm.tick(true, GuiRunningKind::NotRunning, true, t0),
            WatcherAction::SpawnGui
        );
        assert!(!sm.on_child_exited(Some(0), t0 + Duration::from_secs(5)));

        // Still same WT session -> do not annoyingly respawn after user closed GUI.
        assert_eq!(
            sm.tick(
                true,
                GuiRunningKind::NotRunning,
                true,
                t0 + Duration::from_secs(10)
            ),
            WatcherAction::None
        );

        // WT exits for > 6 s, then starts a new session -> respawns automatically!
        assert_eq!(
            sm.tick(
                false,
                GuiRunningKind::NotRunning,
                true,
                t0 + Duration::from_secs(20)
            ),
            WatcherAction::None
        );
        assert_eq!(
            sm.tick(
                false,
                GuiRunningKind::NotRunning,
                true,
                t0 + Duration::from_secs(27)
            ),
            WatcherAction::None
        );
        assert_eq!(
            sm.tick(
                true,
                GuiRunningKind::NotRunning,
                true,
                t0 + Duration::from_secs(30)
            ),
            WatcherAction::SpawnGui
        );
    }

    #[test]
    fn watcher_closes_orphaned_managed_gui_after_watcher_restart_and_retries() {
        // Fresh WatcherStateMachine (simulates watcher relaunched with `--after-update`
        // while an orphaned `--managed-by-watcher` GUI remained open after WT closed).
        let mut sm = WatcherStateMachine::default();
        let t0 = Instant::now();

        assert_eq!(
            sm.tick(false, GuiRunningKind::Managed, true, t0),
            WatcherAction::None
        );
        assert_eq!(
            sm.tick(
                false,
                GuiRunningKind::Managed,
                true,
                t0 + Duration::from_secs(5)
            ),
            WatcherAction::None
        );
        assert_eq!(
            sm.tick(
                false,
                GuiRunningKind::Managed,
                true,
                t0 + Duration::from_secs(7)
            ),
            WatcherAction::CloseIdleGui
        );

        // If GUI was still open (e.g. deferred or IPC hiccup), wait 5 s then retry.
        assert_eq!(
            sm.tick(
                false,
                GuiRunningKind::Managed,
                true,
                t0 + Duration::from_secs(10)
            ),
            WatcherAction::None
        );
        assert_eq!(
            sm.tick(
                false,
                GuiRunningKind::Managed,
                true,
                t0 + Duration::from_secs(13)
            ),
            WatcherAction::CloseIdleGui
        );

        // Once GUI exits, stop sending close commands.
        assert_eq!(
            sm.tick(
                false,
                GuiRunningKind::NotRunning,
                true,
                t0 + Duration::from_secs(15)
            ),
            WatcherAction::None
        );
    }

    #[test]
    fn watcher_does_not_close_manual_gui_when_game_never_ran() {
        let mut sm = WatcherStateMachine::default();
        let t0 = Instant::now();

        assert_eq!(
            sm.tick(false, GuiRunningKind::Manual, true, t0),
            WatcherAction::None
        );
        assert_eq!(
            sm.tick(
                false,
                GuiRunningKind::Manual,
                true,
                t0 + Duration::from_secs(30)
            ),
            WatcherAction::None
        );
    }

    #[test]
    fn watcher_does_not_close_manual_gui_after_game_exits() {
        let mut sm = WatcherStateMachine::default();
        let t0 = Instant::now();

        // Game runs alongside a manually opened GUI (e.g. user editing HUD Studio).
        assert_eq!(
            sm.tick(true, GuiRunningKind::Manual, true, t0),
            WatcherAction::None
        );
        // Game exits and stays closed past GAME_EXIT_DEBOUNCE: manual GUI must NOT be closed.
        assert_eq!(
            sm.tick(
                false,
                GuiRunningKind::Manual,
                true,
                t0 + Duration::from_secs(1)
            ),
            WatcherAction::None
        );
        assert_eq!(
            sm.tick(
                false,
                GuiRunningKind::Manual,
                true,
                t0 + Duration::from_secs(30)
            ),
            WatcherAction::None
        );
    }

    #[test]
    fn watcher_detects_post_update_handoff_exit_code() {
        let mut sm = WatcherStateMachine::default();
        assert!(sm.on_child_exited(Some(i32::from(EXIT_CODE_RELAUNCH_UPDATED)), Instant::now()));
    }
}
