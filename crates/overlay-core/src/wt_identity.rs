//! Pure, OS-independent War Thunder local player identity parsers, candidate ranking,
//! client `.wrpl` FAT-BLK author extraction, and `127.0.0.1:8111` `/replay/start` oracle
//! response classification.
//!
//! Strictly `#![forbid(unsafe_code)]`, zero network I/O, zero process-memory inspection.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::game_mode::{BattleDifficulty, GameModeCategory, WrplLiveHeaderInfo};

/// WRPL binary file magic (`e5 ac 00 10`).
const WRPL_MAGIC: [u8; 4] = [0xe5, 0xac, 0x00, 0x10];
/// Byte offset of `resultsBlkOffset` (`i32` LE) inside the 1,226-byte WRPL header.
const WRPL_RESULTS_OFFSET_POS: usize = 684;
/// Minimum valid offset for `resultsBLK` (past the fixed 1,226-byte WRPL header).
const WRPL_MIN_RESULTS_OFFSET: i32 = 1_226;
/// Fixed header + stream header size preceding `settingsBlk` in a `.wrpl` file.
pub const WRPL_STREAM_HEADER_SIZE: usize = 1_234;
/// Safety cap on client `.wrpl` `settingsBlk` bytes parsed at battle start (64 KiB).
pub const MAX_WRPL_SETTINGS_BLK_BYTES: usize = 64 * 1024;
/// Safety cap on client `.wrpl` `resultsBLK` bytes parsed locally (4 MiB).
pub const MAX_WRPL_RESULTS_BLK_BYTES: usize = 4 * 1024 * 1024;
/// Safety cap on FAT-BLK name table entries.
const MAX_BLK_NAMES: usize = 262_144;
/// Safety cap on FAT-BLK blocks inspected inside a client replay `resultsBLK`.
const MAX_BLK_BLOCKS: usize = 16_384;
/// Maximum number of premade squad members exported from a client `.wrpl`.
const MAX_PREMADE_SQUAD_MEMBERS: usize = 12;

/// Normalized HSV hue degrees (`0..360`) parsed from `Saves/<uid>/production/machine.blk`
/// (`hueSquad:p3`, `hueAlly:p3`, `hueEnemy:p3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SquadPaletteHues {
    /// Custom squadmate HUD/map hue in degrees (`None` = default War Thunder ~112° green).
    #[serde(default)]
    pub squad_hue_deg: Option<u16>,
    /// Custom regular-ally HUD/map hue in degrees (`None` = default ~220° blue).
    #[serde(default)]
    pub ally_hue_deg: Option<u16>,
    /// Custom enemy HUD/map hue in degrees (`None` = default ~0° red).
    #[serde(default)]
    pub enemy_hue_deg: Option<u16>,
}

/// One member of a premade squad (`autoSquad == false`) extracted from a local client `.wrpl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentPremadeSquadMember {
    pub wt_user_id: String,
    #[serde(default)]
    pub nick: Option<String>,
    #[serde(default)]
    pub clan_tag: Option<String>,
}

/// Premade squad roster (`autoSquad == false`) read from the newest local client `.wrpl`
/// `resultsBLK.player[]` for seamless post-battle hangar and next-battle squad continuity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentPremadeSquad {
    /// Deterministic squad key (`wrpl:<squad_id>:<sorted_uids>`).
    pub squad_key: String,
    /// Replay file modification timestamp in Unix milliseconds.
    pub battle_ended_at_ms: u64,
    /// All premade squadmates including self (at least 2 members).
    pub members: Vec<RecentPremadeSquadMember>,
}

/// How the local War Thunder player ID was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalWtIdentitySource {
    /// Confirmed live against running `aces` via `GET /replay/start?uid=<UID>&position=99999`.
    LiveOracle,
    /// Read from `Saves/lastlogin.blk` (updated ~50 ms after login or account switch).
    SavesLastLogin,
    /// Read from `Saves/last/lastUid` (updated on settings save/sync).
    SavesLastUid,
    /// Inferred from most recently modified numeric `Saves/<uid>/production/*.blk`.
    SavesDirMtime,
    /// Read from the latest local client replay `Replays/#*.wrpl` (`resultsBLK.authorUserId`).
    ClientReplay,
}

impl LocalWtIdentitySource {
    /// Short human-readable label for Settings/CLI diagnostics.
    pub const fn label(self) -> &'static str {
        match self {
            Self::LiveOracle => "live 8111",
            Self::SavesLastLogin => "Saves/lastlogin.blk",
            Self::SavesLastUid => "Saves/last/lastUid",
            Self::SavesDirMtime => "Saves/<uid>",
            Self::ClientReplay => "client replay",
        }
    }

    /// Lower value = higher candidate priority before live oracle confirmation.
    const fn priority_rank(self) -> u8 {
        match self {
            Self::LiveOracle => 0,
            Self::SavesLastLogin => 1,
            Self::SavesLastUid => 2,
            Self::SavesDirMtime => 3,
            Self::ClientReplay => 4,
        }
    }
}

/// Detected local War Thunder account identity (for UX, local tracking, replay jumps,
/// and alt-account mismatch warnings — never used as server RBAC proof).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalWtIdentity {
    /// Positive numeric War Thunder account ID (`^[1-9][0-9]{0,19}$`).
    pub wt_user_id: String,
    /// Resolved in-game nickname without squadron tag decorator (from server or client `.wrpl`).
    pub nick: Option<String>,
    /// Optional raw squadron tag decorator (e.g. `┾SQDN1┿` or `[TAG]`).
    pub clan_tag: Option<String>,
    /// Whether the server confirmed this `wt_user_id` is in the squadron roster.
    pub in_roster: Option<bool>,
    /// `true` strictly when confirmed live in memory via `127.0.0.1:8111/replay/start`.
    pub verified_live: bool,
    /// `true` when `127.0.0.1:8111` explicitly reported `"not logged in"` (login screen).
    pub not_logged_in: bool,
    /// `Some(true)` when `machine.blk` has `USEROPT_DISPLAY_MY_REAL_NICK:b=no` (Streamer/Privacy mode).
    pub streamer_mode: Option<bool>,
    /// Primary detection source.
    pub source: LocalWtIdentitySource,
    /// Total distinct candidate `wt_user_id`s discovered on this machine.
    pub candidate_count: usize,
    /// Optional custom `hueSquad` / `hueAlly` / `hueEnemy` palette from `machine.blk`.
    #[serde(default)]
    pub squad_hues: SquadPaletteHues,
    /// Optional premade squad (`autoSquad == false`) extracted from the newest client `.wrpl`.
    #[serde(default)]
    pub recent_premade_squad: Option<RecentPremadeSquad>,
    /// Optional hangar game mode detected from `Saves/<uid>/production/{global,machine,storage}.blk`.
    #[serde(default)]
    pub hangar_game_mode: Option<GameModeCategory>,
    /// Raw mode string matched in local `Saves/*.blk` (diagnostics & server hint).
    #[serde(default)]
    pub hangar_game_mode_raw: Option<String>,
    /// Game mode inferred from the most recent completed client `.wrpl` replay.
    #[serde(default)]
    pub recent_battle_mode: Option<GameModeCategory>,
    /// Live header + `settingsBlk` of the newest active client `.wrpl` file (written at battle load).
    #[serde(default)]
    pub active_wrpl_header: Option<WrplLiveHeaderInfo>,
}

impl LocalWtIdentity {
    /// Compact label such as `player1 (#10000001)` or `#10000001`.
    pub fn display_label(&self) -> String {
        match self.nick.as_deref().map(str::trim) {
            Some(nick) if !nick.is_empty() => format!("{nick} (#{})", self.wt_user_id),
            _ => format!("#{}", self.wt_user_id),
        }
    }

    /// Returns `true` when a verified Discord-linked WT account exists AND the locally
    /// active game client is signed into a *different* War Thunder account (e.g. an alt).
    pub fn mismatches_linked(&self, linked_wt_user_id: Option<&str>) -> bool {
        if self.not_logged_in {
            return false;
        }
        linked_wt_user_id.is_some_and(|linked| !linked.is_empty() && linked != self.wt_user_id)
    }
}

/// Candidate `wt_user_id` discovered on disk before live `8111` oracle probing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WtIdentityCandidate {
    pub wt_user_id: String,
    pub source: LocalWtIdentitySource,
    pub saves_root: Option<PathBuf>,
    pub modified_ms: u64,
    pub streamer_mode: Option<bool>,
    pub squad_hues: SquadPaletteHues,
    pub hangar_game_mode: Option<GameModeCategory>,
    pub hangar_game_mode_raw: Option<String>,
}

/// Author metadata extracted from a local client replay (`Replays/#*.wrpl`) `resultsBLK`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrplAuthorInfo {
    pub wt_user_id: String,
    pub raw_author: Option<String>,
    pub clan_tag: Option<String>,
    pub nick: Option<String>,
}

/// Author metadata plus optional premade squad roster and battle mode extracted from a client `.wrpl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrplReplaySummary {
    pub author: WrplAuthorInfo,
    pub premade_squad: Option<RecentPremadeSquad>,
    pub battle_mode: Option<GameModeCategory>,
}

/// Outcome of probing `GET http://127.0.0.1:<port>/replay/start?uid=<UID>&position=99999`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayStartProbeResult {
    /// `uid` matched `aces`'s live in-memory user ID (`400 invalid position` / `bad request`).
    Matched,
    /// `uid` did not match the currently logged-in user (`403 invalid user`).
    WrongUser,
    /// Game client is on the login screen (`403 not logged in`).
    NotLoggedIn,
    /// Game client is currently loading/in battle or playing a replay (`503`).
    BusyInBattleOrReplay,
    /// Endpoint not supported by this client build (`501`).
    NotSupported,
    /// Loopback endpoint unreachable or returned an unexpected HTTP status.
    Unreachable,
}

/// Validates and normalizes a War Thunder numeric user ID (`^[1-9][0-9]{0,19}$`, valid `u64`).
pub fn validate_wt_user_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
    if trimmed.is_empty() || trimmed.len() > 20 || trimmed.starts_with('0') {
        return None;
    }
    if !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let parsed: u64 = trimmed.parse().ok()?;
    if parsed == 0 {
        return None;
    }
    Some(parsed.to_string())
}

/// Parses `Saves/lastlogin.blk` (e.g. `uid:i64=82922922`).
pub fn parse_lastlogin_blk(text: &str) -> Option<String> {
    for raw_line in text.lines() {
        let line = raw_line.trim();
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        let key = lhs.split(':').next().unwrap_or("").trim();
        if !key.eq_ignore_ascii_case("uid") {
            continue;
        }
        let val = rhs.trim().trim_matches('"').trim_matches('\'');
        if let Some(uid) = validate_wt_user_id(val) {
            return Some(uid);
        }
    }
    None
}

/// Parses `Saves/last/lastUid` (null-terminated ASCII decimal string, e.g. `b"82922922\0"`).
pub fn parse_last_uid_bytes(bytes: &[u8]) -> Option<String> {
    let end = bytes
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(bytes.len())
        .min(32);
    let text = std::str::from_utf8(&bytes[..end]).ok()?;
    validate_wt_user_id(text)
}

/// Parses `USEROPT_DISPLAY_MY_REAL_NICK:b=yes|no` from `Saves/<uid>/production/machine.blk`.
///
/// Returns `Some(true)` when Streamer/Privacy mode is active (`b=no`), `Some(false)` when
/// the real nick is displayed (`b=yes`), or `None` if the option is absent.
pub fn parse_machine_blk_streamer_mode(text: &str) -> Option<bool> {
    for raw_line in text.lines() {
        let line = raw_line.trim();
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        let key = lhs.split(':').next().unwrap_or("").trim();
        if !key.eq_ignore_ascii_case("USEROPT_DISPLAY_MY_REAL_NICK") {
            continue;
        }
        let val = rhs.trim();
        if val.eq_ignore_ascii_case("no") || val.eq_ignore_ascii_case("false") || val == "0" {
            return Some(true);
        }
        if val.eq_ignore_ascii_case("yes") || val.eq_ignore_ascii_case("true") || val == "1" {
            return Some(false);
        }
    }
    None
}

/// Parses `hueSquad:p3`, `hueAlly:p3`, and `hueEnemy:p3` from `Saves/<uid>/production/machine.blk`.
///
/// War Thunder encodes custom HSV hues as `hueSquad:p3=<hue_deg>, <S>, <V>` where `-1` means
/// game default and `<hue_deg>` may exceed `360` (e.g. `472` -> `112°` green).
pub fn parse_machine_blk_squad_hues(text: &str) -> SquadPaletteHues {
    let mut hues = SquadPaletteHues::default();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        let Some((lhs, rhs)) = line.split_once('=') else {
            continue;
        };
        let key = lhs.split(':').next().unwrap_or("").trim();
        let target = if key.eq_ignore_ascii_case("hueSquad") {
            &mut hues.squad_hue_deg
        } else if key.eq_ignore_ascii_case("hueAlly") {
            &mut hues.ally_hue_deg
        } else if key.eq_ignore_ascii_case("hueEnemy") {
            &mut hues.enemy_hue_deg
        } else {
            continue;
        };
        let first_val = rhs.split(',').next().unwrap_or("").trim();
        if let Ok(raw_h) = first_val.parse::<f32>()
            && raw_h.is_finite()
            && raw_h >= 0.0
        {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let deg = (raw_h.rem_euclid(360.0).round() as u16) % 360;
            *target = Some(deg);
        }
    }
    hues
}

/// Extracts Steam library root paths from `steamapps/libraryfolders.vdf`.
pub fn parse_steam_library_paths(vdf_text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for raw_line in vdf_text.lines() {
        let line = raw_line.trim();
        let Some(rest) = line
            .strip_prefix("\"path\"")
            .or_else(|| line.strip_prefix("\"PATH\""))
        else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(after_open) = rest.strip_prefix('"') else {
            continue;
        };
        let mut out = String::with_capacity(after_open.len());
        let mut chars = after_open.chars();
        let mut closed = false;
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else if ch == '"' {
                closed = true;
                break;
            } else {
                out.push(ch);
            }
        }
        if closed && !out.is_empty() && !paths.iter().any(|p| p == &out) {
            paths.push(out);
        }
    }
    paths
}

/// Splits a client replay `author` string (e.g. `"┾SQDN1┿ player1"` or `"[ABC] player2"`)
/// into `(clan_tag, pure_nick)` without falsely splitting space-containing console nicks.
pub fn split_author_clan_and_nick(raw_author: &str) -> (Option<String>, String) {
    let trimmed = raw_author.trim();
    if trimmed.is_empty() {
        return (None, String::new());
    }
    if let Some(ws_idx) = trimmed.find(char::is_whitespace) {
        let first = &trimmed[..ws_idx];
        let rest = trimmed[ws_idx..].trim();
        if !rest.is_empty() && looks_like_decorated_clan_tag(first) {
            return (Some(first.to_owned()), rest.to_owned());
        }
    }
    (None, trimmed.to_owned())
}

fn looks_like_decorated_clan_tag(token: &str) -> bool {
    let mut chars = token.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let Some(last) = chars.next_back() else {
        return false;
    };
    if chars.next().is_none() {
        // Need at least 1 inner character between the opening and closing decorators.
        return false;
    }
    !first.is_alphanumeric() && !last.is_alphanumeric()
}

/// Reads fixed header + optional uncompressed FAT-BLK `settingsBlk` from the start of a live or
/// completed client `.wrpl` file (at least 1,234 bytes).
///
/// War Thunder writes this header right at battle load, giving immediate local `difficulty`,
/// `battleClass`, `levelSettings`, and `allowedUnitTypes` before the battle ends.
#[must_use]
pub fn parse_client_wrpl_live_header(buf: &[u8], modified_ms: u64) -> Option<WrplLiveHeaderInfo> {
    if buf.len() < 1_096 || buf[..4] != WRPL_MAGIC {
        return None;
    }
    let cstr = |off: usize, len: usize| -> String {
        let Some(slice) = buf.get(off..off + len) else {
            return String::new();
        };
        let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
        String::from_utf8_lossy(&slice[..end]).trim().to_owned()
    };
    let level_settings = cstr(136, 260);
    let battle_type = cstr(396, 128);
    let difficulty_byte = buf[688];
    let mut difficulty = BattleDifficulty::from_wrpl_byte(difficulty_byte);
    let settings_blk_size = usize::from(u16::from_le_bytes([buf[748], buf[749]]));
    let battle_class = cstr(968, 128);

    let mut info = WrplLiveHeaderInfo {
        modified_ms,
        difficulty_byte,
        difficulty,
        battle_class,
        battle_type,
        level_settings,
        restore_type: None,
        tanks_allowed: None,
        air_allowed: None,
        helis_allowed: None,
        ships_allowed: None,
    };

    if settings_blk_size > 0
        && settings_blk_size <= MAX_WRPL_SETTINGS_BLK_BYTES
        && buf.len() >= WRPL_STREAM_HEADER_SIZE + settings_blk_size
    {
        let blk = &buf[WRPL_STREAM_HEADER_SIZE..WRPL_STREAM_HEADER_SIZE + settings_blk_size];
        parse_wrpl_settings_blk_into(blk, &mut info, &mut difficulty);
        info.difficulty = difficulty;
    }

    Some(info)
}

fn parse_wrpl_settings_blk_into(
    blk: &[u8],
    info: &mut WrplLiveHeaderInfo,
    difficulty: &mut BattleDifficulty,
) {
    if blk.is_empty() || blk[0] != 0x01 {
        return;
    }
    let body = &blk[1..];
    let mut pos: usize = 0;
    let Some(own_count) = read_uleb128(body, &mut pos) else {
        return;
    };
    if own_count > MAX_BLK_NAMES {
        return;
    }
    let mut names: Vec<&str> = Vec::with_capacity(own_count.min(256));
    if own_count > 0 {
        let Some(names_size) = read_uleb128(body, &mut pos) else {
            return;
        };
        let Some(end) = pos.checked_add(names_size) else {
            return;
        };
        let Some(names_buf) = body.get(pos..end) else {
            return;
        };
        pos = end;
        let mut start = 0usize;
        for (idx, &b) in names_buf.iter().enumerate() {
            if b == 0 {
                let Ok(s) = std::str::from_utf8(&names_buf[start..idx]) else {
                    return;
                };
                names.push(s);
                start = idx + 1;
                if names.len() == own_count {
                    break;
                }
            }
        }
        if names.len() != own_count {
            return;
        }
    }
    let Some(total_blocks) = read_uleb128(body, &mut pos) else {
        return;
    };
    let Some(params_count) = read_uleb128(body, &mut pos) else {
        return;
    };
    let Some(params_data_size) = read_uleb128(body, &mut pos) else {
        return;
    };
    if total_blocks == 0 || total_blocks > MAX_BLK_BLOCKS {
        return;
    }
    let Some(pd_end) = pos.checked_add(params_data_size) else {
        return;
    };
    let Some(params_data) = body.get(pos..pd_end) else {
        return;
    };
    pos = pd_end;
    let Some(info_bytes) = params_count.checked_mul(8) else {
        return;
    };
    let Some(info_end) = pos.checked_add(info_bytes) else {
        return;
    };
    let Some(params_info) = body.get(pos..info_end) else {
        return;
    };
    pos = info_end;

    let mut param_ptr: usize = 0;
    let mut single_mission_diff: Option<BattleDifficulty> = None;
    let mut mission_diff_count: usize = 0;

    for block_idx in 0..total_blocks {
        let Some(name_id) = read_uleb128(body, &mut pos) else {
            break;
        };
        let Some(field_count) = read_uleb128(body, &mut pos) else {
            break;
        };
        let Some(child_count) = read_uleb128(body, &mut pos) else {
            break;
        };
        if child_count > 0 && read_uleb128(body, &mut pos).is_none() {
            break;
        }
        if field_count > params_count.saturating_sub(param_ptr) {
            break;
        }
        let block_name = if block_idx == 0 {
            Some("root")
        } else if name_id > 0 {
            names.get(name_id - 1).copied()
        } else {
            None
        };

        for offset in 0..field_count {
            let base = (param_ptr + offset) * 8;
            let p_name_id = usize::from(params_info[base])
                | (usize::from(params_info[base + 1]) << 8)
                | (usize::from(params_info[base + 2]) << 16);
            let type_id = params_info[base + 3];
            let val = u32::from_le_bytes([
                params_info[base + 4],
                params_info[base + 5],
                params_info[base + 6],
                params_info[base + 7],
            ]);
            let Some(&key) = names.get(p_name_id) else {
                continue;
            };
            match (block_name, key) {
                (Some("root"), "restoreType") if type_id == 0x01 => {
                    if let Some(s) = read_fat_blk_string(val, &names, params_data) {
                        info.restore_type = Some(s.trim().to_owned());
                    }
                }
                (Some("root"), "difficulty") if type_id == 0x01 => {
                    if let Some(s) = read_fat_blk_string(val, &names, params_data) {
                        let d = BattleDifficulty::from_wt_str(s);
                        if d != BattleDifficulty::Unknown {
                            *difficulty = d;
                        }
                    }
                }
                (Some("mission"), "difficulty") if type_id == 0x01 => {
                    if let Some(s) = read_fat_blk_string(val, &names, params_data) {
                        let d = BattleDifficulty::from_wt_str(s);
                        if d != BattleDifficulty::Unknown {
                            mission_diff_count += 1;
                            single_mission_diff = Some(d);
                        }
                    }
                }
                (Some("allowedUnitTypes"), "isTanksAllowed") if type_id == 0x09 => {
                    info.tanks_allowed = Some(val != 0);
                }
                (Some("allowedUnitTypes"), "isAirplanesAllowed") if type_id == 0x09 => {
                    info.air_allowed = Some(val != 0);
                }
                (Some("allowedUnitTypes"), "isHelicoptersAllowed") if type_id == 0x09 => {
                    info.helis_allowed = Some(val != 0);
                }
                (Some("allowedUnitTypes"), "isShipsAllowed") if type_id == 0x09 => {
                    info.ships_allowed = Some(val != 0);
                }
                _ => {}
            }
        }
        param_ptr += field_count;
    }

    if *difficulty == BattleDifficulty::Unknown
        && mission_diff_count == 1
        && let Some(d) = single_mission_diff
    {
        *difficulty = d;
    }
}

/// Reads `resultsBlkOffset` from a `.wrpl` file header (at least 688 bytes).
pub fn parse_client_wrpl_header_results_offset(header: &[u8]) -> Option<u64> {
    if header.len() < WRPL_RESULTS_OFFSET_POS + 4 {
        return None;
    }
    if header[..4] != WRPL_MAGIC {
        return None;
    }
    let off = i32::from_le_bytes([
        header[WRPL_RESULTS_OFFSET_POS],
        header[WRPL_RESULTS_OFFSET_POS + 1],
        header[WRPL_RESULTS_OFFSET_POS + 2],
        header[WRPL_RESULTS_OFFSET_POS + 3],
    ]);
    if off < WRPL_MIN_RESULTS_OFFSET {
        return None;
    }
    u64::try_from(off).ok()
}

fn read_uleb128(buf: &[u8], pos: &mut usize) -> Option<usize> {
    let mut result: usize = 0;
    let mut shift: u32 = 0;
    for _ in 0..5 {
        let byte = *buf.get(*pos)?;
        *pos += 1;
        result |= usize::from(byte & 0x7f).checked_shl(shift)?;
        if byte & 0x80 == 0 {
            return Some(result);
        }
        shift += 7;
    }
    None
}

fn read_fat_blk_string<'a>(
    raw_val: u32,
    names: &[&'a str],
    params_data: &'a [u8],
) -> Option<&'a str> {
    let in_names = (raw_val >> 31) == 1;
    let off = usize::try_from(raw_val & 0x7fff_ffff).ok()?;
    if in_names {
        return names.get(off).copied();
    }
    let slice = params_data.get(off..)?;
    let nul = slice.iter().position(|&b| b == 0)?;
    std::str::from_utf8(&slice[..nul]).ok()
}

fn read_fat_blk_int(type_id: u8, val: u32, params_data: &[u8]) -> Option<i64> {
    match type_id {
        0x02 => Some(i64::from(i32::from_le_bytes(val.to_le_bytes()))),
        0x0c => {
            let off = usize::try_from(val).ok()?;
            let bytes = params_data.get(off..off.checked_add(8)?)?;
            Some(i64::from_le_bytes([
                bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            ]))
        }
        _ => None,
    }
}

fn read_fat_blk_uid(type_id: u8, val: u32, names: &[&str], params_data: &[u8]) -> Option<String> {
    match type_id {
        0x01 => read_fat_blk_string(val, names, params_data).and_then(validate_wt_user_id),
        0x02 | 0x0c => {
            let v = read_fat_blk_int(type_id, val, params_data)?;
            (v > 0).then(|| v.to_string())
        }
        _ => None,
    }
}

#[derive(Debug, Default)]
struct RawWrplPlayer {
    wt_user_id: Option<String>,
    nick: Option<String>,
    clan_tag: Option<String>,
    team: Option<i64>,
    squad_id: Option<i64>,
    auto_squad: Option<bool>,
}

/// Extracts `authorUserId`, `author`, and any premade squad (`autoSquad == false`) from an
/// uncompressed FAT BLK (`0x01`) `resultsBLK` appended to local client `.wrpl` replays.
pub fn parse_wrpl_results_blk(blk: &[u8], battle_ended_at_ms: u64) -> Option<WrplReplaySummary> {
    if blk.is_empty() || blk.len() > MAX_WRPL_RESULTS_BLK_BYTES || blk[0] != 0x01 {
        return None;
    }
    let body = &blk[1..];
    let mut pos: usize = 0;

    let own_count = read_uleb128(body, &mut pos)?;
    if own_count > MAX_BLK_NAMES {
        return None;
    }
    let mut names: Vec<&str> = Vec::with_capacity(own_count.min(1024));
    if own_count > 0 {
        let names_size = read_uleb128(body, &mut pos)?;
        let names_buf = body.get(pos..pos.checked_add(names_size)?)?;
        pos += names_size;
        let mut start = 0usize;
        for (idx, &b) in names_buf.iter().enumerate() {
            if b == 0 {
                names.push(std::str::from_utf8(&names_buf[start..idx]).ok()?);
                start = idx + 1;
                if names.len() == own_count {
                    break;
                }
            }
        }
        if names.len() != own_count {
            return None;
        }
    }

    let total_blocks = read_uleb128(body, &mut pos)?;
    let params_count = read_uleb128(body, &mut pos)?;
    let params_data_size = read_uleb128(body, &mut pos)?;
    if total_blocks == 0 || total_blocks > MAX_BLK_BLOCKS {
        return None;
    }

    let params_data = body.get(pos..pos.checked_add(params_data_size)?)?;
    pos += params_data_size;

    let params_info_bytes = params_count.checked_mul(8)?;
    let params_info = body.get(pos..pos.checked_add(params_info_bytes)?)?;
    pos += params_info_bytes;

    let mut author_user_id: Option<String> = None;
    let mut raw_author: Option<String> = None;
    let mut players: Vec<RawWrplPlayer> = Vec::new();
    let mut param_ptr: usize = 0;

    for block_idx in 0..total_blocks {
        let name_id = read_uleb128(body, &mut pos)?;
        let field_count = read_uleb128(body, &mut pos)?;
        let child_count = read_uleb128(body, &mut pos)?;
        if child_count > 0 {
            let _first_child = read_uleb128(body, &mut pos)?;
        }
        if field_count > params_count.saturating_sub(param_ptr) {
            return None;
        }

        let block_name = if block_idx == 0 {
            Some("root")
        } else if name_id > 0 {
            names.get(name_id - 1).copied()
        } else {
            None
        };

        if block_idx == 0 {
            for offset in 0..field_count {
                let base = (param_ptr + offset) * 8;
                let p_name_id = usize::from(params_info[base])
                    | (usize::from(params_info[base + 1]) << 8)
                    | (usize::from(params_info[base + 2]) << 16);
                let type_id = params_info[base + 3];
                let val = u32::from_le_bytes([
                    params_info[base + 4],
                    params_info[base + 5],
                    params_info[base + 6],
                    params_info[base + 7],
                ]);
                let Some(&key) = names.get(p_name_id) else {
                    continue;
                };
                if key == "authorUserId" {
                    if let Some(parsed) = read_fat_blk_uid(type_id, val, &names, params_data) {
                        author_user_id = Some(parsed);
                    }
                } else if key == "author"
                    && type_id == 0x01
                    && let Some(s) = read_fat_blk_string(val, &names, params_data)
                {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        raw_author = Some(trimmed.to_owned());
                    }
                }
            }
        } else if block_name == Some("player") {
            let mut p = RawWrplPlayer::default();
            for offset in 0..field_count {
                let base = (param_ptr + offset) * 8;
                let p_name_id = usize::from(params_info[base])
                    | (usize::from(params_info[base + 1]) << 8)
                    | (usize::from(params_info[base + 2]) << 16);
                let type_id = params_info[base + 3];
                let val = u32::from_le_bytes([
                    params_info[base + 4],
                    params_info[base + 5],
                    params_info[base + 6],
                    params_info[base + 7],
                ]);
                let Some(&key) = names.get(p_name_id) else {
                    continue;
                };
                match key {
                    "userId" => {
                        if let Some(uid) = read_fat_blk_uid(type_id, val, &names, params_data) {
                            p.wt_user_id = Some(uid);
                        }
                    }
                    "name" if type_id == 0x01 => {
                        if let Some(s) = read_fat_blk_string(val, &names, params_data) {
                            let clean = s.trim();
                            if !clean.is_empty() {
                                p.nick = Some(clean.to_owned());
                            }
                        }
                    }
                    "clanTag" if type_id == 0x01 => {
                        if let Some(s) = read_fat_blk_string(val, &names, params_data) {
                            let clean = s.trim();
                            if !clean.is_empty() {
                                p.clan_tag = Some(clean.to_owned());
                            }
                        }
                    }
                    "team" => {
                        p.team = read_fat_blk_int(type_id, val, params_data);
                    }
                    "squadId" => {
                        p.squad_id = read_fat_blk_int(type_id, val, params_data);
                    }
                    "autoSquad" if type_id == 0x09 => {
                        p.auto_squad = Some(val != 0);
                    }
                    _ => {}
                }
            }
            if p.wt_user_id.is_some() {
                players.push(p);
            }
        }

        param_ptr += field_count;
    }

    let wt_user_id = author_user_id?;
    let (clan_tag, nick) = match raw_author.as_deref() {
        Some(raw) => {
            let (tag, n) = split_author_clan_and_nick(raw);
            let clean_nick = (!n.is_empty()).then_some(n);
            (tag, clean_nick)
        }
        None => (None, None),
    };

    let premade_squad = extract_premade_squad_for_author(&wt_user_id, &players, battle_ended_at_ms);
    let battle_mode = infer_replay_mode_from_players(&players, premade_squad.as_ref());

    Some(WrplReplaySummary {
        author: WrplAuthorInfo {
            wt_user_id,
            raw_author,
            clan_tag,
            nick,
        },
        premade_squad,
        battle_mode,
    })
}

fn infer_replay_mode_from_players(
    players: &[RawWrplPlayer],
    premade_squad: Option<&RecentPremadeSquad>,
) -> Option<GameModeCategory> {
    let mut team1 = 0usize;
    let mut team2 = 0usize;
    let mut team1_clans: HashMap<String, usize> = HashMap::new();
    let mut team2_clans: HashMap<String, usize> = HashMap::new();
    for p in players {
        match p.team {
            Some(1) => {
                team1 += 1;
                if let Some(tag) = p
                    .clan_tag
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                {
                    *team1_clans.entry(tag.to_ascii_lowercase()).or_insert(0) += 1;
                }
            }
            Some(2) => {
                team2 += 1;
                if let Some(tag) = p
                    .clan_tag
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                {
                    *team2_clans.entry(tag.to_ascii_lowercase()).or_insert(0) += 1;
                }
            }
            _ => {}
        }
    }
    let t1_max_clan = team1_clans.values().copied().max().unwrap_or(0);
    let t2_max_clan = team2_clans.values().copied().max().unwrap_or(0);
    // 8v8 Squadron Battle signature: <= 8 players per team, >= 5 premade squadmates OR
    // >= 6 players sharing one clan tag on each side.
    if (2..=8).contains(&team1)
        && (2..=8).contains(&team2)
        && (premade_squad.is_some_and(|sq| sq.members.len() >= 5)
            || (t1_max_clan >= 6 && t2_max_clan >= 6))
    {
        return Some(GameModeCategory::SquadronRealistic);
    }
    None
}

fn extract_premade_squad_for_author(
    author_uid: &str,
    players: &[RawWrplPlayer],
    battle_ended_at_ms: u64,
) -> Option<RecentPremadeSquad> {
    let me = players
        .iter()
        .find(|p| p.wt_user_id.as_deref() == Some(author_uid))?;
    let my_squad_id = me.squad_id.filter(|&sid| sid > 0)?;
    // Strictly require premade squads (`autoSquad == false`); random auto-squads disband after battle.
    if me.auto_squad != Some(false) {
        return None;
    }
    let mut members: Vec<RecentPremadeSquadMember> = Vec::new();
    for p in players {
        let Some(uid) = p.wt_user_id.as_deref() else {
            continue;
        };
        if p.squad_id != Some(my_squad_id) {
            continue;
        }
        if let (Some(my_team), Some(their_team)) = (me.team, p.team)
            && my_team != their_team
        {
            continue;
        }
        if p.auto_squad == Some(true) {
            continue;
        }
        if members.iter().any(|m| m.wt_user_id == uid) {
            continue;
        }
        members.push(RecentPremadeSquadMember {
            wt_user_id: uid.to_owned(),
            nick: p.nick.clone(),
            clan_tag: p.clan_tag.clone(),
        });
        if members.len() >= MAX_PREMADE_SQUAD_MEMBERS {
            break;
        }
    }
    if members.len() < 2 {
        return None;
    }
    let mut sorted_uids: Vec<&str> = members.iter().map(|m| m.wt_user_id.as_str()).collect();
    sorted_uids.sort_unstable();
    let squad_key = format!("wrpl:{my_squad_id}:{}", sorted_uids.join(","));
    Some(RecentPremadeSquad {
        squad_key,
        battle_ended_at_ms,
        members,
    })
}

/// Extracts `authorUserId` and `author` from an uncompressed FAT BLK (`0x01`)
/// `resultsBLK` appended to local client `.wrpl` replays.
pub fn parse_wrpl_results_blk_author(blk: &[u8]) -> Option<WrplAuthorInfo> {
    parse_wrpl_results_blk(blk, 0).map(|s| s.author)
}

/// Classifies the response of `GET http://127.0.0.1:<port>/replay/start?uid=<UID>&position=99999`.
///
/// Verified against War Thunder `2.63.0.47` (`WebUIReplay`):
/// - `400` + `invalid position` / `bad request`: `uid` matched live in-memory user ID, aborted before replay start;
/// - `403` + `invalid user`: `uid` did not match the currently logged-in account;
/// - `403` + `not logged in`: client is on the login screen;
/// - `503`: battle loading/in progress or replay currently playing;
/// - `501`: replay playback unsupported.
pub fn classify_replay_start_probe(http_status: u16, body: &str) -> ReplayStartProbeResult {
    let status_text = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("status")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();

    match http_status {
        400 => {
            // Require explicit War Thunder JSON `"status"` text so non-WT services on port 9222
            // (e.g. Chrome/VS Code DevTools returning an empty/HTML 400) never verify as live WT.
            if status_text == "invalid position" || status_text == "bad request" {
                ReplayStartProbeResult::Matched
            } else {
                ReplayStartProbeResult::Unreachable
            }
        }
        403 => {
            if status_text == "not logged in" {
                ReplayStartProbeResult::NotLoggedIn
            } else if status_text == "invalid user" {
                ReplayStartProbeResult::WrongUser
            } else {
                ReplayStartProbeResult::Unreachable
            }
        }
        503 => ReplayStartProbeResult::BusyInBattleOrReplay,
        501 => ReplayStartProbeResult::NotSupported,
        _ => ReplayStartProbeResult::Unreachable,
    }
}

/// Deduplicates and orders candidate `wt_user_id`s by source priority and modification time.
pub fn rank_candidates(candidates: Vec<WtIdentityCandidate>) -> Vec<WtIdentityCandidate> {
    let mut best_by_uid: HashMap<String, WtIdentityCandidate> = HashMap::new();
    for cand in candidates {
        let Some(uid) = validate_wt_user_id(&cand.wt_user_id) else {
            continue;
        };
        let normalized = WtIdentityCandidate {
            wt_user_id: uid.clone(),
            ..cand
        };
        match best_by_uid.get_mut(&uid) {
            Some(existing) => {
                let incoming_better = normalized.source.priority_rank()
                    < existing.source.priority_rank()
                    || (normalized.source.priority_rank() == existing.source.priority_rank()
                        && normalized.modified_ms > existing.modified_ms);
                if incoming_better {
                    let preserved_streamer = normalized.streamer_mode.or(existing.streamer_mode);
                    let preserved_mode = normalized.hangar_game_mode.or(existing.hangar_game_mode);
                    let preserved_mode_raw = normalized
                        .hangar_game_mode_raw
                        .clone()
                        .or_else(|| existing.hangar_game_mode_raw.clone());
                    let merged_hues = SquadPaletteHues {
                        squad_hue_deg: normalized
                            .squad_hues
                            .squad_hue_deg
                            .or(existing.squad_hues.squad_hue_deg),
                        ally_hue_deg: normalized
                            .squad_hues
                            .ally_hue_deg
                            .or(existing.squad_hues.ally_hue_deg),
                        enemy_hue_deg: normalized
                            .squad_hues
                            .enemy_hue_deg
                            .or(existing.squad_hues.enemy_hue_deg),
                    };
                    let max_mtime = existing.modified_ms.max(normalized.modified_ms);
                    *existing = normalized;
                    existing.streamer_mode = preserved_streamer;
                    existing.squad_hues = merged_hues;
                    existing.hangar_game_mode = preserved_mode;
                    existing.hangar_game_mode_raw = preserved_mode_raw;
                    existing.modified_ms = max_mtime;
                } else {
                    if existing.streamer_mode.is_none() {
                        existing.streamer_mode = normalized.streamer_mode;
                    }
                    if existing.hangar_game_mode.is_none() {
                        existing.hangar_game_mode = normalized.hangar_game_mode;
                        existing.hangar_game_mode_raw = normalized.hangar_game_mode_raw;
                    }
                    if existing.squad_hues.squad_hue_deg.is_none() {
                        existing.squad_hues.squad_hue_deg = normalized.squad_hues.squad_hue_deg;
                    }
                    if existing.squad_hues.ally_hue_deg.is_none() {
                        existing.squad_hues.ally_hue_deg = normalized.squad_hues.ally_hue_deg;
                    }
                    if existing.squad_hues.enemy_hue_deg.is_none() {
                        existing.squad_hues.enemy_hue_deg = normalized.squad_hues.enemy_hue_deg;
                    }
                    existing.modified_ms = existing.modified_ms.max(normalized.modified_ms);
                }
            }
            None => {
                best_by_uid.insert(uid, normalized);
            }
        }
    }

    let mut ranked: Vec<WtIdentityCandidate> = best_by_uid.into_values().collect();
    ranked.sort_by(|a, b| {
        a.source
            .priority_rank()
            .cmp(&b.source.priority_rank())
            .then_with(|| b.modified_ms.cmp(&a.modified_ms))
            .then_with(|| a.wt_user_id.cmp(&b.wt_user_id))
    });
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_uleb(buf: &mut Vec<u8>, mut val: usize) {
        loop {
            let mut b = u8::try_from(val & 0x7f).expect("7-bit mask fits u8");
            val >>= 7;
            if val != 0 {
                b |= 0x80;
            }
            buf.push(b);
            if val == 0 {
                break;
            }
        }
    }

    /// Encodes a minimal valid uncompressed FAT BLK (`0x01`) with string root fields.
    fn encode_test_fat_blk(fields: &[(&str, &str)]) -> Vec<u8> {
        let mut names_bytes = Vec::new();
        for (k, _) in fields {
            names_bytes.extend_from_slice(k.as_bytes());
            names_bytes.push(0);
        }
        let mut params_data = Vec::new();
        let mut params_info = Vec::new();
        for (idx, (_, v)) in fields.iter().enumerate() {
            let off = u32::try_from(params_data.len()).unwrap();
            params_data.extend_from_slice(v.as_bytes());
            params_data.push(0);
            let idx_bytes = u32::try_from(idx)
                .expect("field index fits u32")
                .to_le_bytes();
            params_info.extend_from_slice(&idx_bytes[..3]);
            params_info.push(0x01); // STRING
            params_info.extend_from_slice(&off.to_le_bytes());
        }

        let mut out = vec![0x01];
        push_uleb(&mut out, fields.len());
        push_uleb(&mut out, names_bytes.len());
        out.extend_from_slice(&names_bytes);
        push_uleb(&mut out, 1); // 1 block (root)
        push_uleb(&mut out, fields.len());
        push_uleb(&mut out, params_data.len());
        out.extend_from_slice(&params_data);
        out.extend_from_slice(&params_info);
        // Root block descriptor: name_id=0, field_count=fields.len(), child_count=0
        push_uleb(&mut out, 0);
        push_uleb(&mut out, fields.len());
        push_uleb(&mut out, 0);
        out
    }

    #[test]
    fn parses_lastlogin_last_uid_and_streamer_mode() {
        assert_eq!(
            parse_lastlogin_blk("uid:i64=82922922\r\n").as_deref(),
            Some("82922922")
        );
        assert_eq!(
            parse_lastlogin_blk("  uid:t=\"158058688\" \n").as_deref(),
            Some("158058688")
        );
        assert_eq!(parse_lastlogin_blk("uid:i64=0\n"), None);
        assert_eq!(parse_lastlogin_blk("other:i64=123\n"), None);

        assert_eq!(
            parse_last_uid_bytes(b"82922922\0").as_deref(),
            Some("82922922")
        );
        assert_eq!(parse_last_uid_bytes(b"\0\0"), None);
        assert_eq!(parse_last_uid_bytes(b"notanumber\0"), None);

        assert_eq!(
            parse_machine_blk_streamer_mode("  USEROPT_DISPLAY_MY_REAL_NICK:b=no\r\n"),
            Some(true)
        );
        assert_eq!(
            parse_machine_blk_streamer_mode("  USEROPT_DISPLAY_MY_REAL_NICK:b=yes\n"),
            Some(false)
        );
        assert_eq!(parse_machine_blk_streamer_mode("controls{}\n"), None);

        let hues = parse_machine_blk_squad_hues(
            "  hueSquad:p3=472, -1, -1\r\n  hueAlly:p3=215, -1, -1\n  hueEnemy:p3=-1, -1, -1\n",
        );
        assert_eq!(hues.squad_hue_deg, Some(112));
        assert_eq!(hues.ally_hue_deg, Some(215));
        assert_eq!(hues.enemy_hue_deg, None);
    }

    #[test]
    fn parses_steam_library_vdf_paths() {
        let vdf = r#"
"libraryfolders"
{
    "0"
    {
        "path"		"C:\\Program Files (x86)\\Steam"
    }
    "1"
    {
        "path"		"/mnt/games/SteamLibrary"
    }
}
"#;
        assert_eq!(
            parse_steam_library_paths(vdf),
            vec![
                "C:\\Program Files (x86)\\Steam".to_owned(),
                "/mnt/games/SteamLibrary".to_owned()
            ]
        );
    }

    #[test]
    fn splits_author_clan_tags_without_breaking_console_nicks() {
        assert_eq!(
            split_author_clan_and_nick("┾SQDN1┿ player1"),
            (Some("┾SQDN1┿".to_owned()), "player1".to_owned())
        );
        assert_eq!(
            split_author_clan_and_nick("[SQDN2] player2"),
            (Some("[SQDN2]".to_owned()), "player2".to_owned())
        );
        assert_eq!(
            split_author_clan_and_nick("=123= player3 name@live"),
            (Some("=123=".to_owned()), "player3 name@live".to_owned())
        );
        assert_eq!(
            split_author_clan_and_nick("player3 name@live"),
            (None, "player3 name@live".to_owned())
        );
        assert_eq!(
            split_author_clan_and_nick("player4"),
            (None, "player4".to_owned())
        );
    }

    #[test]
    fn parses_wrpl_header_offset_and_fat_blk_author() {
        let mut header = vec![0u8; 700];
        header[..4].copy_from_slice(&WRPL_MAGIC);
        header[684..688].copy_from_slice(&4_209_224_i32.to_le_bytes());
        assert_eq!(
            parse_client_wrpl_header_results_offset(&header),
            Some(4_209_224)
        );

        header[684..688].copy_from_slice(&0_i32.to_le_bytes());
        assert_eq!(parse_client_wrpl_header_results_offset(&header), None);

        let blk = encode_test_fat_blk(&[
            ("timePlayed", "412"),
            ("authorUserId", "82922922"),
            ("author", "┾SQDN1┿ player1"),
        ]);
        let author = parse_wrpl_results_blk_author(&blk).expect("author parsed");
        assert_eq!(author.wt_user_id, "82922922");
        assert_eq!(author.clan_tag.as_deref(), Some("┾SQDN1┿"));
        assert_eq!(author.nick.as_deref(), Some("player1"));
        assert_eq!(author.raw_author.as_deref(), Some("┾SQDN1┿ player1"));
    }

    #[test]
    fn classifies_replay_start_live_oracle_responses() {
        assert_eq!(
            classify_replay_start_probe(400, r#"{"status":"invalid position", "version":101431}"#),
            ReplayStartProbeResult::Matched
        );
        assert_eq!(
            classify_replay_start_probe(400, r#"{"status":"bad request", "version":101431}"#),
            ReplayStartProbeResult::Matched
        );
        assert_eq!(
            classify_replay_start_probe(403, r#"{"status":"invalid user", "version":101431}"#),
            ReplayStartProbeResult::WrongUser
        );
        assert_eq!(
            classify_replay_start_probe(403, r#"{"status":"not logged in", "version":101431}"#),
            ReplayStartProbeResult::NotLoggedIn
        );
        assert_eq!(
            classify_replay_start_probe(
                503,
                r#"{"status":"game is loading or in progress", "version":101431}"#
            ),
            ReplayStartProbeResult::BusyInBattleOrReplay
        );
        assert_eq!(
            classify_replay_start_probe(501, r#"{"status":"not supported", "version":101431}"#),
            ReplayStartProbeResult::NotSupported
        );
    }

    #[test]
    fn ranks_lastlogin_strictly_ahead_of_stale_last_uid_and_merges_metadata() {
        let ranked = rank_candidates(vec![
            WtIdentityCandidate {
                wt_user_id: "82922922".to_owned(),
                source: LocalWtIdentitySource::SavesLastUid,
                saves_root: None,
                modified_ms: 9_000,
                streamer_mode: Some(false),
                squad_hues: SquadPaletteHues::default(),
                hangar_game_mode: None,
                hangar_game_mode_raw: None,
            },
            WtIdentityCandidate {
                wt_user_id: "158058688".to_owned(),
                source: LocalWtIdentitySource::SavesLastLogin,
                saves_root: None,
                modified_ms: 5_000,
                streamer_mode: None,
                squad_hues: SquadPaletteHues::default(),
                hangar_game_mode: None,
                hangar_game_mode_raw: None,
            },
            WtIdentityCandidate {
                wt_user_id: "158058688".to_owned(),
                source: LocalWtIdentitySource::SavesDirMtime,
                saves_root: None,
                modified_ms: 6_000,
                streamer_mode: Some(true),
                squad_hues: SquadPaletteHues {
                    squad_hue_deg: Some(112),
                    ally_hue_deg: None,
                    enemy_hue_deg: None,
                },
                hangar_game_mode: Some(GameModeCategory::SquadronRealistic),
                hangar_game_mode_raw: Some("clan_battles_realistic".to_owned()),
            },
        ]);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].wt_user_id, "158058688");
        assert_eq!(ranked[0].source, LocalWtIdentitySource::SavesLastLogin);
        assert_eq!(ranked[0].streamer_mode, Some(true));
        assert_eq!(ranked[0].squad_hues.squad_hue_deg, Some(112));
        assert_eq!(ranked[0].modified_ms, 6_000);
        assert_eq!(ranked[1].wt_user_id, "82922922");
    }

    #[test]
    fn extracts_premade_squad_from_fat_blk_and_ignores_auto_squad() {
        enum TestVal<'a> {
            Str(&'a str),
            Int(i32),
            Bool(bool),
        }

        fn build_replay_blk<'a>(
            root_fields: &[(&'a str, TestVal<'a>)],
            player_blocks: &[&[(&'a str, TestVal<'a>)]],
        ) -> Vec<u8> {
            let mut names: Vec<&'a str> = Vec::new();
            let mut intern = |s: &'a str| -> usize {
                if let Some(pos) = names.iter().position(|&n| n == s) {
                    pos
                } else {
                    names.push(s);
                    names.len() - 1
                }
            };
            let player_name_idx = intern("player");
            for (k, _) in root_fields {
                intern(k);
            }
            for blk in player_blocks {
                for (k, _) in *blk {
                    intern(k);
                }
            }
            let mut names_bytes = Vec::new();
            for n in &names {
                names_bytes.extend_from_slice(n.as_bytes());
                names_bytes.push(0);
            }

            let mut params_data = Vec::new();
            let mut params_info = Vec::new();
            let mut push_param = |k: &str, v: &TestVal<'_>| {
                let idx = names.iter().position(|&n| n == k).unwrap();
                let idx_bytes = u32::try_from(idx).unwrap().to_le_bytes();
                params_info.extend_from_slice(&idx_bytes[..3]);
                match *v {
                    TestVal::Str(s) => {
                        let off = u32::try_from(params_data.len()).unwrap();
                        params_data.extend_from_slice(s.as_bytes());
                        params_data.push(0);
                        params_info.push(0x01);
                        params_info.extend_from_slice(&off.to_le_bytes());
                    }
                    TestVal::Int(n) => {
                        params_info.push(0x02);
                        params_info.extend_from_slice(&n.to_le_bytes());
                    }
                    TestVal::Bool(b) => {
                        params_info.push(0x09);
                        params_info.extend_from_slice(&u32::from(b).to_le_bytes());
                    }
                }
            };
            for (k, v) in root_fields {
                push_param(k, v);
            }
            for blk in player_blocks {
                for (k, v) in *blk {
                    push_param(k, v);
                }
            }

            let total_params =
                root_fields.len() + player_blocks.iter().map(|b| b.len()).sum::<usize>();
            let mut out = vec![0x01];
            push_uleb(&mut out, names.len());
            push_uleb(&mut out, names_bytes.len());
            out.extend_from_slice(&names_bytes);
            push_uleb(&mut out, 1 + player_blocks.len());
            push_uleb(&mut out, total_params);
            push_uleb(&mut out, params_data.len());
            out.extend_from_slice(&params_data);
            out.extend_from_slice(&params_info);

            // Root block descriptor
            push_uleb(&mut out, 0);
            push_uleb(&mut out, root_fields.len());
            push_uleb(&mut out, player_blocks.len());
            if !player_blocks.is_empty() {
                push_uleb(&mut out, 1);
            }
            // Player child blocks
            for blk in player_blocks {
                push_uleb(&mut out, player_name_idx + 1);
                push_uleb(&mut out, blk.len());
                push_uleb(&mut out, 0);
            }
            out
        }

        let premade_blk = build_replay_blk(
            &[
                ("authorUserId", TestVal::Str("82922922")),
                ("author", TestVal::Str("┾SQDN1┿ player1")),
            ],
            &[
                &[
                    ("userId", TestVal::Str("82922922")),
                    ("name", TestVal::Str("player1")),
                    ("clanTag", TestVal::Str("┾SQDN1┿")),
                    ("team", TestVal::Int(1)),
                    ("squadId", TestVal::Int(4096)),
                    ("autoSquad", TestVal::Bool(false)),
                ],
                &[
                    ("userId", TestVal::Str("158058688")),
                    ("name", TestVal::Str("player2")),
                    ("clanTag", TestVal::Str("┾SQDN1┿")),
                    ("team", TestVal::Int(1)),
                    ("squadId", TestVal::Int(4096)),
                    ("autoSquad", TestVal::Bool(false)),
                ],
                &[
                    ("userId", TestVal::Str("9990001")),
                    ("name", TestVal::Str("player3")),
                    ("team", TestVal::Int(1)),
                    ("squadId", TestVal::Int(1)),
                    ("autoSquad", TestVal::Bool(true)),
                ],
            ],
        );
        let summary =
            parse_wrpl_results_blk(&premade_blk, 1_797_400_000_000).expect("replay summary parsed");
        assert_eq!(summary.author.wt_user_id, "82922922");
        let squad = summary.premade_squad.expect("premade squad detected");
        assert_eq!(squad.battle_ended_at_ms, 1_797_400_000_000);
        assert_eq!(squad.members.len(), 2);
        assert_eq!(squad.squad_key, "wrpl:4096:158058688,82922922");

        // Random autoSquad == true must NOT be emitted as a premade squad.
        let auto_blk = build_replay_blk(
            &[("authorUserId", TestVal::Str("82922922"))],
            &[
                &[
                    ("userId", TestVal::Str("82922922")),
                    ("team", TestVal::Int(1)),
                    ("squadId", TestVal::Int(2)),
                    ("autoSquad", TestVal::Bool(true)),
                ],
                &[
                    ("userId", TestVal::Str("77777")),
                    ("team", TestVal::Int(1)),
                    ("squadId", TestVal::Int(2)),
                    ("autoSquad", TestVal::Bool(true)),
                ],
            ],
        );
        let auto_summary = parse_wrpl_results_blk(&auto_blk, 1_797_400_000_000).expect("parsed");
        assert!(auto_summary.premade_squad.is_none());
    }
}
