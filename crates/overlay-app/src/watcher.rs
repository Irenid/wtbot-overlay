//! Lightweight zero-GPU background War Thunder watcher (`--watch-game`).
//!
//! Runs silently at OS login (consuming ~0% GPU and negligible CPU/RAM), watches for ANY
//! War Thunder client (Steam native, Proton, Gamescope, Gaijin Launcher, Lutris/Wine, Flatpak,
//! Windows Steam/Standalone/Dev via process scan + `127.0.0.1:{8111,9222,10333}`), spawns the
//! overlay GUI the moment War Thunder launches, optionally closes the GUI back to 0% VRAM once
//! War Thunder exits, and keeps the overlay up to date automatically between sessions.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use overlay_core::config::ClientConfig;
use overlay_net::updater::{
    CURRENT_VERSION, DEFAULT_RELEASE_PUBKEY_HEX, UpdateDecision, download_and_replace_binary,
    evaluate_update, fetch_signed_manifest, is_install_dir_writable, parse_ed25519_pubkey_hex,
    resolve_replaceable_binary_path,
};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch};

use crate::instance::{self, GuiRunningKind, InstanceKind, WatcherCommand};
use crate::platform::wt_detect;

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
                    if auto_close_with_game && gui_running {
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
) -> Result<Child, String> {
    let mut cmd = Command::new(exe_path);
    cmd.arg("--managed-by-watcher");
    if let Some(cfg) = custom_config_path {
        cmd.arg("--config").arg(cfg);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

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

async fn check_and_apply_watcher_update(cfg: &ClientConfig) -> Option<PathBuf> {
    if !cfg.updater.auto_apply_in_hangar {
        return None;
    }
    let repo = cfg.updater.github_repo.trim();
    if repo.is_empty() {
        return None;
    }
    let pubkey = parse_release_pubkey()?;
    let manifest = fetch_signed_manifest(repo, &pubkey).await.ok()?;
    let exe_path = resolve_replaceable_binary_path().ok()?;
    let writable = is_install_dir_writable(&exe_path);
    match evaluate_update(CURRENT_VERSION, &manifest.version, None, false, writable) {
        UpdateDecision::ReadyToApply { target_version, .. } => {
            let target = overlay_net::updater::current_target_key();
            let asset = manifest.targets.get(target)?;
            match download_and_replace_binary(asset, || false).await {
                Ok(replaced) => {
                    println!(
                        "[watcher] auto-updated to v{target_version} while idle — reloading watcher"
                    );
                    Some(replaced)
                }
                Err(err) => {
                    eprintln!("[watcher] background update failed: {err}");
                    None
                }
            }
        }
        _ => None,
    }
}

/// Runs the dormant War Thunder watcher until stopped or updated.
///
/// Returns `Ok(Some(exe_path))` when the watcher must relaunch itself on a newly replaced binary
/// (after `.watcher.instance` has been completely torn down by the caller).
pub(crate) async fn run_game_watcher(
    config_path: PathBuf,
    custom_config_path: Option<PathBuf>,
    after_update: bool,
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
    let mut startup_retry_count: u8 = 0;

    let relaunch_path: Option<PathBuf> = loop {
        if let Some(limit) = max_duration
            && started.elapsed() >= limit
        {
            break None;
        }

        // Check incoming watcher IPC commands non-blockingly first.
        if let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                WatcherCommand::Stop => {
                    let _ = shutdown_tx.send(true);
                    drop(instance_guard);
                    return Ok(None);
                }
                WatcherCommand::RelaunchUpdated => {
                    let path = resolve_replaceable_binary_path().ok();
                    let _ = shutdown_tx.send(true);
                    drop(instance_guard);
                    return Ok(path);
                }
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

        let cfg = ClientConfig::load_or_default(&config_path).unwrap_or_default();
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

        let now = Instant::now();
        match sm.tick(
            wt.running,
            effective_gui_kind,
            cfg.startup.auto_close_with_game,
            now,
        ) {
            WatcherAction::SpawnGui => {
                if let Ok(exe) = resolve_replaceable_binary_path() {
                    match spawn_gui_child(&exe, custom_config_path.as_deref(), wt.pid) {
                        Ok(spawned) => {
                            println!(
                                "[watcher] War Thunder detected (pid={:?}, via_8111={}) — launched overlay",
                                wt.pid, wt.via_8111
                            );
                            child = Some(spawned);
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

        // Silent idle auto-update while War Thunder & GUI are both closed so the next
        // game launch immediately runs the newest signed version.
        if !wt.running && !external_gui_running && cfg.updater.check_on_startup {
            let interval =
                Duration::from_secs(cfg.updater.check_interval_minutes.clamp(5, 1_440) * 60);
            let due = match last_update_check {
                None => true,
                Some(t) => {
                    let retry_wait = if startup_retry_count == 1 {
                        Duration::from_secs(45)
                    } else {
                        interval
                    };
                    t.elapsed() >= retry_wait
                }
            };
            if due {
                last_update_check = Some(Instant::now());
                if let Some(updated_exe) = check_and_apply_watcher_update(&cfg).await {
                    break Some(updated_exe);
                }
                startup_retry_count = startup_retry_count.saturating_add(1);
            }
        }

        let sleep_dur = if wt.running || child.is_some() {
            ACTIVE_POLL_INTERVAL
        } else {
            IDLE_POLL_INTERVAL
        };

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
    };

    let _ = shutdown_tx.send(true);
    drop(instance_guard);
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
    fn watcher_detects_post_update_handoff_exit_code() {
        let mut sm = WatcherStateMachine::default();
        assert!(sm.on_child_exited(Some(i32::from(EXIT_CODE_RELAUNCH_UPDATED)), Instant::now()));
    }
}
