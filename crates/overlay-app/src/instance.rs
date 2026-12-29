//! Single-instance local loopback IPC guards for both the Overlay GUI (`.instance`)
//! and the background War Thunder watcher (`.watcher.instance`).
//!
//! Keeping GUI and Watcher on separate instance files guarantees:
//! - re-launching `wtbot-overlay` opens Settings in the running GUI instead of duplicating it;
//! - duplicate OS login triggers (`systemd --user` + XDG autostart) deduplicate silently via `PING`;
//! - post-update relaunches (`--after-update`) wait for the old instance to tear down rather than
//!   accidentally signalling the dying process and exiting!

use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::BuildHasher as _;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use overlay_core::state::StateStore;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader as AsyncBufReader};
use tokio::net::TcpListener;
use tokio::sync::watch;

const GUI_INSTANCE_FILE_NAME: &str = ".instance";
const WATCHER_INSTANCE_FILE_NAME: &str = ".watcher.instance";

const CMD_OPEN_EDIT: &str = "OPEN_EDIT";
const CMD_TOGGLE_VISIBILITY: &str = "TOGGLE_VISIBILITY";
const CMD_PING: &str = "PING";
const CMD_STOP: &str = "STOP";
const CMD_SHUTDOWN_IF_IDLE: &str = "SHUTDOWN_IF_IDLE";
const CMD_RELAUNCH_UPDATED: &str = "RELAUNCH_UPDATED";

/// Whether a live GUI overlay instance is running, and if it was launched by `--watch-game`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GuiRunningKind {
    NotRunning,
    Manual,
    Managed,
}

/// Which singleton role a local `.instance` file represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstanceKind {
    Gui,
    Watcher,
}

impl InstanceKind {
    const fn file_name(self) -> &'static str {
        match self {
            Self::Gui => GUI_INSTANCE_FILE_NAME,
            Self::Watcher => WATCHER_INSTANCE_FILE_NAME,
        }
    }
}

/// Resolves the per-config instance lock/IPC file path for `kind`.
pub(crate) fn instance_file_path(config_path: &Path, kind: InstanceKind) -> PathBuf {
    let dir = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(std::env::temp_dir, Path::to_path_buf);
    dir.join(kind.file_name())
}

fn generate_token() -> String {
    #[cfg(unix)]
    {
        use std::io::Read as _;
        let mut raw = [0_u8; 16];
        if let Ok(mut f) = fs::File::open("/dev/urandom")
            && f.read_exact(&mut raw).is_ok()
        {
            let mut out = String::with_capacity(32);
            for b in raw {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "{b:02x}");
            }
            return out;
        }
    }
    // Fallback seeded from OS CSPRNG via two independent `RandomState` instances.
    let hi = u128::from(RandomState::new().hash_one(std::process::id()));
    let lo = u128::from(
        RandomState::new().hash_one(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0_u128, |d| d.as_nanos()),
        ),
    );
    format!("{:032x}", (hi << 64) | lo)
}

fn write_private_instance_file(path: &Path, payload: &str) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let _ = fs::create_dir_all(parent);
    let tmp_name = format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("instance"),
        std::process::id()
    );
    let tmp_path = parent.join(tmp_name);
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let Ok(mut file) = opts.open(&tmp_path) else {
        return false;
    };
    if file.write_all(payload.as_bytes()).is_err() || file.sync_all().is_err() {
        let _ = fs::remove_file(&tmp_path);
        return false;
    }
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
    }
    if fs::rename(&tmp_path, path).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return false;
    }
    true
}

fn parse_instance_file(content: &str) -> Option<(u16, String)> {
    let mut parts = content.split_whitespace();
    let port: u16 = parts.next()?.parse().ok()?;
    let token = parts.next()?.to_owned();
    if port == 0 || token.is_empty() {
        return None;
    }
    Some((port, token))
}

fn send_instance_command(config_path: &Path, kind: InstanceKind, cmd: &str) -> Option<String> {
    let path = instance_file_path(config_path, kind);
    let content = fs::read_to_string(&path).ok()?;
    let (port, token) = parse_instance_file(&content)?;

    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(250)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(350)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(350)));
    writeln!(stream, "{cmd} {token}").ok()?;
    let _ = stream.flush();

    let mut line = String::new();
    let mut reader = BufReader::new(std::io::Read::take(stream, 1_024));
    reader.read_line(&mut line).ok()?;
    Some(line.trim().to_owned())
}

/// Attempts to signal an already-running GUI `wtbot-overlay` instance to open its Settings panel.
///
/// Returns `true` when an active GUI instance acknowledged the request, meaning this new
/// process should exit cleanly instead of spawning a duplicate overlay.
pub(crate) fn try_activate_existing(config_path: &Path) -> bool {
    send_instance_command(config_path, InstanceKind::Gui, CMD_OPEN_EDIT)
        .is_some_and(|reply| reply == "OK")
}

/// Checks whether a live instance of `kind` is currently responding without side effects.
pub(crate) fn is_instance_running(config_path: &Path, kind: InstanceKind) -> bool {
    send_instance_command(config_path, kind, CMD_PING)
        .is_some_and(|reply| reply == "OK" || reply.starts_with("OK "))
}

/// Queries whether a live GUI instance is running and whether it was started with
/// `--managed-by-watcher` (so a reloaded watcher can still close an orphaned managed GUI).
pub(crate) fn query_gui_running_kind(config_path: &Path) -> GuiRunningKind {
    match send_instance_command(config_path, InstanceKind::Gui, CMD_PING).as_deref() {
        Some("OK gui managed") => GuiRunningKind::Managed,
        Some(reply) if reply == "OK" || reply.starts_with("OK ") => GuiRunningKind::Manual,
        _ => GuiRunningKind::NotRunning,
    }
}

/// Signals a running GUI instance to toggle overlay visibility (`Alt+H` equivalent).
pub(crate) fn request_toggle_visibility(config_path: &Path) -> bool {
    send_instance_command(config_path, InstanceKind::Gui, CMD_TOGGLE_VISIBILITY)
        .is_some_and(|reply| reply == "OK")
}

/// Signals a running instance (`Gui` or `Watcher`) to exit cleanly.
pub(crate) fn request_stop_instance(config_path: &Path, kind: InstanceKind) -> bool {
    send_instance_command(config_path, kind, CMD_STOP).is_some_and(|reply| reply == "OK")
}

/// Signals a managed GUI instance to close when War Thunder exits (respecting open Settings).
pub(crate) fn request_gui_shutdown_if_idle(config_path: &Path) -> bool {
    send_instance_command(config_path, InstanceKind::Gui, CMD_SHUTDOWN_IF_IDLE)
        .is_some_and(|reply| reply == "OK" || reply == "DEFERRED")
}

/// Signals the running background watcher to reload itself on the newly updated binary.
pub(crate) fn request_watcher_relaunch_updated(config_path: &Path) -> bool {
    send_instance_command(config_path, InstanceKind::Watcher, CMD_RELAUNCH_UPDATED)
        .is_some_and(|reply| reply == "OK")
}

/// Waits briefly after a self-update relaunch (`--after-update`) for the previous instance of
/// `kind` to finish closing its TCP listener and deleting its `.instance` file.
///
/// Never exits the newly updated process even if the previous instance took a moment to tear down.
pub(crate) fn wait_for_previous_instance_exit(
    config_path: &Path,
    kind: InstanceKind,
    max_wait: Duration,
) {
    let deadline = Instant::now() + max_wait;
    while Instant::now() < deadline {
        if !is_instance_running(config_path, kind) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// RAII guard that removes its `.instance` file when the owning process exits.
pub(crate) struct InstanceGuard {
    path: PathBuf,
    expected_token: String,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if let Ok(content) = fs::read_to_string(&self.path)
            && parse_instance_file(&content).is_some_and(|(_, tok)| tok == self.expected_token)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Starts the GUI loopback IPC listener so subsequent launches of `wtbot-overlay` pop open
/// Settings (`edit_mode = true`, `overlay_visible = true`), and the watcher can query or
/// gracefully close an idle auto-launched GUI when War Thunder exits.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn start_gui_instance_server(
    config_path: &Path,
    managed: bool,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    exit_flag: Arc<AtomicBool>,
    pending_idle_close: Arc<AtomicBool>,
    mut shutdown: watch::Receiver<bool>,
) -> Option<InstanceGuard> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.ok()?;
    let port = listener.local_addr().ok()?.port();
    let token = generate_token();
    let path = instance_file_path(config_path, InstanceKind::Gui);
    let role = if managed { "managed" } else { "manual" };

    let payload = format!("{port} {token} gui {role}\n");
    if !write_private_instance_file(&path, &payload) {
        return None;
    }

    let expected_token = token.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { continue };
                    let expected = token.clone();
                    let st = store.clone();
                    let repaint = on_repaint.clone();
                    let exit = exit_flag.clone();
                    let idle_close = pending_idle_close.clone();
                    tokio::spawn(async move {
                        let (reader, mut writer) = stream.into_split();
                        let mut line = String::new();
                        let mut buf = AsyncBufReader::new(tokio::io::AsyncReadExt::take(reader, 1_024));
                        if tokio::time::timeout(Duration::from_millis(300), buf.read_line(&mut line)).await.is_ok() {
                            let mut parts = line.split_whitespace();
                            let cmd = parts.next();
                            let tok = parts.next();
                            if tok != Some(expected.as_str()) {
                                return;
                            }
                            match cmd {
                                Some(CMD_OPEN_EDIT) => {
                                    idle_close.store(false, Ordering::Release);
                                    st.update(|s| {
                                        s.overlay_visible = true;
                                        s.edit_mode = true;
                                    });
                                    repaint();
                                    let _ = writer.write_all(b"OK\n").await;
                                }
                                Some(CMD_TOGGLE_VISIBILITY) => {
                                    st.update(|s| {
                                        s.overlay_visible = !s.overlay_visible;
                                        if !s.overlay_visible {
                                            s.hotkey_recording = false;
                                            s.recording_hotkey_preview = None;
                                            s.recorded_hotkey_chord = None;
                                            s.recorded_hotkey_cancelled = false;
                                        }
                                    });
                                    repaint();
                                    let _ = writer.write_all(b"OK\n").await;
                                }
                                Some(CMD_PING) => {
                                    let reply = if managed {
                                        b"OK gui managed\n".as_slice()
                                    } else {
                                        b"OK gui manual\n".as_slice()
                                    };
                                    let _ = writer.write_all(reply).await;
                                }
                                Some(CMD_STOP) => {
                                    exit.store(true, Ordering::Release);
                                    repaint();
                                    let _ = writer.write_all(b"OK\n").await;
                                }
                                Some(CMD_SHUTDOWN_IF_IDLE) => {
                                    if st.load().edit_mode {
                                        idle_close.store(true, Ordering::Release);
                                        let _ = writer.write_all(b"DEFERRED\n").await;
                                    } else {
                                        exit.store(true, Ordering::Release);
                                        repaint();
                                        let _ = writer.write_all(b"OK\n").await;
                                    }
                                }
                                _ => {}
                            }
                        }
                    });
                }
            }
        }
    });

    Some(InstanceGuard {
        path,
        expected_token,
    })
}

/// Control commands received by the `--watch-game` background watcher over `.watcher.instance`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WatcherCommand {
    Stop,
    RelaunchUpdated,
}

/// Starts the background watcher loopback IPC listener (`.watcher.instance`).
pub(crate) async fn start_watcher_instance_server(
    config_path: &Path,
    cmd_tx: tokio::sync::mpsc::Sender<WatcherCommand>,
    mut shutdown: watch::Receiver<bool>,
) -> Option<InstanceGuard> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.ok()?;
    let port = listener.local_addr().ok()?.port();
    let token = generate_token();
    let path = instance_file_path(config_path, InstanceKind::Watcher);

    let payload = format!("{port} {token} watcher\n");
    if !write_private_instance_file(&path, &payload) {
        return None;
    }

    let expected_token = token.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { continue };
                    let expected = token.clone();
                    let tx = cmd_tx.clone();
                    tokio::spawn(async move {
                        let (reader, mut writer) = stream.into_split();
                        let mut line = String::new();
                        let mut buf = AsyncBufReader::new(tokio::io::AsyncReadExt::take(reader, 1_024));
                        if tokio::time::timeout(Duration::from_millis(300), buf.read_line(&mut line)).await.is_ok() {
                            let mut parts = line.split_whitespace();
                            let cmd = parts.next();
                            let tok = parts.next();
                            if tok != Some(expected.as_str()) {
                                return;
                            }
                            match cmd {
                                Some(CMD_PING) => {
                                    let _ = writer.write_all(b"OK watcher\n").await;
                                }
                                Some(CMD_STOP) => {
                                    let _ = tx.try_send(WatcherCommand::Stop);
                                    let _ = writer.write_all(b"OK\n").await;
                                }
                                Some(CMD_RELAUNCH_UPDATED) => {
                                    let _ = tx.try_send(WatcherCommand::RelaunchUpdated);
                                    let _ = writer.write_all(b"OK\n").await;
                                }
                                _ => {}
                            }
                        }
                    });
                }
            }
        }
    });

    Some(InstanceGuard {
        path,
        expected_token,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_instance_record_with_or_without_role() {
        assert_eq!(
            parse_instance_file("42315 deadbeef\n"),
            Some((42315, "deadbeef".to_owned()))
        );
        assert_eq!(
            parse_instance_file("42315 deadbeef watcher\n"),
            Some((42315, "deadbeef".to_owned()))
        );
        assert!(parse_instance_file("0 deadbeef").is_none());
        assert!(parse_instance_file("notaport token").is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn gui_instance_handoff_and_after_update_wait_are_race_free() {
        let dir = std::env::temp_dir().join(format!(
            "wtbot-overlay-instance-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        let cfg_path = dir.join("config.toml");

        let store = Arc::new(StateStore::default());
        let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let exit_flag = Arc::new(AtomicBool::new(false));
        let pending_idle = Arc::new(AtomicBool::new(false));
        let (tx, rx) = watch::channel(false);

        let guard = start_gui_instance_server(
            &cfg_path,
            true,
            store.clone(),
            repaint,
            exit_flag.clone(),
            pending_idle.clone(),
            rx,
        )
        .await
        .expect("start gui instance server");

        assert!(is_instance_running(&cfg_path, InstanceKind::Gui));
        assert_eq!(query_gui_running_kind(&cfg_path), GuiRunningKind::Managed);
        assert!(!is_instance_running(&cfg_path, InstanceKind::Watcher));

        // TOGGLE_VISIBILITY flips overlay_visible cleanly.
        assert!(store.load().overlay_visible);
        assert!(request_toggle_visibility(&cfg_path));
        assert!(!store.load().overlay_visible);

        // OPEN_EDIT opens edit_mode and makes overlay visible cleanly.
        assert!(try_activate_existing(&cfg_path));
        assert!(store.load().edit_mode);
        assert!(store.load().overlay_visible);

        // SHUTDOWN_IF_IDLE while edit_mode is true defers instead of closing Settings.
        assert!(request_gui_shutdown_if_idle(&cfg_path));
        assert!(pending_idle.load(Ordering::Acquire));
        assert!(!exit_flag.load(Ordering::Acquire));

        // Dropping guard + signalling shutdown simulates old process exiting before relaunch.
        let cfg_clone = cfg_path.clone();
        let waiter = tokio::task::spawn_blocking(move || {
            wait_for_previous_instance_exit(&cfg_clone, InstanceKind::Gui, Duration::from_secs(2));
        });
        tokio::time::sleep(Duration::from_millis(80)).await;
        drop(guard);
        let _ = tx.send(true);
        waiter.await.expect("waiter finished");
        assert!(!is_instance_running(&cfg_path, InstanceKind::Gui));

        // Also verify separate watcher instance server handles PING, RELAUNCH_UPDATED, and STOP
        // independently of GUI `.instance`.
        let (w_tx, mut w_rx) = tokio::sync::mpsc::channel(4);
        let (w_shut_tx, w_shut_rx) = watch::channel(false);
        let w_guard = start_watcher_instance_server(&cfg_path, w_tx, w_shut_rx)
            .await
            .expect("start watcher server");
        assert!(is_instance_running(&cfg_path, InstanceKind::Watcher));
        assert!(!is_instance_running(&cfg_path, InstanceKind::Gui));
        assert!(request_watcher_relaunch_updated(&cfg_path));
        assert_eq!(w_rx.recv().await, Some(WatcherCommand::RelaunchUpdated));
        assert!(request_stop_instance(&cfg_path, InstanceKind::Watcher));
        assert_eq!(w_rx.recv().await, Some(WatcherCommand::Stop));
        drop(w_guard);
        let _ = w_shut_tx.send(true);

        let _ = fs::remove_dir_all(&dir);
    }
}
