//! Single-instance local IPC guard so re-launching `wtbot-overlay` opens Settings
//! in the already-running instance instead of spawning a duplicate overlay.

use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use overlay_core::state::StateStore;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader as AsyncBufReader};
use tokio::net::TcpListener;
use tokio::sync::watch;

const INSTANCE_FILE_NAME: &str = ".instance";
const CMD_OPEN_EDIT: &str = "OPEN_EDIT";

/// Resolves the per-config instance lock/IPC file path.
pub(crate) fn instance_file_path(config_path: &Path) -> PathBuf {
    let dir = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(std::env::temp_dir, Path::to_path_buf);
    dir.join(INSTANCE_FILE_NAME)
}

fn generate_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());
    let pid = u128::from(std::process::id());
    format!("{:032x}", nanos ^ (pid.wrapping_mul(0x9e37_79b9_7f4a_7c15)))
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

/// Attempts to signal an already-running `wtbot-overlay` instance to open its Settings panel.
///
/// Returns `true` when an active instance acknowledged the request, meaning this new
/// process should exit cleanly instead of spawning a duplicate overlay.
pub(crate) fn try_activate_existing(config_path: &Path) -> bool {
    let path = instance_file_path(config_path);
    let Ok(content) = fs::read_to_string(&path) else {
        return false;
    };
    let Some((port, token)) = parse_instance_file(&content) else {
        return false;
    };

    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(250)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
    if writeln!(stream, "{CMD_OPEN_EDIT} {token}").is_err() {
        return false;
    }
    let _ = stream.flush();

    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    reader.read_line(&mut line).is_ok() && line.trim() == "OK"
}

/// RAII guard that removes `.instance` when the primary overlay process exits.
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

/// Starts a loopback IPC listener so subsequent launches of `wtbot-overlay` pop open
/// Settings (`edit_mode = true`, `overlay_visible = true`) in this running instance.
pub(crate) async fn start_instance_server(
    config_path: &Path,
    store: Arc<StateStore>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    mut shutdown: watch::Receiver<bool>,
) -> Option<InstanceGuard> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.ok()?;
    let port = listener.local_addr().ok()?.port();
    let token = generate_token();
    let path = instance_file_path(config_path);

    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let payload = format!("{port} {token}\n");
    if fs::write(&path, payload).is_err() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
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
                    tokio::spawn(async move {
                        let (reader, mut writer) = stream.into_split();
                        let mut line = String::new();
                        let mut buf = AsyncBufReader::new(reader);
                        if tokio::time::timeout(Duration::from_millis(300), buf.read_line(&mut line)).await.is_ok() {
                            let mut parts = line.split_whitespace();
                            if parts.next() == Some(CMD_OPEN_EDIT) && parts.next() == Some(expected.as_str()) {
                                st.update(|s| {
                                    s.overlay_visible = true;
                                    s.edit_mode = true;
                                });
                                repaint();
                                let _ = writer.write_all(b"OK\n").await;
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
    fn parses_valid_instance_record() {
        assert_eq!(
            parse_instance_file("42315 deadbeef\n"),
            Some((42315, "deadbeef".to_owned()))
        );
        assert!(parse_instance_file("0 deadbeef").is_none());
        assert!(parse_instance_file("notaport token").is_none());
    }
}
