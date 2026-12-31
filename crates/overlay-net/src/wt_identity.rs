//! Local War Thunder player identity discovery (`Saves/` + client `.wrpl` + live `8111` oracle).
//!
//! Pure `#![forbid(unsafe_code)]`, 0% `BattlEye` risk: reads only plain local user-config files
//! (`Saves/lastlogin.blk`, `Saves/last/lastUid`, `Saves/<uid>/production/machine.blk`), optional
//! local client `.wrpl` battle-result headers (`Replays/#*.wrpl`), and War Thunder's official
//! loopback endpoint `GET http://127.0.0.1:{8111,9222,10333}/replay/start?uid=<UID>&position=99999`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use overlay_core::state::StateStore;
use overlay_core::wt_identity::{
    LocalWtIdentity, LocalWtIdentitySource, MAX_WRPL_RESULTS_BLK_BYTES, RecentPremadeSquad,
    ReplayStartProbeResult, SquadPaletteHues, WrplAuthorInfo, WrplReplaySummary,
    WtIdentityCandidate, classify_replay_start_probe, parse_client_wrpl_header_results_offset,
    parse_last_uid_bytes, parse_lastlogin_blk, parse_machine_blk_squad_hues,
    parse_machine_blk_streamer_mode, parse_steam_library_paths, parse_wrpl_results_blk,
    rank_candidates, validate_wt_user_id,
};
use reqwest::Client;
use tokio::sync::watch;

use crate::wt8111_poller::{fallback_wt_urls, validate_loopback_wt_url};

/// Maximum number of local candidates probed sequentially against `127.0.0.1:8111/replay/start`.
const MAX_ORACLE_PROBES: usize = 16;
/// Maximum number of recent client `.wrpl` replays inspected for offline `author` metadata.
const MAX_RECENT_REPLAYS: usize = 16;
/// Maximum bytes read from `machine.blk` when scanning for `USEROPT_DISPLAY_MY_REAL_NICK`.
const MAX_MACHINE_BLK_BYTES: usize = 2 * 1024 * 1024;

/// Optional OS-specific path hints injected by `overlay-app` (e.g. Windows Registry `Documents`
/// and Steam paths resolved via Win32 without adding `unsafe` to `overlay-net`).
#[derive(Debug, Clone, Default)]
pub struct LocalWtPathHints {
    pub extra_saves_roots: Vec<PathBuf>,
    pub extra_game_dirs: Vec<PathBuf>,
    pub extra_steam_roots: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default)]
struct DiskIdentityScan {
    candidates: Vec<WtIdentityCandidate>,
    replay_authors: HashMap<String, WrplAuthorInfo>,
    replay_squads: HashMap<String, RecentPremadeSquad>,
    fingerprint: String,
}

fn file_mtime_ms(path: &Path) -> u64 {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn push_existing_dir(out: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>, path: PathBuf) {
    if !path.is_dir() {
        return;
    }
    let key = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    if seen.insert(key) {
        out.push(path);
    }
}

fn collect_steam_roots(hints: &LocalWtPathHints) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for root in &hints.extra_steam_roots {
        push_existing_dir(&mut out, &mut seen, root.clone());
    }

    #[cfg(target_os = "windows")]
    {
        for p in [
            r"C:\Program Files (x86)\Steam",
            r"C:\Program Files\Steam",
            r"D:\Steam",
            r"D:\SteamLibrary",
        ] {
            push_existing_dir(&mut out, &mut seen, PathBuf::from(p));
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            let h = PathBuf::from(home);
            for rel in [
                ".local/share/Steam",
                ".steam/steam",
                ".steam/root",
                ".var/app/com.valvesoftware.Steam/.local/share/Steam",
                "Library/Application Support/Steam",
            ] {
                push_existing_dir(&mut out, &mut seen, h.join(rel));
            }
        }
    }

    out
}

fn collect_steam_libraries(steam_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut libs = Vec::new();
    let mut seen = HashSet::new();
    for root in steam_roots {
        push_existing_dir(&mut libs, &mut seen, root.clone());
        let vdf_path = root.join("steamapps").join("libraryfolders.vdf");
        if let Ok(text) = fs::read_to_string(&vdf_path) {
            for raw_lib in parse_steam_library_paths(&text) {
                push_existing_dir(&mut libs, &mut seen, PathBuf::from(raw_lib));
            }
        }
    }
    libs
}

/// Discovers all existing War Thunder `Saves/` directories on this host (Windows incl. `OneDrive`,
/// Linux native, Steam Proton / Steam Deck, Flatpak Steam, macOS, and `WT_SAVES_DIR`).
pub fn discover_saves_roots(hints: &LocalWtPathHints) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    if let Ok(env_dir) = std::env::var("WT_SAVES_DIR")
        && !env_dir.trim().is_empty()
    {
        let p = PathBuf::from(env_dir.trim());
        push_existing_dir(&mut out, &mut seen, p.join("Saves"));
        push_existing_dir(&mut out, &mut seen, p);
    }

    for extra in &hints.extra_saves_roots {
        push_existing_dir(&mut out, &mut seen, extra.clone());
    }

    #[cfg(target_os = "windows")]
    {
        for env_key in ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"] {
            if let Ok(od) = std::env::var(env_key)
                && !od.trim().is_empty()
            {
                push_existing_dir(
                    &mut out,
                    &mut seen,
                    PathBuf::from(&od)
                        .join("Documents")
                        .join("My Games")
                        .join("WarThunder")
                        .join("Saves"),
                );
            }
        }
        if let Ok(profile) = std::env::var("USERPROFILE")
            && !profile.trim().is_empty()
        {
            let up = PathBuf::from(profile);
            push_existing_dir(
                &mut out,
                &mut seen,
                up.join("Documents")
                    .join("My Games")
                    .join("WarThunder")
                    .join("Saves"),
            );
            push_existing_dir(
                &mut out,
                &mut seen,
                up.join("OneDrive")
                    .join("Documents")
                    .join("My Games")
                    .join("WarThunder")
                    .join("Saves"),
            );
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
            && !xdg.trim().is_empty()
        {
            push_existing_dir(
                &mut out,
                &mut seen,
                PathBuf::from(xdg).join("WarThunder").join("Saves"),
            );
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            let h = PathBuf::from(home);
            push_existing_dir(
                &mut out,
                &mut seen,
                h.join(".config").join("WarThunder").join("Saves"),
            );
            // macOS & Wine default fallback
            push_existing_dir(
                &mut out,
                &mut seen,
                h.join("Documents")
                    .join("My Games")
                    .join("WarThunder")
                    .join("Saves"),
            );
        }
        // Steam Proton / Steam Deck (appId 236390)
        let steam_roots = collect_steam_roots(hints);
        for lib in collect_steam_libraries(&steam_roots) {
            push_existing_dir(
                &mut out,
                &mut seen,
                lib.join("steamapps")
                    .join("compatdata")
                    .join("236390")
                    .join("pfx")
                    .join("drive_c")
                    .join("users")
                    .join("steamuser")
                    .join("Documents")
                    .join("My Games")
                    .join("WarThunder")
                    .join("Saves"),
            );
        }
    }

    out
}

/// Discovers existing War Thunder `Replays/` directories for offline `author` (`nick`/`clanTag`).
pub fn discover_replay_dirs(hints: &LocalWtPathHints) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    if let Ok(env_dir) = std::env::var("WT_GAME_DIR")
        && !env_dir.trim().is_empty()
    {
        push_existing_dir(&mut out, &mut seen, PathBuf::from(env_dir).join("Replays"));
    }

    for game_dir in &hints.extra_game_dirs {
        push_existing_dir(&mut out, &mut seen, game_dir.join("Replays"));
        push_existing_dir(&mut out, &mut seen, game_dir.clone());
    }

    let steam_roots = collect_steam_roots(hints);
    for lib in collect_steam_libraries(&steam_roots) {
        push_existing_dir(
            &mut out,
            &mut seen,
            lib.join("steamapps")
                .join("common")
                .join("War Thunder")
                .join("Replays"),
        );
    }

    #[cfg(target_os = "windows")]
    {
        for p in [
            r"C:\Games\WarThunder\Replays",
            r"C:\Games\War Thunder\Replays",
            r"D:\Games\WarThunder\Replays",
            r"D:\Games\War Thunder\Replays",
            r"C:\WarThunder\Replays",
            r"D:\WarThunder\Replays",
            r"C:\Program Files\War Thunder\Replays",
            r"C:\Program Files (x86)\War Thunder\Replays",
        ] {
            push_existing_dir(&mut out, &mut seen, PathBuf::from(p));
        }
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA")
            && !local_app_data.trim().is_empty()
        {
            push_existing_dir(
                &mut out,
                &mut seen,
                PathBuf::from(local_app_data)
                    .join("WarThunder")
                    .join("Replays"),
            );
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            let h = PathBuf::from(home);
            push_existing_dir(&mut out, &mut seen, h.join("WarThunder").join("Replays"));
            push_existing_dir(
                &mut out,
                &mut seen,
                h.join("Games").join("WarThunder").join("Replays"),
            );
        }
    }

    out
}

fn read_machine_blk_prefs_for_uid(
    saves_root: &Path,
    uid: &str,
) -> (Option<bool>, SquadPaletteHues) {
    let machine_path = saves_root.join(uid).join("production").join("machine.blk");
    let Ok(meta) = fs::metadata(&machine_path) else {
        return (None, SquadPaletteHues::default());
    };
    if meta.len() > MAX_MACHINE_BLK_BYTES as u64 {
        return (None, SquadPaletteHues::default());
    }
    let Ok(bytes) = fs::read(&machine_path) else {
        return (None, SquadPaletteHues::default());
    };
    let text = String::from_utf8_lossy(&bytes);
    (
        parse_machine_blk_streamer_mode(&text),
        parse_machine_blk_squad_hues(&text),
    )
}

fn read_client_wrpl_summary(path: &Path, battle_ended_at_ms: u64) -> Option<WrplReplaySummary> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len < 1_234 {
        return None;
    }
    let mut header = [0u8; 700];
    file.read_exact(&mut header).ok()?;
    let results_off = parse_client_wrpl_header_results_offset(&header)?;
    if results_off >= file_len {
        return None;
    }
    let remaining = usize::try_from(file_len - results_off).ok()?;
    if remaining == 0 || remaining > MAX_WRPL_RESULTS_BLK_BYTES {
        return None;
    }
    file.seek(SeekFrom::Start(results_off)).ok()?;
    let mut buf = vec![0u8; remaining];
    file.read_exact(&mut buf).ok()?;
    parse_wrpl_results_blk(&buf, battle_ended_at_ms)
}

fn scan_disk_identity_from_dirs(
    saves_roots: &[PathBuf],
    replay_dirs: &[PathBuf],
) -> DiskIdentityScan {
    let mut raw_candidates = Vec::new();
    let mut replay_authors: HashMap<String, WrplAuthorInfo> = HashMap::new();
    let mut replay_squads: HashMap<String, RecentPremadeSquad> = HashMap::new();
    let mut fp_parts: Vec<String> = Vec::new();

    for root in saves_roots {
        let lastlogin_path = root.join("lastlogin.blk");
        if let Ok(text) = fs::read_to_string(&lastlogin_path)
            && let Some(uid) = parse_lastlogin_blk(&text)
        {
            let mtime = file_mtime_ms(&lastlogin_path);
            let (streamer, squad_hues) = read_machine_blk_prefs_for_uid(root, &uid);
            fp_parts.push(format!("ll:{uid}:{mtime}:{streamer:?}:{squad_hues:?}"));
            raw_candidates.push(WtIdentityCandidate {
                wt_user_id: uid,
                source: LocalWtIdentitySource::SavesLastLogin,
                saves_root: Some(root.clone()),
                modified_ms: mtime,
                streamer_mode: streamer,
                squad_hues,
            });
        }

        let last_uid_path = root.join("last").join("lastUid");
        if let Ok(bytes) = fs::read(&last_uid_path)
            && let Some(uid) = parse_last_uid_bytes(&bytes)
        {
            let mtime = file_mtime_ms(&last_uid_path);
            let (streamer, squad_hues) = read_machine_blk_prefs_for_uid(root, &uid);
            fp_parts.push(format!("lu:{uid}:{mtime}"));
            raw_candidates.push(WtIdentityCandidate {
                wt_user_id: uid,
                source: LocalWtIdentitySource::SavesLastUid,
                saves_root: Some(root.clone()),
                modified_ms: mtime,
                streamer_mode: streamer,
                squad_hues,
            });
        }

        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let Some(uid) = validate_wt_user_id(&name) else {
                    continue;
                };
                let prod = path.join("production");
                let mtime = [
                    file_mtime_ms(&prod.join("global.blk")),
                    file_mtime_ms(&prod.join("machine.blk")),
                    file_mtime_ms(&prod.join("storage.blk")),
                    file_mtime_ms(&path),
                ]
                .into_iter()
                .max()
                .unwrap_or(0);
                let (streamer, squad_hues) = read_machine_blk_prefs_for_uid(root, &uid);
                fp_parts.push(format!("dir:{uid}:{mtime}"));
                raw_candidates.push(WtIdentityCandidate {
                    wt_user_id: uid,
                    source: LocalWtIdentitySource::SavesDirMtime,
                    saves_root: Some(root.clone()),
                    modified_ms: mtime,
                    streamer_mode: streamer,
                    squad_hues,
                });
            }
        }
    }

    // Collect recent client `.wrpl` replays across all discovered `Replays/` dirs, newest first.
    let mut wrpl_files: Vec<(u64, PathBuf)> = Vec::new();
    for dir in replay_dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("wrpl"))
            {
                wrpl_files.push((file_mtime_ms(&path), path));
            }
        }
    }
    wrpl_files.sort_by_key(|a| std::cmp::Reverse(a.0));
    if let Some((newest_mtime, newest_path)) = wrpl_files.first() {
        fp_parts.push(format!(
            "wrpl:{}:{newest_mtime}",
            newest_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
        ));
    }

    let mut newest_replay_seen: HashSet<String> = HashSet::new();
    for (mtime, path) in wrpl_files.into_iter().take(MAX_RECENT_REPLAYS) {
        if let Some(summary) = read_client_wrpl_summary(&path, mtime) {
            let uid = summary.author.wt_user_id.clone();
            raw_candidates.push(WtIdentityCandidate {
                wt_user_id: uid.clone(),
                source: LocalWtIdentitySource::ClientReplay,
                saves_root: None,
                modified_ms: mtime,
                streamer_mode: None,
                squad_hues: SquadPaletteHues::default(),
            });
            // Only the newest battle replay for a given UID represents the current premade squad;
            // if the player's latest battle was solo/autoSquad, do NOT reuse an older premade squad.
            if newest_replay_seen.insert(uid.clone())
                && let Some(squad) = summary.premade_squad
            {
                replay_squads.insert(uid.clone(), squad);
            }
            replay_authors.entry(uid).or_insert(summary.author);
        }
    }

    fp_parts.sort();
    let fingerprint = fp_parts.join("|");
    DiskIdentityScan {
        candidates: rank_candidates(raw_candidates),
        replay_authors,
        replay_squads,
        fingerprint,
    }
}

fn scan_disk_identity(hints: &LocalWtPathHints) -> DiskIdentityScan {
    let saves_roots = discover_saves_roots(hints);
    let replay_dirs = discover_replay_dirs(hints);
    scan_disk_identity_from_dirs(&saves_roots, &replay_dirs)
}

/// Probes War Thunder's official loopback `/replay/start` endpoint with an intentionally
/// out-of-range `position=99999` and no `url=`.
///
/// Verified against War Thunder `2.63.0.47`:
/// - `400 invalid position` / `bad request` -> exact match against live in-memory `userId`, zero side effects;
/// - `403 invalid user` -> another account is currently logged in;
/// - `403 not logged in` -> client is on the login screen;
/// - `503` -> client is in battle or playing a replay.
pub async fn probe_replay_start_uid(
    http: &Client,
    base_url: &str,
    wt_user_id: &str,
) -> ReplayStartProbeResult {
    let Ok(clean_base) = validate_loopback_wt_url(base_url) else {
        return ReplayStartProbeResult::Unreachable;
    };
    let Some(clean_uid) = validate_wt_user_id(wt_user_id) else {
        return ReplayStartProbeResult::WrongUser;
    };
    let url = format!("{clean_base}/replay/start");
    let Ok(resp) = http
        .get(&url)
        .query(&[("uid", clean_uid.as_str()), ("position", "99999")])
        .send()
        .await
    else {
        return ReplayStartProbeResult::Unreachable;
    };
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    classify_replay_start_probe(status, &body)
}

#[allow(clippy::too_many_arguments)]
fn build_identity(
    wt_user_id: String,
    source: LocalWtIdentitySource,
    verified_live: bool,
    not_logged_in: bool,
    streamer_mode: Option<bool>,
    squad_hues: SquadPaletteHues,
    candidate_count: usize,
    replay_authors: &HashMap<String, WrplAuthorInfo>,
    replay_squads: &HashMap<String, RecentPremadeSquad>,
    previous: Option<&LocalWtIdentity>,
) -> LocalWtIdentity {
    let prev_same = previous.filter(|p| p.wt_user_id == wt_user_id);
    let replay = replay_authors.get(&wt_user_id);
    // Prefer server-enriched nick/clan when already resolved for the same UID; otherwise use client replay author.
    let nick = prev_same
        .and_then(|p| p.nick.clone())
        .or_else(|| replay.and_then(|r| r.nick.clone()));
    let clan_tag = prev_same
        .and_then(|p| p.clan_tag.clone())
        .or_else(|| replay.and_then(|r| r.clan_tag.clone()));
    let in_roster = prev_same.and_then(|p| p.in_roster);
    let recent_premade_squad = replay_squads.get(&wt_user_id).cloned();
    LocalWtIdentity {
        wt_user_id,
        nick,
        clan_tag,
        in_roster,
        verified_live,
        not_logged_in,
        streamer_mode,
        source,
        candidate_count,
        squad_hues,
        recent_premade_squad,
    }
}

/// Performs one full local identity resolution combining `Saves/` + `.wrpl` + live `8111` oracle.
#[allow(clippy::too_many_arguments)]
pub async fn resolve_local_wt_identity(
    http: &Client,
    active_8111_url: Option<&str>,
    configured_8111_url: &str,
    in_battle: bool,
    extra_candidate_uids: &[String],
    hints: &LocalWtPathHints,
    previous: Option<&LocalWtIdentity>,
) -> Option<LocalWtIdentity> {
    let hints_owned = hints.clone();
    let scan = tokio::task::spawn_blocking(move || scan_disk_identity(&hints_owned))
        .await
        .ok()?;
    resolve_local_wt_identity_with_scan(
        http,
        active_8111_url,
        configured_8111_url,
        in_battle,
        extra_candidate_uids,
        scan,
        previous,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn resolve_local_wt_identity_with_scan(
    http: &Client,
    active_8111_url: Option<&str>,
    configured_8111_url: &str,
    in_battle: bool,
    extra_candidate_uids: &[String],
    mut scan: DiskIdentityScan,
    previous: Option<&LocalWtIdentity>,
) -> Option<LocalWtIdentity> {
    // Append any known extra UIDs (e.g. linked Discord WT account) as lowest-priority candidates
    // so the live 8111 oracle can still confirm identity even if Saves/ is in an unusual path.
    for raw_uid in extra_candidate_uids {
        if let Some(uid) = validate_wt_user_id(raw_uid)
            && !scan.candidates.iter().any(|c| c.wt_user_id == uid)
        {
            scan.candidates.push(WtIdentityCandidate {
                wt_user_id: uid,
                source: LocalWtIdentitySource::SavesDirMtime,
                saves_root: None,
                modified_ms: 0,
                streamer_mode: None,
                squad_hues: SquadPaletteHues::default(),
            });
        }
    }

    if scan.candidates.is_empty() {
        return None;
    }
    let candidate_count = scan.candidates.len();

    // Resolve live oracle URL: prefer the poller's active URL, else probe fallback ports in one-shot mode.
    let probe_base = if let Some(u) = active_8111_url {
        Some(u.to_owned())
    } else if !in_battle {
        if let Ok(urls) = fallback_wt_urls(configured_8111_url) {
            let mut found = None;
            for base in urls {
                if let Ok(resp) = http.get(format!("{base}/replay/status")).send().await
                    && resp.status().is_success()
                    && let Ok(body) = resp.text().await
                    && serde_json::from_str::<serde_json::Value>(&body).is_ok_and(|v| v.is_object())
                {
                    found = Some(base);
                    break;
                }
            }
            found
        } else {
            None
        }
    } else {
        None
    };

    let mut rejected_uids: HashSet<String> = HashSet::new();
    if let Some(base) = probe_base.as_deref()
        && !in_battle
    {
        for cand in scan.candidates.iter().take(MAX_ORACLE_PROBES) {
            match probe_replay_start_uid(http, base, &cand.wt_user_id).await {
                ReplayStartProbeResult::Matched => {
                    return Some(build_identity(
                        cand.wt_user_id.clone(),
                        LocalWtIdentitySource::LiveOracle,
                        true,
                        false,
                        cand.streamer_mode,
                        cand.squad_hues,
                        candidate_count,
                        &scan.replay_authors,
                        &scan.replay_squads,
                        previous,
                    ));
                }
                ReplayStartProbeResult::NotLoggedIn => {
                    let top = &scan.candidates[0];
                    return Some(build_identity(
                        top.wt_user_id.clone(),
                        top.source,
                        false,
                        true,
                        top.streamer_mode,
                        top.squad_hues,
                        candidate_count,
                        &scan.replay_authors,
                        &scan.replay_squads,
                        previous,
                    ));
                }
                ReplayStartProbeResult::BusyInBattleOrReplay => {
                    // Preserve a previously live-verified account (including alt accounts at
                    // `candidates[1..]`) instead of overwriting it with `candidates[0]`.
                    let chosen = previous
                        .filter(|p| p.verified_live && !p.not_logged_in)
                        .and_then(|p| {
                            scan.candidates
                                .iter()
                                .find(|c| c.wt_user_id == p.wt_user_id)
                        })
                        .unwrap_or(&scan.candidates[0]);
                    let keep_verified = previous.is_some_and(|p| {
                        p.verified_live && !p.not_logged_in && p.wt_user_id == chosen.wt_user_id
                    });
                    return Some(build_identity(
                        chosen.wt_user_id.clone(),
                        if keep_verified {
                            LocalWtIdentitySource::LiveOracle
                        } else {
                            chosen.source
                        },
                        keep_verified,
                        false,
                        chosen.streamer_mode,
                        chosen.squad_hues,
                        candidate_count,
                        &scan.replay_authors,
                        &scan.replay_squads,
                        previous,
                    ));
                }
                ReplayStartProbeResult::WrongUser => {
                    rejected_uids.insert(cand.wt_user_id.clone());
                }
                ReplayStartProbeResult::NotSupported | ReplayStartProbeResult::Unreachable => {
                    break;
                }
            }
        }
    }

    // Never fall back to a candidate that the live `127.0.0.1:8111` oracle explicitly rejected
    // as `WrongUser` (e.g. player logged into a different/new War Thunder account).
    let top = scan
        .candidates
        .iter()
        .find(|c| !rejected_uids.contains(&c.wt_user_id))?;
    let keep_verified = in_battle
        && previous
            .is_some_and(|p| p.verified_live && !p.not_logged_in && p.wt_user_id == top.wt_user_id);
    Some(build_identity(
        top.wt_user_id.clone(),
        if keep_verified {
            LocalWtIdentitySource::LiveOracle
        } else {
            top.source
        },
        keep_verified,
        false,
        top.streamer_mode,
        top.squad_hues,
        candidate_count,
        &scan.replay_authors,
        &scan.replay_squads,
        previous,
    ))
}

/// Convenience one-shot local identity probe (used by `--probe-8111`) that builds its own
/// loopback-only HTTP client inside `overlay-net`.
pub async fn probe_local_wt_identity_once(
    active_8111_url: Option<&str>,
    configured_8111_url: &str,
    in_battle: bool,
    hints: &LocalWtPathHints,
) -> Option<LocalWtIdentity> {
    let http = Client::builder()
        .timeout(Duration::from_millis(1_500))
        .no_proxy()
        .build()
        .ok()?;
    resolve_local_wt_identity(
        &http,
        active_8111_url,
        configured_8111_url,
        in_battle,
        &[],
        hints,
        None,
    )
    .await
}

/// Runs a lightweight background task that keeps `StateStore.local_wt_identity` continuously
/// accurate across startup, login screen -> hangar transitions, battle exits, and live
/// mid-session War Thunder account switches.
pub async fn run_wt_identity_watcher(
    store: Arc<StateStore>,
    configured_8111_url: String,
    hints: LocalWtPathHints,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    mut shutdown: watch::Receiver<bool>,
) {
    let Ok(http) = Client::builder()
        .timeout(Duration::from_millis(1_500))
        .no_proxy()
        .build()
    else {
        return;
    };

    let mut tick = tokio::time::interval(Duration::from_secs(3));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut last_wt_connected = false;
    let mut last_in_battle = false;
    let mut last_active_url: Option<String> = None;
    let mut last_disk_fp = String::new();
    let mut last_disk_scan_at: Option<Instant> = None;
    let mut last_oracle_probe_at: Option<Instant> = None;
    let mut post_battle_rescan_at: Option<Instant> = None;

    loop {
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = tick.tick() => {
                let snap = store.load();
                let connected_now = snap.wt_connected;
                let in_battle_now = snap.in_battle;
                let active_url_now = snap.wt_active_url.clone();

                let transition_to_connected = connected_now && !last_wt_connected;
                let transition_url = active_url_now != last_active_url;
                let transition_to_hangar = last_in_battle && !in_battle_now;

                if transition_to_hangar {
                    // Schedule a follow-up scan after ~3 s so a freshly written client `.wrpl` is picked up.
                    post_battle_rescan_at = Some(Instant::now() + Duration::from_secs(3));
                }

                last_wt_connected = connected_now;
                last_in_battle = in_battle_now;
                last_active_url.clone_from(&active_url_now);

                let post_battle_due = post_battle_rescan_at
                    .is_some_and(|at| Instant::now() >= at);
                if post_battle_due {
                    post_battle_rescan_at = None;
                }

                // Never run heavy Saves/ + .wrpl disk scans mid-battle once initial identity is known.
                if in_battle_now && !last_disk_fp.is_empty() && !transition_url {
                    continue;
                }

                let cur_id = snap.local_wt_identity.clone();
                let needs_live_verification = connected_now
                    && !in_battle_now
                    && cur_id
                        .as_ref()
                        .is_none_or(|id| !id.verified_live || id.not_logged_in);
                let periodic_sanity_due = connected_now
                    && !in_battle_now
                    && last_oracle_probe_at
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(30));
                let periodic_disk_due = last_disk_scan_at
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(10));

                if !(last_disk_fp.is_empty()
                    || transition_to_connected
                    || transition_url
                    || transition_to_hangar
                    || post_battle_due
                    || needs_live_verification
                    || periodic_sanity_due
                    || periodic_disk_due)
                {
                    continue;
                }

                // Single disk scan in blocking thread pool (reused directly without scanning twice).
                let hints_clone = hints.clone();
                let Ok(scan) = tokio::task::spawn_blocking(move || scan_disk_identity(&hints_clone)).await else {
                    continue;
                };
                last_disk_scan_at = Some(Instant::now());
                let disk_changed = scan.fingerprint != last_disk_fp;

                let should_resolve = last_disk_fp.is_empty()
                    || disk_changed
                    || transition_to_connected
                    || transition_url
                    || transition_to_hangar
                    || post_battle_due
                    || needs_live_verification
                    || periodic_sanity_due;

                if !should_resolve {
                    continue;
                }
                last_disk_fp.clone_from(&scan.fingerprint);

                let extra_uids: Vec<String> = snap
                    .member
                    .as_ref()
                    .and_then(|m| m.wt_account.as_ref())
                    .map(|a| vec![a.wt_user_id.clone()])
                    .unwrap_or_default();

                if connected_now && !in_battle_now {
                    last_oracle_probe_at = Some(Instant::now());
                }

                let resolved = resolve_local_wt_identity_with_scan(
                    &http,
                    active_url_now.as_deref(),
                    &configured_8111_url,
                    in_battle_now,
                    &extra_uids,
                    scan,
                    cur_id.as_ref(),
                )
                .await;

                if resolved != cur_id {
                    store.update(|s| {
                        // Preserve any server-resolved nick/clan that may have arrived concurrently.
                        let merged = match (resolved.clone(), s.local_wt_identity.as_ref()) {
                            (Some(mut next), Some(existing))
                                if existing.wt_user_id == next.wt_user_id =>
                            {
                                if next.nick.is_none() {
                                    next.nick.clone_from(&existing.nick);
                                }
                                if next.clan_tag.is_none() {
                                    next.clan_tag.clone_from(&existing.clan_tag);
                                }
                                if next.in_roster.is_none() {
                                    next.in_roster = existing.in_roster;
                                }
                                Some(next)
                            }
                            (other, _) => other,
                        };
                        s.local_wt_identity = merged;
                    });
                    on_repaint();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn make_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wtbot_overlay_id_test_{label}_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn scans_saves_root_and_prioritizes_lastlogin_over_stale_last_uid() {
        let root = make_temp_dir("saves_priority");
        fs::create_dir_all(root.join("last")).unwrap();
        fs::create_dir_all(root.join("82922922").join("production")).unwrap();
        fs::create_dir_all(root.join("158058688").join("production")).unwrap();
        fs::write(root.join("lastlogin.blk"), "uid:i64=158058688\r\n").unwrap();
        fs::write(root.join("last").join("lastUid"), b"82922922\0").unwrap();
        fs::write(
            root.join("158058688")
                .join("production")
                .join("machine.blk"),
            "USEROPT_DISPLAY_MY_REAL_NICK:b=no\n",
        )
        .unwrap();

        let scan = scan_disk_identity_from_dirs(std::slice::from_ref(&root), &[]);
        assert_eq!(scan.candidates.len(), 2);
        assert_eq!(scan.candidates[0].wt_user_id, "158058688");
        assert_eq!(
            scan.candidates[0].source,
            LocalWtIdentitySource::SavesLastLogin
        );
        assert_eq!(scan.candidates[0].streamer_mode, Some(true));
        assert_eq!(scan.candidates[1].wt_user_id, "82922922");

        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn live_8111_oracle_confirms_active_account_and_rejects_wrong_user() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let (status, body) = if req.contains("uid=158058688") {
                    (
                        "400 Bad Request",
                        r#"{"status":"invalid position", "version":101431}"#,
                    )
                } else if req.contains("uid=999999999") {
                    (
                        "403 Forbidden",
                        r#"{"status":"not logged in", "version":101431}"#,
                    )
                } else {
                    (
                        "403 Forbidden",
                        r#"{"status":"invalid user", "version":101431}"#,
                    )
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        let root = make_temp_dir("oracle_live");
        fs::create_dir_all(root.join("82922922").join("production")).unwrap();
        fs::create_dir_all(root.join("158058688").join("production")).unwrap();
        // Deliberately put the OLD account in lastlogin.blk so the oracle MUST overrule disk!
        fs::write(root.join("lastlogin.blk"), "uid:i64=82922922\n").unwrap();

        let http = Client::builder().no_proxy().build().unwrap();
        let base = format!("http://{addr}");
        let hints = LocalWtPathHints {
            extra_saves_roots: vec![root.clone()],
            ..Default::default()
        };

        let resolved =
            resolve_local_wt_identity(&http, Some(&base), &base, false, &[], &hints, None)
                .await
                .expect("resolved via live oracle");
        assert_eq!(resolved.wt_user_id, "158058688");
        assert!(resolved.verified_live);
        assert!(!resolved.not_logged_in);
        assert_eq!(resolved.source, LocalWtIdentitySource::LiveOracle);

        // Verify NotLoggedIn classification too
        let login_res = probe_replay_start_uid(&http, &base, "999999999").await;
        assert_eq!(login_res, ReplayStartProbeResult::NotLoggedIn);

        let _ = server.await;
        let _ = fs::remove_dir_all(&root);
    }
}
