//! Headless `--no-overlay` companion mode for GNOME Wayland, 2nd monitors, and Steam Overlay.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use overlay_core::config::ConfigStore;
use overlay_core::i18n::StatusBanner;
use overlay_core::state::{ConnectionState, StateStore};

/// Prints guidance for viewing the live squadron room without an OS transparent overlay window.
pub(crate) fn describe_no_overlay_mode(server_url: Option<&str>) {
    match server_url {
        Some(url) if !url.trim().is_empty() => {
            println!(
                "Companion mode active: open {url} on a 2nd monitor or pinned Steam Overlay browser."
            );
        }
        _ => {
            println!(
                "Companion mode active (no server configured; local 127.0.0.1:8111 polling only)."
            );
        }
    }
}

/// Runs headless companion mode until `Ctrl+C`, `SIGTERM` (`exit_flag`), or optional `max_duration`.
pub(crate) async fn run_no_overlay_daemon(
    server_url: Option<&str>,
    config_store: Arc<ConfigStore>,
    store: Arc<StateStore>,
    exit_flag: Arc<AtomicBool>,
    max_duration: Option<Duration>,
) {
    describe_no_overlay_mode(server_url);

    let started = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut last_summary = String::new();
    let mut last_banner: Option<StatusBanner> = None;

    loop {
        if exit_flag.load(Ordering::Acquire) {
            println!("[companion] shutdown requested");
            return;
        }
        if let Some(limit) = max_duration
            && started.elapsed() >= limit
        {
            return;
        }

        let snap = store.load();
        if snap.status_banner != last_banner {
            if let Some(banner) = &snap.status_banner {
                let lang = config_store.load().effective_language(snap.system_language);
                println!("[companion] {}", banner.render(lang));
            }
            last_banner.clone_from(&snap.status_banner);
        }
        let wt_state = if snap.in_battle {
            format!(
                "BATTLE(gen={})",
                snap.map_generation
                    .map_or_else(|| "?".to_owned(), |g| g.to_string())
            )
        } else if snap.wt_connected {
            "HANGAR".to_owned()
        } else {
            "WT_OFF".to_owned()
        };
        let srv_state = match &snap.connection {
            ConnectionState::Connected => "CONNECTED".to_owned(),
            ConnectionState::Connecting => "CONNECTING".to_owned(),
            ConnectionState::Disconnected => "LOCAL".to_owned(),
            ConnectionState::Revoked { reason } => format!("REVOKED({reason})"),
        };
        let veh = snap
            .telemetry
            .vehicle_name
            .as_deref()
            .unwrap_or(snap.telemetry.resolved_vehicle_kind());
        let spd = snap
            .telemetry
            .primary_speed_kmh()
            .map_or_else(|| "-".to_owned(), |v| format!("{v:.0}km/h"));
        let alt = snap
            .telemetry
            .altitude_m
            .map_or_else(|| "-".to_owned(), |v| format!("{v:.0}m"));
        let summary = format!(
            "[companion] wt={wt_state} server={srv_state} scout={:?} allies={} vehicle={veh} spd={spd} alt={alt}",
            snap.scout_state,
            snap.allies.len()
        );
        if summary != last_summary {
            println!("{summary}");
            last_summary = summary;
        }

        tick.tick().await;
    }
}
