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

use overlay_core::blk::BlkBlock;
use overlay_core::config::GameLocale;
use overlay_core::game_mode::{
    GameModeCategory, WrplLiveHeaderInfo, classify_wrpl_live_header,
    parse_blk_hangar_mode_from_root,
};
use overlay_core::state::StateStore;
use overlay_core::wt_identity::{
    LocalHangarProfile, LocalWtIdentity, LocalWtIdentitySource, MAX_WRPL_RESULTS_BLK_BYTES,
    MAX_WRPL_SETTINGS_BLK_BYTES, RecentPremadeSquad, ReplayStartProbeResult, SquadPaletteHues,
    WRPL_STREAM_HEADER_SIZE, WrplAuthorInfo, WrplReplaySummary, WtIdentityCandidate,
    classify_replay_start_probe, parse_blk_game_locale_from_root,
    parse_client_wrpl_header_results_offset, parse_client_wrpl_live_header,
    parse_global_blk_hangar_profile_from_root, parse_last_uid_bytes, parse_lastlogin_blk,
    parse_machine_blk_queue_options_from_root, parse_machine_blk_squad_hues_from_root,
    parse_machine_blk_streamer_mode_from_root, parse_steam_library_paths, parse_wrpl_results_blk,
    rank_candidates, validate_wt_user_id,
};
use reqwest::Client;
use tokio::sync::{Notify, watch};

use crate::wt8111_poller::{fallback_wt_urls, validate_loopback_wt_url};

/// Maximum number of local candidates probed sequentially against `127.0.0.1:8111/replay/start`.
const MAX_ORACLE_PROBES: usize = 32;
/// Maximum number of recent client `.wrpl` replays inspected for offline `author` metadata.
const MAX_RECENT_REPLAYS: usize = 16;
/// Maximum bytes read from `machine.blk` when scanning for `USEROPT_DISPLAY_MY_REAL_NICK`.
const MAX_MACHINE_BLK_BYTES: usize = 2 * 1024 * 1024;
/// Fast stat-check cadence in Hangar (`Saves/lastlogin.blk`, `Saves/last/lastUid`, `Saves/`, `Replays/`).
const IDENTITY_WATCH_TICK_MS: u64 = 400;
/// Live single-UID loopback oracle check cadence while verified in Hangar (catches account switches
/// in <= 1.5 s even if `Saves/` is in an unmapped path or Steam cloud didn't touch `lastlogin.blk`).
const HANGAR_LIVE_VERIFY_INTERVAL: Duration = Duration::from_millis(1_500);
/// Periodic full disk rescan safety interval in Hangar.
const HANGAR_FULL_DISK_INTERVAL: Duration = Duration::from_secs(8);
/// Lightweight stat-check cadence in Battle ONLY when identity is missing or unverified.
const BATTLE_UNVERIFIED_RETRY_INTERVAL: Duration = Duration::from_secs(2);
/// Maximum locally remembered `wt_user_id`s retained across mid-session account switches.
const MAX_REMEMBERED_UIDS: usize = 32;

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
    replay_modes: HashMap<String, GameModeCategory>,
    newest_live_wrpl_header: Option<WrplLiveHeaderInfo>,
    fingerprint: String,
}

fn file_mtime_ms(path: &Path) -> u64 {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn file_stat_sig(path: &Path) -> (u64, u64) {
    fs::metadata(path).ok().map_or((0, 0), |m| {
        let mtime = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        (mtime, m.len())
    })
}

/// Ultra-lightweight `stat()`-only fingerprint over `Saves/lastlogin.blk`, `Saves/last/lastUid`,
/// active `<uid>/production/{global,machine,storage}.blk` (detects Hangar game-mode & palette
/// changes within 400 ms), `Saves/` dir mtime, and `Replays/` dir mtime.
fn fast_disk_stat_fingerprint(
    saves_roots: &[PathBuf],
    replay_dirs: &[PathBuf],
    active_uids: &[String],
) -> String {
    let mut parts: Vec<String> =
        Vec::with_capacity(saves_roots.len() * (3 + active_uids.len() * 3) + replay_dirs.len());
    for root in saves_roots {
        let (login_mtime, login_len) = file_stat_sig(&root.join("lastlogin.blk"));
        let last_dir = root.join("last");
        let (uid_mtime, uid_len) = file_stat_sig(&last_dir.join("lastUid"));
        let last_prod = last_dir.join("production");
        let (last_global_mtime, last_global_len) = file_stat_sig(&last_prod.join("global.blk"));
        let (last_machine_mtime, last_machine_len) = file_stat_sig(&last_prod.join("machine.blk"));
        let (dir_mtime, _) = file_stat_sig(root);
        parts.push(format!(
            "s:{login_mtime}:{login_len}:{uid_mtime}:{uid_len}:{last_global_mtime}:{last_global_len}:{last_machine_mtime}:{last_machine_len}:{dir_mtime}"
        ));
        for uid in active_uids.iter().take(4) {
            let prod = root.join(uid).join("production");
            let (g_m, g_l) = file_stat_sig(&prod.join("global.blk"));
            let (m_m, m_l) = file_stat_sig(&prod.join("machine.blk"));
            let (st_m, st_l) = file_stat_sig(&prod.join("storage.blk"));
            if g_m > 0 || m_m > 0 || st_m > 0 {
                parts.push(format!("p:{uid}:{g_m}:{g_l}:{m_m}:{m_l}:{st_m}:{st_l}"));
            }
        }
    }
    for dir in replay_dirs {
        let (dir_t, _) = file_stat_sig(dir);
        parts.push(format!("r:{dir_t}"));
    }
    parts.join("|")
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

#[derive(Debug, Clone, Default)]
struct UidBlkPrefs {
    streamer_mode: Option<bool>,
    squad_hues: SquadPaletteHues,
    hangar_game_mode: Option<GameModeCategory>,
    hangar_game_mode_raw: Option<String>,
    game_locale: Option<GameLocale>,
    hangar_profile: LocalHangarProfile,
}

fn pick_newest_profile_file(primary: PathBuf, mirror: Option<PathBuf>) -> Option<(PathBuf, u64)> {
    let p_mtime = file_mtime_ms(&primary);
    let m_pair = mirror.and_then(|mp| {
        let mt = file_mtime_ms(&mp);
        (mt > 0).then_some((mp, mt))
    });
    match (p_mtime > 0, m_pair) {
        (true, Some((mp, mt))) if mt > p_mtime => Some((mp, mt)),
        (true, _) => Some((primary, p_mtime)),
        (false, Some((mp, mt))) => Some((mp, mt)),
        (false, None) => None,
    }
}

fn read_uid_blk_prefs(saves_root: &Path, uid: &str) -> UidBlkPrefs {
    let prod = saves_root.join(uid).join("production");
    // War Thunder sometimes mirrors the active profile into `Saves/last/production/` when
    // `Saves/last/lastUid` matches `uid`; prefer whichever copy has the newer mtime.
    let last_dir = saves_root.join("last");
    let last_matches_uid = fs::read(last_dir.join("lastUid"))
        .ok()
        .and_then(|b| parse_last_uid_bytes(&b))
        .is_some_and(|u| u == uid);
    let last_prod = last_matches_uid.then(|| last_dir.join("production"));

    let mut out = UidBlkPrefs::default();
    let mut mode: Option<(u64, GameModeCategory, String)> = None;

    if let Some((machine_path, mtime)) = pick_newest_profile_file(
        prod.join("machine.blk"),
        last_prod.as_ref().map(|lp| lp.join("machine.blk")),
    ) && let Ok(meta) = fs::metadata(&machine_path)
        && meta.len() <= MAX_MACHINE_BLK_BYTES as u64
        && let Ok(bytes) = fs::read(&machine_path)
    {
        let text = String::from_utf8_lossy(&bytes);
        let root = BlkBlock::parse(&text);
        out.streamer_mode = parse_machine_blk_streamer_mode_from_root(&root);
        out.squad_hues = parse_machine_blk_squad_hues_from_root(&root);
        out.game_locale = parse_blk_game_locale_from_root(&root);
        out.hangar_profile.queue_options = parse_machine_blk_queue_options_from_root(&root);
        if let Some((m, raw)) = parse_blk_hangar_mode_from_root(&root, Some(uid)) {
            mode = Some((mtime, m, raw));
        }
    }

    if let Some((global_path, mtime)) = pick_newest_profile_file(
        prod.join("global.blk"),
        last_prod.as_ref().map(|lp| lp.join("global.blk")),
    ) && let Ok(meta) = fs::metadata(&global_path)
        && meta.len() <= MAX_MACHINE_BLK_BYTES as u64
        && let Ok(bytes) = fs::read(&global_path)
    {
        let text = String::from_utf8_lossy(&bytes);
        let root = BlkBlock::parse(&text);
        let mut gp = parse_global_blk_hangar_profile_from_root(&root, Some(uid));
        gp.queue_options = out.hangar_profile.queue_options;
        out.hangar_profile = gp;
        if let Some((m, raw)) = parse_blk_hangar_mode_from_root(&root, Some(uid))
            && mode.as_ref().is_none_or(|(prev_t, _, _)| mtime >= *prev_t)
        {
            mode = Some((mtime, m, raw));
        }
    }

    let storage_path = prod.join("storage.blk");
    if let Ok(meta) = fs::metadata(&storage_path)
        && meta.len() <= MAX_MACHINE_BLK_BYTES as u64
        && let Ok(bytes) = fs::read(&storage_path)
    {
        let text = String::from_utf8_lossy(&bytes);
        let root = BlkBlock::parse(&text);
        let mtime = file_mtime_ms(&storage_path);
        if let Some((m, raw)) = parse_blk_hangar_mode_from_root(&root, Some(uid))
            && mode.as_ref().is_none_or(|(prev_t, _, _)| mtime >= *prev_t)
        {
            mode = Some((mtime, m, raw));
        }
    }

    if let Some((_, m, raw)) = mode {
        out.hangar_game_mode = Some(m);
        out.hangar_game_mode_raw = Some(raw);
    }
    out
}

fn read_client_wrpl_live_header(path: &Path, modified_ms: u64) -> Option<WrplLiveHeaderInfo> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len < 1_096 {
        return None;
    }
    let to_read = usize::try_from(file_len)
        .unwrap_or(WRPL_STREAM_HEADER_SIZE + MAX_WRPL_SETTINGS_BLK_BYTES)
        .min(WRPL_STREAM_HEADER_SIZE + MAX_WRPL_SETTINGS_BLK_BYTES);
    let mut buf = vec![0u8; to_read];
    let n = file.read(&mut buf).ok()?;
    buf.truncate(n);
    parse_client_wrpl_live_header(&buf, modified_ms)
}

fn read_client_wrpl_summary(path: &Path, battle_ended_at_ms: u64) -> Option<WrplReplaySummary> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len < 1_234 {
        return None;
    }
    let live_header = read_client_wrpl_live_header(path, battle_ended_at_ms);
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
    let mut summary = parse_wrpl_results_blk(&buf, battle_ended_at_ms)?;
    if summary.battle_mode.is_none()
        && let Some(ref lh) = live_header
        && let Some((m, _)) = classify_wrpl_live_header(lh)
    {
        summary.battle_mode = Some(m);
    }
    Some(summary)
}

fn scan_disk_identity_from_dirs(
    saves_roots: &[PathBuf],
    replay_dirs: &[PathBuf],
) -> DiskIdentityScan {
    let mut raw_candidates = Vec::new();
    let mut replay_authors: HashMap<String, WrplAuthorInfo> = HashMap::new();
    let mut replay_squads: HashMap<String, RecentPremadeSquad> = HashMap::new();
    let mut replay_modes: HashMap<String, GameModeCategory> = HashMap::new();
    let mut newest_live_wrpl_header: Option<WrplLiveHeaderInfo> = None;
    let mut fp_parts: Vec<String> = Vec::new();

    for root in saves_roots {
        let lastlogin_path = root.join("lastlogin.blk");
        if let Ok(text) = fs::read_to_string(&lastlogin_path)
            && let Some(uid) = parse_lastlogin_blk(&text)
        {
            let mtime = file_mtime_ms(&lastlogin_path);
            let prefs = read_uid_blk_prefs(root, &uid);
            fp_parts.push(format!(
                "ll:{uid}:{mtime}:{:?}:{:?}:{:?}:{:?}:{:?}:{:?}",
                prefs.streamer_mode,
                prefs.squad_hues,
                prefs.game_locale,
                prefs.hangar_game_mode,
                prefs.hangar_game_mode_raw,
                prefs.hangar_profile
            ));
            raw_candidates.push(WtIdentityCandidate {
                wt_user_id: uid,
                source: LocalWtIdentitySource::SavesLastLogin,
                saves_root: Some(root.clone()),
                modified_ms: mtime,
                streamer_mode: prefs.streamer_mode,
                squad_hues: prefs.squad_hues,
                hangar_game_mode: prefs.hangar_game_mode,
                hangar_game_mode_raw: prefs.hangar_game_mode_raw,
                game_locale: prefs.game_locale,
                hangar_profile: prefs.hangar_profile,
            });
        }

        let last_uid_path = root.join("last").join("lastUid");
        if let Ok(bytes) = fs::read(&last_uid_path)
            && let Some(uid) = parse_last_uid_bytes(&bytes)
        {
            let mtime = file_mtime_ms(&last_uid_path);
            let prefs = read_uid_blk_prefs(root, &uid);
            fp_parts.push(format!(
                "lu:{uid}:{mtime}:{:?}:{:?}:{:?}:{:?}:{:?}:{:?}",
                prefs.streamer_mode,
                prefs.squad_hues,
                prefs.game_locale,
                prefs.hangar_game_mode,
                prefs.hangar_game_mode_raw,
                prefs.hangar_profile
            ));
            raw_candidates.push(WtIdentityCandidate {
                wt_user_id: uid,
                source: LocalWtIdentitySource::SavesLastUid,
                saves_root: Some(root.clone()),
                modified_ms: mtime,
                streamer_mode: prefs.streamer_mode,
                squad_hues: prefs.squad_hues,
                hangar_game_mode: prefs.hangar_game_mode,
                hangar_game_mode_raw: prefs.hangar_game_mode_raw,
                game_locale: prefs.game_locale,
                hangar_profile: prefs.hangar_profile,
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
                let prefs = read_uid_blk_prefs(root, &uid);
                fp_parts.push(format!(
                    "dir:{uid}:{mtime}:{:?}:{:?}:{:?}:{:?}:{:?}:{:?}",
                    prefs.streamer_mode,
                    prefs.squad_hues,
                    prefs.game_locale,
                    prefs.hangar_game_mode,
                    prefs.hangar_game_mode_raw,
                    prefs.hangar_profile
                ));
                raw_candidates.push(WtIdentityCandidate {
                    wt_user_id: uid,
                    source: LocalWtIdentitySource::SavesDirMtime,
                    saves_root: Some(root.clone()),
                    modified_ms: mtime,
                    streamer_mode: prefs.streamer_mode,
                    squad_hues: prefs.squad_hues,
                    hangar_game_mode: prefs.hangar_game_mode,
                    hangar_game_mode_raw: prefs.hangar_game_mode_raw,
                    game_locale: prefs.game_locale,
                    hangar_profile: prefs.hangar_profile,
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
        newest_live_wrpl_header = read_client_wrpl_live_header(newest_path, *newest_mtime);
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
                hangar_game_mode: None,
                hangar_game_mode_raw: None,
                game_locale: None,
                hangar_profile: LocalHangarProfile::default(),
            });
            // Only the newest battle replay for a given UID represents the current premade squad;
            // if the player's latest battle was solo/autoSquad, do NOT reuse an older premade squad.
            if newest_replay_seen.insert(uid.clone()) {
                if let Some(squad) = summary.premade_squad {
                    replay_squads.insert(uid.clone(), squad);
                }
                if let Some(bm) = summary.battle_mode {
                    replay_modes.insert(uid.clone(), bm);
                }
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
        replay_modes,
        newest_live_wrpl_header,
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
    cand: &WtIdentityCandidate,
    source: LocalWtIdentitySource,
    verified_live: bool,
    not_logged_in: bool,
    candidate_count: usize,
    scan: &DiskIdentityScan,
    previous: Option<&LocalWtIdentity>,
) -> LocalWtIdentity {
    let wt_user_id = cand.wt_user_id.clone();
    let prev_same = previous.filter(|p| p.wt_user_id == wt_user_id);
    let replay = scan.replay_authors.get(&wt_user_id);
    // Prefer server-enriched nick/clan when already resolved for the same UID; otherwise use client replay author.
    let nick = prev_same
        .and_then(|p| p.nick.clone())
        .or_else(|| replay.and_then(|r| r.nick.clone()));
    let clan_tag = prev_same
        .and_then(|p| p.clan_tag.clone())
        .or_else(|| replay.and_then(|r| r.clan_tag.clone()));
    let in_roster = prev_same.and_then(|p| p.in_roster);
    let recent_premade_squad = scan.replay_squads.get(&wt_user_id).cloned();
    let recent_battle_mode = scan.replay_modes.get(&wt_user_id).copied();
    LocalWtIdentity {
        wt_user_id,
        nick,
        clan_tag,
        in_roster,
        verified_live,
        not_logged_in,
        streamer_mode: cand.streamer_mode,
        source,
        candidate_count,
        squad_hues: cand.squad_hues,
        recent_premade_squad,
        hangar_game_mode: cand.hangar_game_mode,
        hangar_game_mode_raw: cand.hangar_game_mode_raw.clone(),
        recent_battle_mode,
        active_wrpl_header: scan.newest_live_wrpl_header.clone(),
        game_locale: cand.game_locale,
        hangar_profile: cand.hangar_profile.clone(),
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
                hangar_game_mode: None,
                hangar_game_mode_raw: None,
                game_locale: None,
                hangar_profile: LocalHangarProfile::default(),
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
                        cand,
                        LocalWtIdentitySource::LiveOracle,
                        true,
                        false,
                        candidate_count,
                        &scan,
                        previous,
                    ));
                }
                ReplayStartProbeResult::NotLoggedIn => {
                    let top = &scan.candidates[0];
                    return Some(build_identity(
                        top,
                        top.source,
                        false,
                        true,
                        candidate_count,
                        &scan,
                        previous,
                    ));
                }
                ReplayStartProbeResult::BusyInBattleOrReplay => {
                    // Preserve a previously live-verified account (including alt accounts at
                    // `candidates[1..]`) UNLESS `Saves/lastlogin.blk` explicitly switched to a
                    // different UID right before entering battle.
                    let lastlogin_cand = scan
                        .candidates
                        .iter()
                        .find(|c| c.source == LocalWtIdentitySource::SavesLastLogin);
                    let switched_on_disk = previous.is_some_and(|p| {
                        lastlogin_cand.is_some_and(|ll| {
                            ll.wt_user_id != p.wt_user_id
                                && p.source != LocalWtIdentitySource::LiveOracle
                        })
                    });
                    let chosen = if switched_on_disk {
                        lastlogin_cand.unwrap_or(&scan.candidates[0])
                    } else {
                        previous
                            .filter(|p| p.verified_live && !p.not_logged_in)
                            .and_then(|p| {
                                scan.candidates
                                    .iter()
                                    .find(|c| c.wt_user_id == p.wt_user_id)
                            })
                            .unwrap_or(&scan.candidates[0])
                    };
                    let keep_verified = previous.is_some_and(|p| {
                        p.verified_live && !p.not_logged_in && p.wt_user_id == chosen.wt_user_id
                    });
                    return Some(build_identity(
                        chosen,
                        if keep_verified {
                            LocalWtIdentitySource::LiveOracle
                        } else {
                            chosen.source
                        },
                        keep_verified,
                        false,
                        candidate_count,
                        &scan,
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

    // While in battle (oracle skipped because 8111 returns 503), preserve a previously
    // live-verified alt account even when it sits at `candidates[1..]` instead of reverting
    // back to a stale `candidates[0]` from disk.
    if in_battle
        && let Some(prev) = previous.filter(|p| p.verified_live && !p.not_logged_in)
        && !rejected_uids.contains(&prev.wt_user_id)
        && let Some(prev_cand) = scan
            .candidates
            .iter()
            .find(|c| c.wt_user_id == prev.wt_user_id)
    {
        return Some(build_identity(
            prev_cand,
            LocalWtIdentitySource::LiveOracle,
            true,
            false,
            candidate_count,
            &scan,
            previous,
        ));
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
        top,
        if keep_verified {
            LocalWtIdentitySource::LiveOracle
        } else {
            top.source
        },
        keep_verified,
        false,
        candidate_count,
        &scan,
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
    shutdown: watch::Receiver<bool>,
) {
    run_wt_identity_watcher_with_wakeup(
        store,
        configured_8111_url,
        hints,
        on_repaint,
        None,
        shutdown,
    )
    .await;
}

/// Same as `run_wt_identity_watcher`, with an optional `sync_wakeup` handle that immediately
/// nudges `run_sync_loop_with_channels` whenever `wt_user_id` or `recent_premade_squad` updates.
pub async fn run_wt_identity_watcher_with_wakeup(
    store: Arc<StateStore>,
    configured_8111_url: String,
    hints: LocalWtPathHints,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    sync_wakeup: Option<Arc<Notify>>,
    shutdown: watch::Receiver<bool>,
) {
    run_wt_identity_watcher_with_provider(
        store,
        configured_8111_url,
        Arc::new(move || hints.clone()),
        on_repaint,
        sync_wakeup,
        None,
        shutdown,
    )
    .await;
}

/// Dynamic-hints identity watcher with dual wakeups:
/// - `hints_provider` refreshes OS path hints when War Thunder connects (e.g. Linux `/proc/<pid>`);
/// - `sync_wakeup` immediately triggers a heartbeat on any identity or premade-squad update;
/// - `identity_changed_wakeup` immediately wakes the open-access session upgrader on account switch.
///
/// Detection latency in Hangar:
/// - <= 400 ms via lightweight `stat()` watch on `Saves/lastlogin.blk`, `Saves/last/lastUid`, `Saves/`, `Replays/`;
/// - <= 1.5 s via single-request loopback `127.0.0.1:8111/replay/start` liveness check even if `Saves/` is unmapped;
/// - <= 400 ms while on the login screen (`not_logged_in`) or after a `WrongUser` mismatch.
pub async fn run_wt_identity_watcher_with_provider(
    store: Arc<StateStore>,
    configured_8111_url: String,
    hints_provider: Arc<dyn Fn() -> LocalWtPathHints + Send + Sync>,
    on_repaint: Arc<dyn Fn() + Send + Sync>,
    sync_wakeup: Option<Arc<Notify>>,
    identity_changed_wakeup: Option<Arc<Notify>>,
    mut shutdown: watch::Receiver<bool>,
) {
    let Ok(http) = Client::builder()
        .timeout(Duration::from_millis(1_200))
        .no_proxy()
        .build()
    else {
        return;
    };

    let mut tick = tokio::time::interval(Duration::from_millis(IDENTITY_WATCH_TICK_MS));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut active_hints = hints_provider();
    let mut cached_saves_roots = discover_saves_roots(&active_hints);
    let mut cached_replay_dirs = discover_replay_dirs(&active_hints);
    let mut last_roots_refresh_at = Instant::now();
    let mut last_fast_stat_fp = String::new();
    let mut last_wt_connected = false;
    let mut last_in_battle = false;
    let mut last_map_generation: Option<u64> = None;
    let mut last_active_url: Option<String> = None;
    let mut last_disk_fp = String::new();
    let mut last_disk_scan_at: Option<Instant> = None;
    let mut last_oracle_probe_at: Option<Instant> = None;
    let mut battle_start_rescan_at: Option<Instant> = None;
    let mut battle_start_followup_at: Option<Instant> = None;
    let mut post_battle_rescan_at: Option<Instant> = None;
    let mut post_battle_followup_at: Option<Instant> = None;
    let mut remembered_uids: Vec<String> = Vec::new();

    let remember_uid = |list: &mut Vec<String>, raw: &str| {
        if let Some(clean) = validate_wt_user_id(raw) {
            if let Some(pos) = list.iter().position(|u| u == &clean) {
                if pos > 0 {
                    list.remove(pos);
                    list.insert(0, clean);
                }
            } else {
                list.insert(0, clean);
                if list.len() > MAX_REMEMBERED_UIDS {
                    list.truncate(MAX_REMEMBERED_UIDS);
                }
            }
        }
    };

    loop {
        tokio::select! {
            _ = shutdown.changed() => return,
            _ = tick.tick() => {
                let snap = store.load();
                let connected_now = snap.wt_connected;
                let in_battle_now = snap.in_battle;
                let map_gen_now = snap.map_generation;
                let active_url_now = snap.wt_active_url.clone();

                let transition_to_connected = connected_now && !last_wt_connected;
                let transition_url = active_url_now != last_active_url;
                let transition_to_battle = !last_in_battle && in_battle_now;
                let battle_gen_changed = in_battle_now
                    && last_in_battle
                    && map_gen_now.is_some()
                    && map_gen_now != last_map_generation;
                let transition_to_hangar = last_in_battle && !in_battle_now;

                if transition_to_battle || battle_gen_changed {
                    // Schedule two lightweight scans right after battle load so the newly created
                    // client `.wrpl` header (`difficulty`, `battleClass`, `allowedUnitTypes`) is
                    // read even for live-verified accounts (zero steady-state mid-battle overhead).
                    let now_i = Instant::now();
                    battle_start_rescan_at = Some(now_i + Duration::from_millis(1_000));
                    battle_start_followup_at = Some(now_i + Duration::from_millis(3_500));
                    post_battle_rescan_at = None;
                    post_battle_followup_at = None;
                }

                if transition_to_hangar {
                    // Schedule a fast follow-up scan at 1.2 s (+ 3.5 s retry) so a freshly written
                    // client `.wrpl` premade squad reaches the server before the squad re-queues.
                    let now_i = Instant::now();
                    post_battle_rescan_at = Some(now_i + Duration::from_millis(1_200));
                    post_battle_followup_at = Some(now_i + Duration::from_millis(3_500));
                    battle_start_rescan_at = None;
                    battle_start_followup_at = None;
                }

                // Refresh OS path hints whenever War Thunder starts/reconnects or every 30 s in Hangar
                // so newly launched Proton/Wine/custom-install directories are picked up automatically.
                if transition_to_connected
                    || (!in_battle_now && last_roots_refresh_at.elapsed() >= Duration::from_secs(30))
                {
                    let provider = Arc::clone(&hints_provider);
                    if let Ok((next_hints, next_saves, next_replays)) =
                        tokio::task::spawn_blocking(move || {
                            let h = provider();
                            let s = discover_saves_roots(&h);
                            let r = discover_replay_dirs(&h);
                            (h, s, r)
                        })
                        .await
                    {
                        active_hints = next_hints;
                        cached_saves_roots = next_saves;
                        cached_replay_dirs = next_replays;
                        last_roots_refresh_at = Instant::now();
                    }
                }

                last_wt_connected = connected_now;
                last_in_battle = in_battle_now;
                last_map_generation = map_gen_now;
                last_active_url.clone_from(&active_url_now);

                let battle_start_due = battle_start_rescan_at
                    .is_some_and(|at| Instant::now() >= at);
                if battle_start_due {
                    battle_start_rescan_at = None;
                }
                let battle_start_followup_due = battle_start_followup_at
                    .is_some_and(|at| Instant::now() >= at);
                if battle_start_followup_due {
                    battle_start_followup_at = None;
                }
                let post_battle_due = post_battle_rescan_at
                    .is_some_and(|at| Instant::now() >= at);
                if post_battle_due {
                    post_battle_rescan_at = None;
                }
                let post_battle_followup_due = post_battle_followup_at
                    .is_some_and(|at| Instant::now() >= at);
                if post_battle_followup_due {
                    post_battle_followup_at = None;
                }
                let urgent_replay_scan = battle_start_due
                    || battle_start_followup_due
                    || post_battle_due
                    || post_battle_followup_due;

                let cur_id = snap.local_wt_identity.clone();
                if let Some(id) = cur_id.as_ref() {
                    remember_uid(&mut remembered_uids, &id.wt_user_id);
                }
                if let Some(member) = snap.member.as_ref() {
                    if let Some(acct) = member.wt_account.as_ref() {
                        remember_uid(&mut remembered_uids, &acct.wt_user_id);
                    }
                    if let Some(active) = member.active_wt_account.as_ref() {
                        remember_uid(&mut remembered_uids, &active.wt_user_id);
                    }
                    for uid in &member.known_wt_user_ids {
                        remember_uid(&mut remembered_uids, uid);
                    }
                }

                // Mid-battle fast skip once identity is live-verified (zero battle overhead),
                // EXCEPT pending post-battle `.wrpl` scan or if identity is still unknown/unverified.
                if in_battle_now && !last_disk_fp.is_empty() && !transition_url && !urgent_replay_scan {
                    let needs_battle_recovery = cur_id
                        .as_ref()
                        .is_none_or(|id| !id.verified_live || id.not_logged_in);
                    if !needs_battle_recovery
                        || last_disk_scan_at.is_some_and(|t| t.elapsed() < BATTLE_UNVERIFIED_RETRY_INTERVAL)
                    {
                        continue;
                    }
                }

                // Ultra-fast `stat()` check (< 80 us) on every 400 ms tick in Hangar.
                let stat_saves = cached_saves_roots.clone();
                let stat_replays = cached_replay_dirs.clone();
                let stat_uids = remembered_uids.clone();
                let fast_stat_fp = tokio::task::spawn_blocking(move || {
                    fast_disk_stat_fingerprint(&stat_saves, &stat_replays, &stat_uids)
                })
                .await
                .unwrap_or_default();
                let stat_changed = !fast_stat_fp.is_empty() && fast_stat_fp != last_fast_stat_fp;
                if stat_changed {
                    last_fast_stat_fp = fast_stat_fp;
                }

                // Fast single-UID live oracle liveness check every 1.5 s while verified in Hangar:
                // detects "Switch User" -> login screen OR direct account switch even without `Saves/` changes!
                let mut oracle_flagged_switch = false;
                if connected_now
                    && !in_battle_now
                    && !stat_changed
                    && !transition_to_connected
                    && !transition_url
                    && !transition_to_hangar
                    && !urgent_replay_scan
                    && let Some(cur) = cur_id.as_ref()
                    && cur.verified_live
                    && !cur.not_logged_in
                    && last_oracle_probe_at.is_none_or(|t| t.elapsed() >= HANGAR_LIVE_VERIFY_INTERVAL)
                    && let Some(base) = active_url_now.as_deref()
                {
                    last_oracle_probe_at = Some(Instant::now());
                    match probe_replay_start_uid(&http, base, &cur.wt_user_id).await {
                        ReplayStartProbeResult::Matched => {
                            // Still verified live on the exact same account — skip disk scan!
                            if last_disk_scan_at.is_some_and(|t| t.elapsed() < HANGAR_FULL_DISK_INTERVAL) {
                                continue;
                            }
                        }
                        ReplayStartProbeResult::NotLoggedIn => {
                            // Immediate login-screen transition (< 1.5 s, zero extra probes needed).
                            let mut next = cur.clone();
                            next.verified_live = false;
                            next.not_logged_in = true;
                            store.update(|s| {
                                s.local_wt_identity = Some(next);
                                s.recompute_resolved_mode();
                            });
                            if let Some(wake) = sync_wakeup.as_ref() {
                                wake.notify_one();
                            }
                            if let Some(id_wake) = identity_changed_wakeup.as_ref() {
                                id_wake.notify_one();
                            }
                            on_repaint();
                            continue;
                        }
                        ReplayStartProbeResult::WrongUser => {
                            // User switched accounts in War Thunder! Force immediate full rescan + oracle probe!
                            oracle_flagged_switch = true;
                        }
                        ReplayStartProbeResult::BusyInBattleOrReplay
                        | ReplayStartProbeResult::NotSupported
                        | ReplayStartProbeResult::Unreachable => {}
                    }
                }

                let needs_live_verification = connected_now
                    && !in_battle_now
                    && cur_id
                        .as_ref()
                        .is_none_or(|id| !id.verified_live || id.not_logged_in);
                let periodic_disk_due = last_disk_scan_at
                    .is_none_or(|t| t.elapsed() >= HANGAR_FULL_DISK_INTERVAL);

                if !(last_disk_fp.is_empty()
                    || stat_changed
                    || oracle_flagged_switch
                    || transition_to_connected
                    || transition_url
                    || transition_to_hangar
                    || urgent_replay_scan
                    || needs_live_verification
                    || periodic_disk_due)
                {
                    continue;
                }

                // On an oracle-flagged switch, also re-discover Saves/Replays roots in case a new dir appeared.
                if oracle_flagged_switch {
                    let provider = Arc::clone(&hints_provider);
                    if let Ok((next_hints, next_saves, next_replays)) =
                        tokio::task::spawn_blocking(move || {
                            let h = provider();
                            let s = discover_saves_roots(&h);
                            let r = discover_replay_dirs(&h);
                            (h, s, r)
                        })
                        .await
                    {
                        active_hints = next_hints;
                        cached_saves_roots = next_saves;
                        cached_replay_dirs = next_replays;
                        last_roots_refresh_at = Instant::now();
                    }
                }

                let saves_clone = cached_saves_roots.clone();
                let replays_clone = cached_replay_dirs.clone();
                let Ok(scan) = tokio::task::spawn_blocking(move || {
                    scan_disk_identity_from_dirs(&saves_clone, &replays_clone)
                })
                .await
                else {
                    continue;
                };
                last_disk_scan_at = Some(Instant::now());
                let disk_changed = scan.fingerprint != last_disk_fp;

                for cand in &scan.candidates {
                    remember_uid(&mut remembered_uids, &cand.wt_user_id);
                }

                let should_resolve = last_disk_fp.is_empty()
                    || disk_changed
                    || stat_changed
                    || oracle_flagged_switch
                    || transition_to_connected
                    || transition_url
                    || transition_to_hangar
                    || urgent_replay_scan
                    || needs_live_verification;

                if !should_resolve {
                    continue;
                }
                last_disk_fp.clone_from(&scan.fingerprint);

                if connected_now && !in_battle_now {
                    last_oracle_probe_at = Some(Instant::now());
                }

                let resolved = resolve_local_wt_identity_with_scan(
                    &http,
                    active_url_now.as_deref(),
                    &configured_8111_url,
                    in_battle_now,
                    &remembered_uids,
                    scan,
                    cur_id.as_ref(),
                )
                .await;
                let unknown_live_now =
                    connected_now && !in_battle_now && resolved.is_none() && !remembered_uids.is_empty();

                if resolved != cur_id || snap.wt_identity_unknown_live != unknown_live_now {
                    let uid_or_login_changed = cur_id.as_ref().map(|i| (&i.wt_user_id, i.not_logged_in))
                        != resolved.as_ref().map(|i| (&i.wt_user_id, i.not_logged_in))
                        || snap.wt_identity_unknown_live != unknown_live_now;
                    store.update(|s| {
                        // Preserve any server-resolved nick/clan that may have arrived concurrently
                        // strictly for the SAME `wt_user_id`.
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
                        s.wt_identity_unknown_live = unknown_live_now;
                        s.recompute_resolved_mode();
                    });
                    if let Some(wake) = sync_wakeup.as_ref() {
                        wake.notify_one();
                    }
                    if uid_or_login_changed
                        && let Some(id_wake) = identity_changed_wakeup.as_ref()
                    {
                        id_wake.notify_one();
                    }
                    on_repaint();
                }
                let _ = &active_hints;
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

    #[tokio::test]
    async fn watcher_detects_live_account_switch_and_login_screen_within_one_second() {
        use std::sync::atomic::{AtomicU64, Ordering};

        // Live active UID served by mock `127.0.0.1:8111`: 0 = login screen, >0 = active UID.
        let active_uid = Arc::new(AtomicU64::new(10001));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let active_uid_srv = Arc::clone(&active_uid);

        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let current = active_uid_srv.load(Ordering::Acquire);
                let (status, body) = if current == 0 {
                    (
                        "403 Forbidden",
                        r#"{"status":"not logged in", "version":101431}"#,
                    )
                } else if req.contains(&format!("uid={current}")) {
                    (
                        "400 Bad Request",
                        r#"{"status":"invalid position", "version":101431}"#,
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

        let root = make_temp_dir("watcher_switch");
        fs::create_dir_all(root.join("10001").join("production")).unwrap();
        fs::write(root.join("lastlogin.blk"), "uid:i64=10001\n").unwrap();

        let base = format!("http://{addr}");
        let store = Arc::new(StateStore::default());
        store.update(|s| {
            s.wt_connected = true;
            s.wt_active_url = Some(base.clone());
        });

        let sync_wake = Arc::new(Notify::new());
        let id_wake = Arc::new(Notify::new());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let root_for_hints = root.clone();
        let watcher = tokio::spawn(run_wt_identity_watcher_with_provider(
            Arc::clone(&store),
            base.clone(),
            Arc::new(move || LocalWtPathHints {
                extra_saves_roots: vec![root_for_hints.clone()],
                ..Default::default()
            }),
            Arc::new(|| {}),
            Some(Arc::clone(&sync_wake)),
            Some(Arc::clone(&id_wake)),
            shutdown_rx,
        ));

        // 1. Initial live verification on account 10001.
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if store
                    .load()
                    .local_wt_identity
                    .as_ref()
                    .is_some_and(|id| id.wt_user_id == "10001" && id.verified_live)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("initial identity 10001 verified live");

        // 2. Simulate in-game account switch to brand-new alt 20002 (updates lastlogin.blk + 8111).
        active_uid.store(20002, Ordering::Release);
        fs::create_dir_all(root.join("20002").join("production")).unwrap();
        fs::write(root.join("lastlogin.blk"), "uid:i64=20002\n").unwrap();

        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if store.load().local_wt_identity.as_ref().is_some_and(|id| {
                    id.wt_user_id == "20002" && id.verified_live && !id.not_logged_in
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("account switch to 20002 detected rapidly via fast stat + live 8111 oracle");

        // 3. Simulate logout to login screen (403 not logged in) with zero disk changes.
        active_uid.store(0, Ordering::Release);
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if store
                    .load()
                    .local_wt_identity
                    .as_ref()
                    .is_some_and(|id| id.not_logged_in && !id.verified_live)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("login screen detected rapidly via 1.5 s live oracle probe");

        let _ = shutdown_tx.send(true);
        let _ = watcher.await;
        server.abort();
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn fast_disk_stat_fingerprint_tracks_uid_profile_blk_and_prefers_newest_mtime_mode() {
        let root =
            std::env::temp_dir().join(format!("wtbot_overlay_blk_mtime_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let prod = root.join("55555").join("production");
        fs::create_dir_all(&prod).unwrap();

        fs::write(
            prod.join("global.blk"),
            "curGameMode:t=\"tank_event_in_random_battles_historical\"\n",
        )
        .unwrap();
        let fp1 =
            fast_disk_stat_fingerprint(std::slice::from_ref(&root), &[], &["55555".to_owned()]);
        // Sleep slightly and write newer machine.blk with a different Hangar mode -> must flip fingerprint & win mtime check.
        std::thread::sleep(Duration::from_millis(25));
        fs::write(
            prod.join("machine.blk"),
            "curGameMode:t=\"air_realistic_battles\"\n",
        )
        .unwrap();
        let fp2 =
            fast_disk_stat_fingerprint(std::slice::from_ref(&root), &[], &["55555".to_owned()]);
        assert_ne!(
            fp1, fp2,
            "fast_disk_stat_fingerprint must detect <uid>/production/*.blk edits immediately"
        );

        let prefs1 = read_uid_blk_prefs(&root, "55555");
        let mode1 = prefs1.hangar_game_mode;
        assert_eq!(
            mode1,
            Some(GameModeCategory::AirRealistic),
            "newer machine.blk mode must not be shadowed by older global.blk"
        );

        // Now update global.blk with a newer timestamp -> global.blk must win!
        std::thread::sleep(Duration::from_millis(25));
        fs::write(
            prod.join("global.blk"),
            "curGameMode:t=\"clan_battles_realistic\"\n",
        )
        .unwrap();
        let fp3 =
            fast_disk_stat_fingerprint(std::slice::from_ref(&root), &[], &["55555".to_owned()]);
        assert_ne!(fp2, fp3);
        let prefs2 = read_uid_blk_prefs(&root, "55555");
        let mode2 = prefs2.hangar_game_mode;
        assert_eq!(mode2, Some(GameModeCategory::SquadronRealistic));

        let _ = fs::remove_dir_all(&root);
    }
}
