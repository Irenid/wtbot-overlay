//! War Thunder game-mode taxonomy, multi-signal mode classification (Hangar self,
//! Hangar squad leader, and live Battle), local `.blk`/`.wrpl` mode parsers, and
//! `/hudmsg` respawn detection.
//!
//! Strictly `#![forbid(unsafe_code)]`, zero network/disk I/O, zero process-memory reads.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::wt8111::{
    HudMsgKind, LocalHudMessage, LocalMapInfo, LocalMapObjectsSummary, LocalVehicleTelemetry,
    classify_hud_message,
};

/// Broad War Thunder difficulty ruleset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BattleDifficulty {
    Arcade,
    Realistic,
    Simulator,
    Custom,
    #[default]
    Unknown,
}

impl BattleDifficulty {
    /// Parses a War Thunder difficulty string (e.g. `"arcade"`, `"realistic"`, `"historical"`,
    /// `"hardcore"`, `"simulation"`, `"custom"`).
    #[must_use]
    pub fn from_wt_str(raw: &str) -> Self {
        let lower = raw.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return Self::Unknown;
        }
        if lower.contains("sim") || lower.contains("hardcore") || lower == "sb" {
            Self::Simulator
        } else if lower.contains("real") || lower.contains("hist") || lower == "rb" {
            Self::Realistic
        } else if lower.contains("arc") || lower == "ab" {
            Self::Arcade
        } else if lower.contains("custom") {
            Self::Custom
        } else {
            Self::Unknown
        }
    }

    /// Decodes the low-nibble difficulty code from a `.wrpl` header byte (`offset 688`).
    ///
    /// War Thunder encodes `0` = Arcade, `5` = Realistic, `10` = Simulator, `15` = Custom
    /// in the low 4 bits (`byte & 0x0f`), with older builds occasionally using `0/1/2`.
    #[must_use]
    pub const fn from_wrpl_byte(byte: u8) -> Self {
        match byte & 0x0f {
            0 => Self::Arcade,
            1 | 5 => Self::Realistic,
            2 | 10 => Self::Simulator,
            15 => Self::Custom,
            _ => Self::Unknown,
        }
    }

    #[must_use]
    pub const fn short_label(self, is_ru: bool) -> &'static str {
        match (self, is_ru) {
            (Self::Arcade, true) => "АБ",
            (Self::Arcade, false) => "AB",
            (Self::Realistic, true) => "РБ",
            (Self::Realistic, false) => "RB",
            (Self::Simulator, true) => "СБ",
            (Self::Simulator, false) => "SB",
            (Self::Custom, true) => "Польз.",
            (Self::Custom, false) => "Custom",
            (Self::Unknown, _) => "?",
        }
    }
}

/// Primary combat domain for a War Thunder game mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BattleDomain {
    Ground,
    Air,
    Naval,
    Helicopter,
    Mixed,
    #[default]
    Unknown,
}

/// Canonical War Thunder game mode category used across detection, server sync,
/// SRE feature gating, profile routing rules, and per-element `VisibilityRule`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameModeCategory {
    SquadronRealistic,
    SquadronArcade,
    GroundRealistic,
    GroundArcade,
    GroundSimulator,
    AirRealistic,
    AirArcade,
    AirSimulator,
    NavalRealistic,
    NavalArcade,
    HelicopterPve,
    CustomBattle,
    TestDrive,
    Replay,
    #[default]
    Unknown,
}

impl GameModeCategory {
    /// All concrete selectable modes in canonical UI order (excludes `Unknown`).
    pub const ALL_SELECTABLE: &'static [Self] = &[
        Self::SquadronRealistic,
        Self::SquadronArcade,
        Self::GroundRealistic,
        Self::GroundArcade,
        Self::GroundSimulator,
        Self::AirRealistic,
        Self::AirArcade,
        Self::AirSimulator,
        Self::NavalRealistic,
        Self::NavalArcade,
        Self::HelicopterPve,
        Self::CustomBattle,
        Self::TestDrive,
        Self::Replay,
    ];

    /// Stable `snake_case` identifier matching Protocol v1.4 wire strings.
    #[must_use]
    pub const fn wire_id(self) -> &'static str {
        match self {
            Self::SquadronRealistic => "squadron_realistic",
            Self::SquadronArcade => "squadron_arcade",
            Self::GroundRealistic => "ground_realistic",
            Self::GroundArcade => "ground_arcade",
            Self::GroundSimulator => "ground_simulator",
            Self::AirRealistic => "air_realistic",
            Self::AirArcade => "air_arcade",
            Self::AirSimulator => "air_simulator",
            Self::NavalRealistic => "naval_realistic",
            Self::NavalArcade => "naval_arcade",
            Self::HelicopterPve => "helicopter_pve",
            Self::CustomBattle => "custom_battle",
            Self::TestDrive => "test_drive",
            Self::Replay => "replay",
            Self::Unknown => "unknown",
        }
    }

    /// Parses a Protocol v1.4 `wire_id`.
    #[must_use]
    pub fn from_wire_id(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "squadron_realistic" | "sre" => Self::SquadronRealistic,
            "squadron_arcade" | "sab" => Self::SquadronArcade,
            "ground_realistic" | "grb" => Self::GroundRealistic,
            "ground_arcade" | "gab" => Self::GroundArcade,
            "ground_simulator" | "gsb" => Self::GroundSimulator,
            "air_realistic" | "arb" => Self::AirRealistic,
            "air_arcade" | "aab" => Self::AirArcade,
            "air_simulator" | "asb" => Self::AirSimulator,
            "naval_realistic" | "nrb" => Self::NavalRealistic,
            "naval_arcade" | "nab" => Self::NavalArcade,
            "helicopter_pve" | "heli_pve" => Self::HelicopterPve,
            "custom_battle" | "custom" => Self::CustomBattle,
            "test_drive" | "test_flight" => Self::TestDrive,
            "replay" => Self::Replay,
            _ => Self::Unknown,
        }
    }

    /// Maps a raw War Thunder matching / BLK / event mode identifier into a canonical category.
    #[must_use]
    pub fn from_wt_mode_string(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Self::Unknown;
        }
        let direct = Self::from_wire_id(trimmed);
        if direct != Self::Unknown {
            return direct;
        }
        let lower = trimmed.to_ascii_lowercase();

        // Test drive / replay
        if lower.contains("test_drive")
            || lower.contains("test_flight")
            || lower.contains("test_sail")
            || lower.contains("testdrive")
        {
            return Self::TestDrive;
        }
        if lower == "replay" || lower.contains("replay_mode") {
            return Self::Replay;
        }

        // Squadron battles (clan_battles_realistic, clan_battles_arcade, clanDuel, etc.)
        // Exclude World War (`world_war` / `ww_clans`) and Squadron Vehicles UI strings.
        let is_world_war =
            lower.contains("world_war") || lower.contains("worldwar") || lower.starts_with("ww_");
        if !is_world_war
            && (lower.contains("clan_battle")
                || lower.contains("clanduel")
                || lower.contains("clan_duel")
                || lower.contains("squadron_battle")
                || lower.starts_with("sre_"))
        {
            // War Thunder `global.blk` uses `clan_battles_1_e` for Squadron Arcade
            // and `clan_battles_2_e` for Squadron Realistic (SRE).
            let is_arcade_sre = lower.contains("arcade")
                || lower.ends_with("_ab")
                || (!lower.contains("realistic")
                    && !lower.contains("historical")
                    && (lower.contains("clan_battles_1_e")
                        || lower.contains("clan_battle_1_e")
                        || lower == "clan_battles_1"
                        || lower.contains("clan_battles_0_e")
                        || lower == "clan_battles_0"));
            return if is_arcade_sre {
                Self::SquadronArcade
            } else {
                Self::SquadronRealistic
            };
        }

        // Custom / Tournament / World War
        if is_world_war
            || lower.contains("custom_battle")
            || lower.contains("skirmish")
            || lower.contains("tournament")
            || lower.contains("tss_")
        {
            return Self::CustomBattle;
        }

        // Helicopter PvE / Assault PvE
        if lower.contains("helicopter")
            || lower.contains("heli_pve")
            || lower.contains("heli_event")
            || lower.contains("pve_main_heli")
        {
            return Self::HelicopterPve;
        }

        // Naval (ship_event_in_random_battles_*, naval_*, boat_*)
        if lower.contains("ship") || lower.contains("naval") || lower.contains("boat") {
            return if lower.contains("realistic")
                || lower.contains("historical")
                || lower.ends_with("_rb")
            {
                Self::NavalRealistic
            } else {
                Self::NavalArcade
            };
        }

        // Ground (tank_event_in_random_battles_*, tank_*, ground_*, air_ground_*)
        if lower.contains("tank")
            || lower.contains("ground")
            || lower.contains("armored")
            || lower.contains("combined")
        {
            return if lower.contains("sim")
                || lower.contains("hardcore")
                || lower.contains("fullreal")
                || lower.ends_with("_sb")
            {
                Self::GroundSimulator
            } else if lower.contains("real") || lower.contains("hist") || lower.ends_with("_rb") {
                Self::GroundRealistic
            } else if lower.contains("arc") || lower.ends_with("_ab") {
                Self::GroundArcade
            } else {
                Self::GroundRealistic
            };
        }

        // Air (air_arcade, air_realistic, air_simulation, air_enduring_confrontation, custom_mode_fullreal)
        if lower.contains("air_")
            || lower.starts_with("air")
            || lower.contains("aviation")
            || lower.contains("plane")
            || lower.contains("enduring_confrontation")
            || lower.contains("fullreal")
        {
            return if lower.contains("sim")
                || lower.contains("hardcore")
                || lower.contains("enduring")
                || lower.contains("fullreal")
                || lower.ends_with("_sb")
            {
                Self::AirSimulator
            } else if lower.contains("real") || lower.contains("hist") || lower.ends_with("_rb") {
                Self::AirRealistic
            } else if lower.contains("arc") || lower.ends_with("_ab") {
                Self::AirArcade
            } else {
                Self::AirRealistic
            };
        }

        Self::Unknown
    }

    #[must_use]
    pub const fn difficulty(self) -> BattleDifficulty {
        match self {
            Self::SquadronRealistic
            | Self::GroundRealistic
            | Self::AirRealistic
            | Self::NavalRealistic => BattleDifficulty::Realistic,
            Self::SquadronArcade
            | Self::GroundArcade
            | Self::AirArcade
            | Self::NavalArcade
            | Self::HelicopterPve => BattleDifficulty::Arcade,
            Self::GroundSimulator | Self::AirSimulator => BattleDifficulty::Simulator,
            Self::CustomBattle => BattleDifficulty::Custom,
            Self::TestDrive | Self::Replay | Self::Unknown => BattleDifficulty::Unknown,
        }
    }

    #[must_use]
    pub const fn domain(self) -> BattleDomain {
        match self {
            Self::SquadronRealistic
            | Self::SquadronArcade
            | Self::GroundRealistic
            | Self::GroundArcade
            | Self::GroundSimulator => BattleDomain::Ground,
            Self::AirRealistic | Self::AirArcade | Self::AirSimulator => BattleDomain::Air,
            Self::NavalRealistic | Self::NavalArcade => BattleDomain::Naval,
            Self::HelicopterPve => BattleDomain::Helicopter,
            Self::CustomBattle => BattleDomain::Mixed,
            Self::TestDrive | Self::Replay | Self::Unknown => BattleDomain::Unknown,
        }
    }

    /// `true` strictly for 8v8 no-respawn Squadron Battles (SRE / SAB).
    #[must_use]
    pub const fn is_squadron_battle(self) -> bool {
        matches!(self, Self::SquadronRealistic | Self::SquadronArcade)
    }

    /// `true` for standard Random Multiplayer battles (Ground/Air/Naval AB/RB/SB, Heli `PvE`).
    #[must_use]
    pub const fn is_random_battle(self) -> bool {
        matches!(
            self,
            Self::GroundRealistic
                | Self::GroundArcade
                | Self::GroundSimulator
                | Self::AirRealistic
                | Self::AirArcade
                | Self::AirSimulator
                | Self::NavalRealistic
                | Self::NavalArcade
                | Self::HelicopterPve
        )
    }

    /// `true` for single-spawn / no-respawn modes (SRE, SAB, Air RB).
    #[must_use]
    pub const fn is_no_respawn(self) -> bool {
        matches!(
            self,
            Self::SquadronRealistic | Self::SquadronArcade | Self::AirRealistic
        )
    }

    /// Standard team size for this mode when fixed by game rules (`8` in SRE/SAB, `16` in Random).
    #[must_use]
    pub const fn expected_team_size(self) -> Option<u8> {
        match self {
            Self::SquadronRealistic | Self::SquadronArcade => Some(8),
            Self::GroundRealistic
            | Self::GroundArcade
            | Self::GroundSimulator
            | Self::AirRealistic
            | Self::AirArcade
            | Self::AirSimulator
            | Self::NavalRealistic
            | Self::NavalArcade => Some(16),
            Self::HelicopterPve => Some(10),
            Self::TestDrive => Some(1),
            Self::CustomBattle | Self::Replay | Self::Unknown => None,
        }
    }

    /// `true` when automatic `Tab` scoreboard scouting is appropriate.
    #[must_use]
    pub const fn allows_auto_scout(self) -> bool {
        self.is_squadron_battle()
    }

    #[must_use]
    pub const fn short_label(self, is_ru: bool) -> &'static str {
        match (self, is_ru) {
            (Self::SquadronRealistic, true) => "Полковые РБ",
            (Self::SquadronRealistic, false) => "SRE (RB)",
            (Self::SquadronArcade, true) => "Полковые АБ",
            (Self::SquadronArcade, false) => "SAB (AB)",
            (Self::GroundRealistic, true) => "Танки РБ",
            (Self::GroundRealistic, false) => "Ground RB",
            (Self::GroundArcade, true) => "Танки АБ",
            (Self::GroundArcade, false) => "Ground AB",
            (Self::GroundSimulator, true) => "Танки СБ",
            (Self::GroundSimulator, false) => "Ground SB",
            (Self::AirRealistic, true) => "Авиа РБ",
            (Self::AirRealistic, false) => "Air RB",
            (Self::AirArcade, true) => "Авиа АБ",
            (Self::AirArcade, false) => "Air AB",
            (Self::AirSimulator, true) => "Авиа СБ",
            (Self::AirSimulator, false) => "Air SB",
            (Self::NavalRealistic, true) => "Флот РБ",
            (Self::NavalRealistic, false) => "Naval RB",
            (Self::NavalArcade, true) => "Флот АБ",
            (Self::NavalArcade, false) => "Naval AB",
            (Self::HelicopterPve, true) => "Вертолёты PvE",
            (Self::HelicopterPve, false) => "Heli PvE",
            (Self::CustomBattle, true) => "Полигон / Событие",
            (Self::CustomBattle, false) => "Custom / Event",
            (Self::TestDrive, true) => "Пробный выезд",
            (Self::TestDrive, false) => "Test Drive",
            (Self::Replay, true) => "Повтор",
            (Self::Replay, false) => "Replay",
            (Self::Unknown, true) => "Не определён",
            (Self::Unknown, false) => "Unknown",
        }
    }

    #[must_use]
    pub const fn display_label(self, is_ru: bool) -> &'static str {
        match (self, is_ru) {
            (Self::SquadronRealistic, true) => "Полковые реалистичные бои (8v8)",
            (Self::SquadronRealistic, false) => "Squadron Realistic Battles (8v8)",
            (Self::SquadronArcade, true) => "Полковые аркадные бои (8v8)",
            (Self::SquadronArcade, false) => "Squadron Arcade Battles (8v8)",
            (Self::GroundRealistic, true) => "Танковые реалистичные бои",
            (Self::GroundRealistic, false) => "Ground Realistic Battles",
            (Self::GroundArcade, true) => "Танковые аркадные бои",
            (Self::GroundArcade, false) => "Ground Arcade Battles",
            (Self::GroundSimulator, true) => "Танковые симуляторные бои",
            (Self::GroundSimulator, false) => "Ground Simulator Battles",
            (Self::AirRealistic, true) => "Воздушные реалистичные бои",
            (Self::AirRealistic, false) => "Air Realistic Battles",
            (Self::AirArcade, true) => "Воздушные аркадные бои",
            (Self::AirArcade, false) => "Air Arcade Battles",
            (Self::AirSimulator, true) => "Воздушные симуляторные бои",
            (Self::AirSimulator, false) => "Air Simulator Battles",
            (Self::NavalRealistic, true) => "Морские реалистичные бои",
            (Self::NavalRealistic, false) => "Naval Realistic Battles",
            (Self::NavalArcade, true) => "Морские аркадные бои",
            (Self::NavalArcade, false) => "Naval Arcade Battles",
            (Self::HelicopterPve, true) => "Вертолётные PvE бои",
            (Self::HelicopterPve, false) => "Helicopter PvE",
            (Self::CustomBattle, true) => "Пользовательские бои / Событие",
            (Self::CustomBattle, false) => "Custom Battles / Event",
            (Self::TestDrive, true) => "Пробный выезд / вылет",
            (Self::TestDrive, false) => "Test Drive / Flight",
            (Self::Replay, true) => "Просмотр повтора",
            (Self::Replay, false) => "Replay Playback",
            (Self::Unknown, true) => "Обычный / не определён",
            (Self::Unknown, false) => "Standard / Unknown",
        }
    }
}

/// Signal source that produced a game-mode determination.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModeDetectionSource {
    ManualOverride,
    BattleReplayStatus,
    BattleTestDrive,
    BattleScoreboardOcr,
    BattleWrplHeader,
    BattleMapAndHudMsg,
    SquadLeaderPresence,
    SquadLeaderMsquad,
    SquadLeaderOverlay,
    LocalHangarBlk,
    RecentReplayContinuity,
    ServerResolved,
    #[default]
    #[serde(other)]
    Fallback,
}

impl ModeDetectionSource {
    #[must_use]
    pub const fn short_label(self, is_ru: bool) -> &'static str {
        match (self, is_ru) {
            (Self::ManualOverride, true) => "Вручную",
            (Self::ManualOverride, false) => "Manual",
            (Self::BattleReplayStatus, true) => "Повтор 8111",
            (Self::BattleReplayStatus, false) => "8111 Replay",
            (Self::BattleTestDrive, true) => "Пробный 8111",
            (Self::BattleTestDrive, false) => "8111 Test",
            (Self::BattleScoreboardOcr, _) => "Tab OCR",
            (Self::BattleWrplHeader, true) => "WRPL боя",
            (Self::BattleWrplHeader, false) => "Live WRPL",
            (Self::BattleMapAndHudMsg, true) => "Карта/бой 8111",
            (Self::BattleMapAndHudMsg, false) => "8111 Battle",
            (Self::SquadLeaderPresence, true) => "Лидер (очередь)",
            (Self::SquadLeaderPresence, false) => "Leader Queue",
            (Self::SquadLeaderMsquad, true) => "Лидер отряда",
            (Self::SquadLeaderMsquad, false) => "Squad Leader",
            (Self::SquadLeaderOverlay, true) => "Оверлей лидера",
            (Self::SquadLeaderOverlay, false) => "Leader Overlay",
            (Self::LocalHangarBlk, true) => "Ангар (Saves)",
            (Self::LocalHangarBlk, false) => "Hangar Saves",
            (Self::RecentReplayContinuity, true) => "Прошлый бой",
            (Self::RecentReplayContinuity, false) => "Last Match",
            (Self::ServerResolved, true) => "Сервер",
            (Self::ServerResolved, false) => "Server",
            (Self::Fallback, true) => "По умолчанию",
            (Self::Fallback, false) => "Default",
        }
    }
}

/// Ordered confidence level of a mode signal (higher overrides lower within a match).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ModeConfidence {
    #[default]
    Low,
    Medium,
    High,
    Authoritative,
}

/// Client-reported local mode hint sent in Protocol v1.4 `heartbeat.localGameMode`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalGameModeHint {
    #[serde(default)]
    pub mode: GameModeCategory,
    #[serde(default)]
    pub source: ModeDetectionSource,
    #[serde(default)]
    pub confidence: ModeConfidence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_mode: Option<String>,
}

/// Squad leader's detected hangar/queue mode propagated by the server.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaderModeInfo {
    #[serde(default)]
    pub mode: GameModeCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leader_wt_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leader_nick: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_members: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_mode_id: Option<String>,
}

/// Unified effective game mode state shared between server (`room_snapshot` / `mode_update`)
/// and client `AppSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverlayGameModeView {
    #[serde(default)]
    pub effective_mode: GameModeCategory,
    #[serde(default)]
    pub difficulty: BattleDifficulty,
    #[serde(default)]
    pub domain: BattleDomain,
    #[serde(default)]
    pub is_squadron_battle: bool,
    #[serde(default)]
    pub no_respawns: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_team_size: Option<u8>,
    #[serde(default)]
    pub source: ModeDetectionSource,
    #[serde(default)]
    pub confidence: ModeConfidence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leader_mode: Option<LeaderModeInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_hangar_mode: Option<GameModeCategory>,
}

impl Default for OverlayGameModeView {
    fn default() -> Self {
        Self::from_mode(
            GameModeCategory::Unknown,
            ModeDetectionSource::Fallback,
            ModeConfidence::Low,
        )
    }
}

impl OverlayGameModeView {
    #[must_use]
    pub const fn from_mode(
        mode: GameModeCategory,
        source: ModeDetectionSource,
        confidence: ModeConfidence,
    ) -> Self {
        Self {
            effective_mode: mode,
            difficulty: mode.difficulty(),
            domain: mode.domain(),
            is_squadron_battle: mode.is_squadron_battle(),
            no_respawns: mode.is_no_respawn(),
            expected_team_size: mode.expected_team_size(),
            source,
            confidence,
            leader_mode: None,
            self_hangar_mode: None,
        }
    }
}

/// Live header + `settingsBlk` metadata parsed from an active or recent client `.wrpl` file.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WrplLiveHeaderInfo {
    /// File modification time in Unix milliseconds.
    #[serde(default)]
    pub modified_ms: u64,
    /// Raw difficulty byte at header offset `688`.
    #[serde(default)]
    pub difficulty_byte: u8,
    /// Decoded difficulty from header byte and/or `settingsBlk`.
    #[serde(default)]
    pub difficulty: BattleDifficulty,
    /// Header `battleClass` (`offset 968`, e.g. `air_ground_Dom`).
    #[serde(default)]
    pub battle_class: String,
    /// Header `battleType` (`offset 396`, e.g. `alaska_town_Dom`).
    #[serde(default)]
    pub battle_type: String,
    /// Header `levelSettings` (`offset 136`, e.g. `gamedata/missions/cta/tanks/...`).
    #[serde(default)]
    pub level_settings: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tanks_allowed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub air_allowed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helis_allowed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ships_allowed: Option<bool>,
}

/// Technical non-PII in-battle mode signals extracted locally from `127.0.0.1:8111`,
/// `/hudmsg` respawn tracking, and live `.wrpl` header (also sent in Protocol v1.4 heartbeat).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleModeSignals {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hud_type: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_size_m: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub friendly_unit_count: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub squadmate_dot_count: Option<u8>,
    #[serde(default)]
    pub has_tank_spawns: bool,
    #[serde(default)]
    pub has_air_spawns: bool,
    #[serde(default)]
    pub has_ship_spawns: bool,
    #[serde(default)]
    pub has_bombing_points: bool,
    #[serde(default)]
    pub has_capture_zones: bool,
    #[serde(default)]
    pub observed_respawn: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_army: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrpl_difficulty: Option<BattleDifficulty>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrpl_battle_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrpl_level_settings: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrpl_tanks_allowed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrpl_air_allowed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrpl_helis_allowed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrpl_ships_allowed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrpl_restore_type: Option<String>,
}

impl BattleModeSignals {
    /// Populates `BattleModeSignals` from current `8111` telemetry, map info/objects,
    /// respawn tracker, and optional active `.wrpl` live header.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    #[must_use]
    pub fn collect(
        hud_type: Option<i32>,
        map_info: Option<&LocalMapInfo>,
        map_summary: &LocalMapObjectsSummary,
        squadmate_dot_count: usize,
        telemetry: &LocalVehicleTelemetry,
        observed_respawn: bool,
        wrpl_header: Option<&WrplLiveHeaderInfo>,
    ) -> Self {
        let world_size_m = map_info.map(|info| {
            let (w, h) = info.world_size_m();
            w.max(h).round().clamp(0.0, f64::from(u32::MAX)) as u32
        });
        let friendly_total = map_summary
            .friendly_ground_count
            .saturating_add(map_summary.friendly_air_count);
        let friendly_unit_count = (friendly_total > 0).then_some(friendly_total);
        let squadmate_dots = u8::try_from(squadmate_dot_count.min(16)).unwrap_or(16);
        let vehicle_army = telemetry
            .valid
            .then(|| telemetry.resolved_vehicle_kind().to_owned())
            .filter(|k| k != "unknown");

        let (
            wrpl_difficulty,
            wrpl_battle_class,
            wrpl_level_settings,
            wrpl_tanks_allowed,
            wrpl_air_allowed,
            wrpl_helis_allowed,
            wrpl_ships_allowed,
            wrpl_restore_type,
        ) = match wrpl_header {
            Some(h) => (
                (h.difficulty != BattleDifficulty::Unknown).then_some(h.difficulty),
                (!h.battle_class.is_empty()).then(|| h.battle_class.clone()),
                (!h.level_settings.is_empty()).then(|| h.level_settings.clone()),
                h.tanks_allowed,
                h.air_allowed,
                h.helis_allowed,
                h.ships_allowed,
                h.restore_type.clone(),
            ),
            None => (None, None, None, None, None, None, None, None),
        };

        Self {
            hud_type,
            world_size_m,
            friendly_unit_count,
            squadmate_dot_count: (squadmate_dots > 0).then_some(squadmate_dots),
            has_tank_spawns: map_summary.has_tank_spawns,
            has_air_spawns: map_summary.has_air_spawns,
            has_ship_spawns: map_summary.has_ship_spawns,
            has_bombing_points: map_summary.bombing_point_count > 0,
            has_capture_zones: map_summary.capture_zone_count > 0,
            observed_respawn,
            vehicle_army,
            wrpl_difficulty,
            wrpl_battle_class,
            wrpl_level_settings,
            wrpl_tanks_allowed,
            wrpl_air_allowed,
            wrpl_helis_allowed,
            wrpl_ships_allowed,
            wrpl_restore_type,
        }
    }

    /// Returns `true` when hard War Thunder engine invariants prove this match CANNOT be
    /// an 8v8 no-respawn Squadron Battle (respawn seen, >8 friendly players, Naval, or pure Air).
    #[must_use]
    pub fn disproves_squadron_battle(&self) -> bool {
        if self.observed_respawn {
            return true;
        }
        // 8v8 engine invariant: more than 8 simultaneous friendly player vehicles is impossible in SRE.
        if self.friendly_unit_count.is_some_and(|n| n > 8) {
            return true;
        }
        // Naval domain: Squadron Battles never include ships.
        if self.has_ship_spawns
            || self.wrpl_ships_allowed == Some(true)
            || self.vehicle_army.as_deref() == Some("ship")
        {
            return true;
        }
        // Pure Air domain: no tank spawns and either `hud_type == 0` or WRPL explicitly disallows tanks.
        if self.wrpl_tanks_allowed == Some(false) {
            return true;
        }
        if self.hud_type == Some(0) && !self.has_tank_spawns {
            return true;
        }
        if self.wrpl_difficulty == Some(BattleDifficulty::Simulator) {
            return true;
        }
        false
    }
}

/// Best-effort parser for the active hangar game mode inside War Thunder's
/// `Saves/<uid>/production/{global,machine,storage}.blk` files using the full Dagor text `.blk` AST.
///
/// Resolution priority:
/// 1. `accounts.<uid>.production.selected_random_battle` (or matching explicit key inside the target
///    account block in `global.blk`).
/// 2. Explicit hangar mode keys (`selected_random_battle`, `curGameMode`, `selected_game_mode`, ...)
///    or nested `gameModes`/`battleMode`/`queue`/`events` blocks outside ignored noise subtrees.
/// 3. Fallback to the active `slotbar_presets.<country>` preset selected by `countryId2` + `selected:i=N`
///    (5th `|`-delimited field) when `selected_random_battle` is absent or unrecognized.
#[must_use]
pub fn parse_blk_hangar_mode(text: &str) -> Option<(GameModeCategory, String)> {
    parse_blk_hangar_mode_for_uid(text, None)
}

/// Same as [`parse_blk_hangar_mode`], preferring `accounts.<target_uid>.production` when a
/// `global.blk` contains blocks for multiple accounts.
#[must_use]
pub fn parse_blk_hangar_mode_for_uid(
    text: &str,
    target_uid: Option<&str>,
) -> Option<(GameModeCategory, String)> {
    let root = crate::blk::BlkBlock::parse(text);
    parse_blk_hangar_mode_from_root(&root, target_uid)
}

/// Same as [`parse_blk_hangar_mode_for_uid`], operating on a pre-parsed [`crate::blk::BlkBlock`]
/// AST to avoid parsing large `global.blk` / `machine.blk` files multiple times.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn parse_blk_hangar_mode_from_root(
    root: &crate::blk::BlkBlock,
    target_uid: Option<&str>,
) -> Option<(GameModeCategory, String)> {
    use crate::blk::BlkBlock;

    const EXPLICIT_MODE_KEYS: &[&str] = &[
        "selected_random_battle",
        "selectedrandombattle",
        "curgamemode",
        "cur_game_mode",
        "curgamemodeid",
        "cur_game_mode_id",
        "selected_game_mode",
        "selectedgamemode",
        "selected_game_mode_id",
        "current_game_mode",
        "currentgamemode",
        "current_game_mode_id",
        "game_mode_name",
        "gamemodename",
        "gamemodeid",
        "game_mode_id",
        "last_played_mode",
        "lastplayedmode",
        "selected_event",
        "selectedevent",
        "cur_mode",
        "useropt_game_mode",
    ];
    const IGNORED_BLOCKS: &[&str] = &[
        "tankaltcrosshair",
        "delayed_download_contents",
        "controls",
        "hotkeys",
        "blacklist",
        "contacts",
        "chat",
        "customsights",
        "decals",
        "skins",
        "seen",
        "battletasks",
        "lastplayedevent",
        "tutor",
        "hints_count",
        "unlocks",
        "userlog",
        "slotbar_presets",
    ];

    fn country_block_for_id(id: i64) -> Option<&'static str> {
        match id {
            1 => Some("country_usa"),
            2 => Some("country_germany"),
            3 => Some("country_ussr"),
            4 => Some("country_britain"),
            5 => Some("country_japan"),
            6 => Some("country_china"),
            7 => Some("country_italy"),
            8 => Some("country_france"),
            9 => Some("country_sweden"),
            10 => Some("country_israel"),
            _ => None,
        }
    }

    fn extract_slotbar_preset_mode(
        account_block: &BlkBlock,
        country_id: Option<i64>,
    ) -> Option<(GameModeCategory, String)> {
        let presets_root = account_block.find_block_ci("slotbar_presets")?;
        let country_name = country_block_for_id(country_id?)?;
        let country_blk = presets_root.find_block_ci(country_name)?;
        let selected_idx = usize::try_from(country_blk.get_i64_ci("selected").unwrap_or(0)).ok()?;
        let preset_val = country_blk
            .params_ci("preset")
            .nth(selected_idx)
            .map(|p| p.value.as_str())?;
        let raw_mode = preset_val.split('|').nth(4)?.trim();
        let parsed = GameModeCategory::from_wt_mode_string(raw_mode);
        (parsed != GameModeCategory::Unknown).then(|| (parsed, raw_mode.to_owned()))
    }

    fn account_matches_uid(block_name: &str, uid: &str) -> bool {
        if block_name.eq_ignore_ascii_case(uid) {
            return true;
        }
        block_name
            .strip_prefix(uid)
            .is_some_and(|rest| rest.starts_with('.'))
    }

    let target_uid = target_uid.map(str::trim).filter(|u| !u.is_empty());

    // Priority 1: `accounts.<uid>.production` inside `global.blk` (and slotbar preset fallback).
    let mut profile_country_id: Option<i64> = None;
    let mut uid_account_explicit: Option<(GameModeCategory, String)> = None;
    let mut any_account_explicit: Option<(GameModeCategory, String)> = None;
    let mut uid_slotbar_fallback: Option<(GameModeCategory, String)> = None;
    let mut any_slotbar_fallback: Option<(GameModeCategory, String)> = None;

    root.walk(|path, block| {
        if block.name.eq_ignore_ascii_case("profile")
            && let Some(cid) = block.get_i64_ci("countryId2")
        {
            profile_country_id = Some(cid);
        }
        if !block.name.eq_ignore_ascii_case("accounts") {
            return;
        }
        if path
            .iter()
            .any(|seg| IGNORED_BLOCKS.iter().any(|b| seg.eq_ignore_ascii_case(b)))
        {
            return;
        }
        for acct in &block.children {
            let is_target = target_uid.is_some_and(|uid| account_matches_uid(&acct.name, uid));
            let mut acct_mode: Option<(GameModeCategory, String)> = None;
            for param in &acct.params {
                if EXPLICIT_MODE_KEYS
                    .iter()
                    .any(|k| param.key.eq_ignore_ascii_case(k))
                {
                    let val = param.value.trim();
                    let parsed = GameModeCategory::from_wt_mode_string(val);
                    if parsed != GameModeCategory::Unknown {
                        acct_mode = Some((parsed, val.to_owned()));
                    }
                }
            }
            if let Some(m) = acct_mode {
                if is_target {
                    uid_account_explicit = Some(m);
                } else {
                    any_account_explicit = Some(m);
                }
            } else if let Some(slot_m) = extract_slotbar_preset_mode(acct, profile_country_id) {
                if is_target {
                    uid_slotbar_fallback = Some(slot_m);
                } else {
                    any_slotbar_fallback = Some(slot_m);
                }
            }
        }
    });

    if let Some(m) = uid_account_explicit {
        return Some(m);
    }

    // Priority 2: Explicit mode keys or nested `gameModes`/`battleMode`/`queue`/`events` blocks
    // anywhere outside ignored noise subtrees (covers `machine.blk`, `storage.blk`, legacy configs).
    let mut best_explicit: Option<(GameModeCategory, String)> = None;
    root.walk(|path, block| {
        if path
            .iter()
            .any(|seg| IGNORED_BLOCKS.iter().any(|b| seg.eq_ignore_ascii_case(b)))
        {
            return;
        }
        // Skip sibling non-target accounts when `target_uid` is specified.
        if let Some(uid) = target_uid
            && path.len() >= 2
            && path[path.len() - 2].eq_ignore_ascii_case("accounts")
            && !account_matches_uid(&block.name, uid)
        {
            return;
        }
        let in_mode_block = path.iter().any(|seg| {
            let lower = seg.to_ascii_lowercase();
            lower.contains("gamemode")
                || lower.contains("game_mode")
                || lower.contains("battlemode")
                || lower.contains("battle_mode")
                || lower == "queue"
                || lower == "events"
        });
        for param in &block.params {
            let val = param.value.trim();
            if val.is_empty() {
                continue;
            }
            if EXPLICIT_MODE_KEYS
                .iter()
                .any(|k| param.key.eq_ignore_ascii_case(k))
            {
                let parsed = GameModeCategory::from_wt_mode_string(val);
                if parsed != GameModeCategory::Unknown {
                    best_explicit = Some((parsed, val.to_owned()));
                }
                continue;
            }
            if in_mode_block
                && matches!(
                    param.key.to_ascii_lowercase().as_str(),
                    "selected" | "mode" | "name" | "id" | "event"
                )
            {
                let parsed = GameModeCategory::from_wt_mode_string(val);
                if parsed != GameModeCategory::Unknown {
                    best_explicit = Some((parsed, val.to_owned()));
                }
            }
        }
    });

    best_explicit
        .or(any_account_explicit)
        .or(uid_slotbar_fallback)
        .or(any_slotbar_fallback)
}

/// Classifies an active battle solely from its live `.wrpl` header + `settingsBlk`.
#[must_use]
pub fn classify_wrpl_live_header(
    info: &WrplLiveHeaderInfo,
) -> Option<(GameModeCategory, ModeConfidence)> {
    let class_lower = info.battle_class.to_ascii_lowercase();
    let mission_lower = info.level_settings.to_ascii_lowercase();
    let type_lower = info.battle_type.to_ascii_lowercase();

    // Test drive / PvE / Custom mission paths (check before generic domain classes so
    // `air_ground_Dom` with Test Drive mission or Custom difficulty is never misclassified).
    if mission_lower.contains("testflight")
        || mission_lower.contains("testdrive")
        || mission_lower.contains("test_drive")
        || mission_lower.contains("test_sail")
        || class_lower.contains("test_drive")
        || class_lower.contains("test_flight")
        || class_lower.contains("testdrive")
        || type_lower.contains("test_drive")
        || type_lower.contains("test_flight")
        || type_lower.contains("testdrive")
    {
        return Some((GameModeCategory::TestDrive, ModeConfidence::Authoritative));
    }

    // Explicit Squadron Battle identifiers in battleClass / battleType (e.g. `clan_battles_*`),
    // honoring `info.difficulty` when the string itself omits arcade/realistic.
    for candidate in [&class_lower, &type_lower] {
        let is_ww = candidate.contains("world_war")
            || candidate.contains("worldwar")
            || candidate.starts_with("ww_");
        if !is_ww
            && (candidate.contains("clan_battle")
                || candidate.contains("clanduel")
                || candidate.contains("clan_duel")
                || candidate.contains("squadron_battle")
                || candidate.starts_with("sre_"))
        {
            let mode = if candidate.contains("arcade")
                || candidate.ends_with("_ab")
                || info.difficulty == BattleDifficulty::Arcade
            {
                GameModeCategory::SquadronArcade
            } else {
                GameModeCategory::SquadronRealistic
            };
            return Some((mode, ModeConfidence::High));
        }
    }

    if mission_lower.contains("pve")
        && (mission_lower.contains("heli")
            || info.helis_allowed == Some(true) && info.tanks_allowed == Some(false))
    {
        return Some((GameModeCategory::HelicopterPve, ModeConfidence::High));
    }
    if info.difficulty == BattleDifficulty::Custom
        || class_lower.contains("custom")
        || type_lower.contains("custom")
        || class_lower.contains("world_war")
        || type_lower.contains("world_war")
        || class_lower.contains("tournament")
        || type_lower.contains("tournament")
    {
        return Some((GameModeCategory::CustomBattle, ModeConfidence::High));
    }

    // Derive effective difficulty from header/settingsBlk first, falling back to explicit
    // difficulty tokens inside `battle_class` / `battle_type` when header difficulty is Unknown.
    let diff = if info.difficulty == BattleDifficulty::Unknown {
        let combined = format!("{class_lower} {type_lower}");
        if combined.contains("sim") || combined.contains("hardcore") || combined.contains("_sb") {
            BattleDifficulty::Simulator
        } else if combined.contains("arcade") || combined.contains("_ab") {
            BattleDifficulty::Arcade
        } else if combined.contains("real") || combined.contains("hist") || combined.contains("_rb")
        {
            BattleDifficulty::Realistic
        } else {
            BattleDifficulty::Unknown
        }
    } else {
        info.difficulty
    };
    let is_naval = info.ships_allowed == Some(true)
        || mission_lower.contains("/ships/")
        || mission_lower.contains("/naval/")
        || type_lower.contains("avn_")
        || class_lower.contains("ship")
        || class_lower.contains("naval");
    if is_naval {
        let mode = match diff {
            BattleDifficulty::Arcade => GameModeCategory::NavalArcade,
            _ => GameModeCategory::NavalRealistic,
        };
        return Some((mode, ModeConfidence::High));
    }

    let is_ground = info.tanks_allowed == Some(true)
        || mission_lower.contains("/tanks/")
        || class_lower.contains("ground")
        || class_lower.contains("tank")
        || type_lower.contains("avg_");
    if is_ground {
        let mode = match diff {
            BattleDifficulty::Arcade => GameModeCategory::GroundArcade,
            BattleDifficulty::Simulator => GameModeCategory::GroundSimulator,
            _ => GameModeCategory::GroundRealistic,
        };
        return Some((mode, ModeConfidence::High));
    }

    let is_heli_only = info.helis_allowed == Some(true)
        && info.tanks_allowed != Some(true)
        && info.air_allowed != Some(true);
    if is_heli_only {
        return Some((GameModeCategory::HelicopterPve, ModeConfidence::High));
    }

    let is_air = info.air_allowed == Some(true)
        || mission_lower.contains("/planes/")
        || mission_lower.contains("/air")
        || class_lower.contains("air");
    if is_air {
        let mode = match diff {
            BattleDifficulty::Arcade => GameModeCategory::AirArcade,
            BattleDifficulty::Simulator => GameModeCategory::AirSimulator,
            _ => GameModeCategory::AirRealistic,
        };
        return Some((mode, ModeConfidence::High));
    }

    None
}

/// Classifies the active battle locally from `127.0.0.1:8111` signals, `/hudmsg` respawn tracking,
/// live `.wrpl` header, and optional pre-battle hangar continuity.
#[must_use]
pub fn classify_local_battle_signals(
    signals: &BattleModeSignals,
    pre_battle_hint: Option<GameModeCategory>,
    is_replay: bool,
    is_test_drive: bool,
) -> LocalGameModeHint {
    if is_replay {
        return LocalGameModeHint {
            mode: GameModeCategory::Replay,
            source: ModeDetectionSource::BattleReplayStatus,
            confidence: ModeConfidence::Authoritative,
            raw_mode: None,
        };
    }
    if is_test_drive {
        return LocalGameModeHint {
            mode: GameModeCategory::TestDrive,
            source: ModeDetectionSource::BattleTestDrive,
            confidence: ModeConfidence::Authoritative,
            raw_mode: None,
        };
    }

    let wrpl_info = (signals.wrpl_difficulty.is_some()
        || signals.wrpl_battle_class.is_some()
        || signals.wrpl_level_settings.is_some()
        || signals.wrpl_tanks_allowed.is_some()
        || signals.wrpl_ships_allowed.is_some())
    .then(|| WrplLiveHeaderInfo {
        difficulty: signals.wrpl_difficulty.unwrap_or(BattleDifficulty::Unknown),
        battle_class: signals.wrpl_battle_class.clone().unwrap_or_default(),
        level_settings: signals.wrpl_level_settings.clone().unwrap_or_default(),
        tanks_allowed: signals.wrpl_tanks_allowed,
        air_allowed: signals.wrpl_air_allowed,
        helis_allowed: signals.wrpl_helis_allowed,
        ships_allowed: signals.wrpl_ships_allowed,
        restore_type: signals.wrpl_restore_type.clone(),
        ..WrplLiveHeaderInfo::default()
    });
    let wrpl_classified = wrpl_info.as_ref().and_then(classify_wrpl_live_header);
    let disproves_sre = signals.disproves_squadron_battle();

    // Hard War Thunder engine invariant: standard Random squads are capped at 4 players (<= 3
    // squadmate dots). Seeing >= 4 green squadmate dots on `/map_obj.json` proves an 8-player
    // Squadron Battle squad (unless contradicted by respawns / naval / pure air).
    if signals.squadmate_dot_count.is_some_and(|n| n >= 4) && !disproves_sre {
        let mode = if signals.wrpl_difficulty == Some(BattleDifficulty::Arcade)
            || pre_battle_hint == Some(GameModeCategory::SquadronArcade)
        {
            GameModeCategory::SquadronArcade
        } else {
            GameModeCategory::SquadronRealistic
        };
        return LocalGameModeHint {
            mode,
            source: ModeDetectionSource::BattleMapAndHudMsg,
            confidence: ModeConfidence::Authoritative,
            raw_mode: None,
        };
    }

    // Pre-battle SRE squad continuity on a Ground/Combined battle (unless disproved).
    if let Some(pre) = pre_battle_hint
        && pre.is_squadron_battle()
        && !disproves_sre
    {
        let ground_compatible = signals.has_tank_spawns
            || signals.hud_type == Some(1)
            || signals.wrpl_tanks_allowed == Some(true)
            || signals.vehicle_army.as_deref() == Some("tank")
            || (signals.hud_type.is_none() && !signals.has_ship_spawns);
        if ground_compatible {
            let refined = if signals.wrpl_difficulty == Some(BattleDifficulty::Arcade) {
                GameModeCategory::SquadronArcade
            } else {
                pre
            };
            return LocalGameModeHint {
                mode: refined,
                source: ModeDetectionSource::BattleMapAndHudMsg,
                confidence: ModeConfidence::High,
                raw_mode: None,
            };
        }
    }

    // Live `.wrpl` header classification (gives exact AB/RB/SB + Ground/Air/Naval/Heli/Custom).
    if let Some((mode, conf)) = wrpl_classified {
        let final_mode = if disproves_sre && mode.is_squadron_battle() {
            match mode {
                GameModeCategory::SquadronArcade => GameModeCategory::GroundArcade,
                _ => GameModeCategory::GroundRealistic,
            }
        } else {
            mode
        };
        return LocalGameModeHint {
            mode: final_mode,
            source: ModeDetectionSource::BattleWrplHeader,
            confidence: if disproves_sre {
                ModeConfidence::Authoritative
            } else {
                conf
            },
            raw_mode: signals.wrpl_battle_class.clone(),
        };
    }

    // Fallback to `8111` domain geometry (`hud_type`, spawns, army, map size).
    let preferred_diff = pre_battle_hint
        .map(GameModeCategory::difficulty)
        .filter(|d| !matches!(d, BattleDifficulty::Unknown | BattleDifficulty::Custom))
        .unwrap_or(BattleDifficulty::Realistic);

    if signals.has_ship_spawns || signals.vehicle_army.as_deref() == Some("ship") {
        let mode = match preferred_diff {
            BattleDifficulty::Arcade => GameModeCategory::NavalArcade,
            _ => GameModeCategory::NavalRealistic,
        };
        return LocalGameModeHint {
            mode,
            source: ModeDetectionSource::BattleMapAndHudMsg,
            confidence: ModeConfidence::High,
            raw_mode: None,
        };
    }

    if signals.hud_type == Some(0) && !signals.has_tank_spawns {
        let mode = match preferred_diff {
            BattleDifficulty::Arcade => GameModeCategory::AirArcade,
            BattleDifficulty::Simulator => GameModeCategory::AirSimulator,
            _ => GameModeCategory::AirRealistic,
        };
        return LocalGameModeHint {
            mode,
            source: ModeDetectionSource::BattleMapAndHudMsg,
            confidence: ModeConfidence::High,
            raw_mode: None,
        };
    }

    if signals.has_tank_spawns
        || signals.hud_type == Some(1)
        || signals.vehicle_army.as_deref() == Some("tank")
    {
        let mode = match preferred_diff {
            BattleDifficulty::Arcade => GameModeCategory::GroundArcade,
            BattleDifficulty::Simulator => GameModeCategory::GroundSimulator,
            _ => GameModeCategory::GroundRealistic,
        };
        return LocalGameModeHint {
            mode,
            source: ModeDetectionSource::BattleMapAndHudMsg,
            confidence: if disproves_sre {
                ModeConfidence::Authoritative
            } else {
                ModeConfidence::Medium
            },
            raw_mode: None,
        };
    }

    if signals.hud_type == Some(2) && signals.vehicle_army.as_deref() == Some("heli") {
        return LocalGameModeHint {
            mode: GameModeCategory::HelicopterPve,
            source: ModeDetectionSource::BattleMapAndHudMsg,
            confidence: ModeConfidence::Medium,
            raw_mode: None,
        };
    }

    LocalGameModeHint {
        mode: GameModeCategory::Unknown,
        source: ModeDetectionSource::Fallback,
        confidence: ModeConfidence::Low,
        raw_mode: None,
    }
}

/// Inputs for resolving the unified effective `OverlayGameModeView`.
#[derive(Debug, Clone)]
pub struct ModeResolutionInput<'a> {
    pub in_battle: bool,
    pub manual_override: Option<GameModeCategory>,
    pub local_battle_hint: Option<&'a LocalGameModeHint>,
    pub local_battle_signals: Option<&'a BattleModeSignals>,
    pub server_mode: Option<&'a OverlayGameModeView>,
    pub local_hangar_mode: Option<GameModeCategory>,
    pub recent_replay_mode: Option<GameModeCategory>,
    pub in_squad: bool,
}

/// Resolves the final effective game mode with strict precedence and fail-closed SRE safety:
///
/// 1. Explicit `manual_override` always wins when set.
/// 2. In battle:
///    - Local `Replay` / `TestDrive` (`Authoritative`) always beats server state.
///    - Local negative SRE disproof (`observed_respawn`, `>8` friendly dots, naval/air)
///      prevents a stale server SRE mode from sticking.
///    - Higher-confidence signal between local battle detection and server battle mode wins
///      (server wins ties when it has OCR / `msquad` confirmation).
/// 3. In hangar:
///    - When in a squad, server-resolved squad leader mode (`leader_mode` / `msquad`) overrides
///      the player's own hangar mode.
///    - When solo, local hangar BLK > server mode > recent replay continuity > `Unknown` (non-SRE).
#[must_use]
pub fn resolve_effective_mode(input: &ModeResolutionInput<'_>) -> OverlayGameModeView {
    let leader_mode = input.server_mode.and_then(|s| s.leader_mode.clone());
    let self_hangar = input
        .local_hangar_mode
        .filter(|m| *m != GameModeCategory::Unknown);

    if let Some(manual) = input.manual_override {
        let mut view = OverlayGameModeView::from_mode(
            manual,
            ModeDetectionSource::ManualOverride,
            ModeConfidence::Authoritative,
        );
        view.leader_mode = leader_mode;
        view.self_hangar_mode = self_hangar;
        return view;
    }

    if input.in_battle {
        if let Some(local) = input.local_battle_hint
            && matches!(
                local.mode,
                GameModeCategory::Replay | GameModeCategory::TestDrive
            )
        {
            let mut view =
                OverlayGameModeView::from_mode(local.mode, local.source, local.confidence);
            view.leader_mode = leader_mode;
            view.self_hangar_mode = self_hangar;
            return view;
        }

        let disproves_sre = input
            .local_battle_signals
            .is_some_and(BattleModeSignals::disproves_squadron_battle);

        let valid_server = input.server_mode.filter(|s| {
            s.effective_mode != GameModeCategory::Unknown
                && !(disproves_sre && s.is_squadron_battle)
        });
        let valid_local = input
            .local_battle_hint
            .filter(|l| l.mode != GameModeCategory::Unknown);

        let mut view = match (valid_server, valid_local) {
            (Some(srv), Some(loc)) => {
                // Local authoritative proof (e.g. >= 4 squadmate dots, respawn disproof, >8 allies)
                // beats non-authoritative server state; server OCR beats non-authoritative local.
                if srv.source == ModeDetectionSource::BattleScoreboardOcr
                    && srv.confidence == ModeConfidence::Authoritative
                {
                    srv.clone()
                } else if loc.confidence > srv.confidence {
                    OverlayGameModeView::from_mode(loc.mode, loc.source, loc.confidence)
                } else if srv.is_squadron_battle && !disproves_sre {
                    srv.clone()
                } else if loc.confidence == srv.confidence
                    && matches!(loc.source, ModeDetectionSource::BattleWrplHeader)
                    && srv.source == ModeDetectionSource::Fallback
                {
                    OverlayGameModeView::from_mode(loc.mode, loc.source, loc.confidence)
                } else {
                    srv.clone()
                }
            }
            (Some(srv), None) => srv.clone(),
            (None, Some(loc)) => {
                OverlayGameModeView::from_mode(loc.mode, loc.source, loc.confidence)
            }
            (None, None) => OverlayGameModeView::default(),
        };
        if view.leader_mode.is_none() {
            view.leader_mode = leader_mode;
        }
        view.self_hangar_mode = self_hangar;
        return view;
    }

    // Hangar resolution
    if input.in_squad
        && let Some(srv) = input.server_mode
        && srv.effective_mode != GameModeCategory::Unknown
    {
        let mut view = srv.clone();
        view.self_hangar_mode = self_hangar;
        return view;
    }

    if let Some(srv) = input.server_mode
        && srv.effective_mode != GameModeCategory::Unknown
        && matches!(
            srv.source,
            ModeDetectionSource::SquadLeaderMsquad
                | ModeDetectionSource::SquadLeaderOverlay
                | ModeDetectionSource::SquadLeaderPresence
        )
    {
        let mut view = srv.clone();
        view.self_hangar_mode = self_hangar;
        return view;
    }

    if let Some(hangar) = self_hangar {
        let mut view = OverlayGameModeView::from_mode(
            hangar,
            ModeDetectionSource::LocalHangarBlk,
            ModeConfidence::Medium,
        );
        view.leader_mode = leader_mode;
        view.self_hangar_mode = Some(hangar);
        return view;
    }

    if let Some(srv) = input.server_mode
        && srv.effective_mode != GameModeCategory::Unknown
    {
        let mut view = srv.clone();
        view.self_hangar_mode = self_hangar;
        return view;
    }

    if let Some(recent) = input
        .recent_replay_mode
        .filter(|m| *m != GameModeCategory::Unknown)
    {
        // Only carry SRE continuity into hangar if still in a squad (solo player returning
        // after leaving an SRE squad must not see stale SRE checklists!).
        if !recent.is_squadron_battle() || input.in_squad {
            let mut view = OverlayGameModeView::from_mode(
                recent,
                ModeDetectionSource::RecentReplayContinuity,
                ModeConfidence::Low,
            );
            view.leader_mode = leader_mode;
            view.self_hangar_mode = self_hangar;
            return view;
        }
    }

    OverlayGameModeView {
        leader_mode,
        self_hangar_mode: self_hangar,
        ..OverlayGameModeView::default()
    }
}

/// Lightweight per-battle `/hudmsg` respawn detector.
///
/// Tracks player deaths and subsequent activity within a single `map_generation`.
/// In Squadron Battles (no respawns), no human player can die twice or appear alive in a
/// different vehicle after dying. Detecting a respawn immediately disproves SRE.
#[derive(Debug, Default, Clone)]
pub struct RespawnTracker {
    dead_players: HashSet<String>,
    death_counts: HashMap<String, u8>,
    last_vehicle_by_player: HashMap<String, String>,
    observed_respawn: bool,
}

impl RespawnTracker {
    pub fn reset(&mut self) {
        self.dead_players.clear();
        self.death_counts.clear();
        self.last_vehicle_by_player.clear();
        self.observed_respawn = false;
    }

    #[must_use]
    pub const fn observed_respawn(&self) -> bool {
        self.observed_respawn
    }

    /// Feeds newly arrived `/hudmsg` `damage[]` entries for the active battle.
    /// Returns `true` if a respawn was detected (now or previously in this match).
    pub fn observe_messages(&mut self, messages: &[LocalHudMessage]) -> bool {
        if self.observed_respawn {
            return true;
        }
        for msg in messages {
            self.observe_line(&msg.msg, classify_hud_message(msg));
            if self.observed_respawn {
                break;
            }
        }
        self.observed_respawn
    }

    fn observe_line(&mut self, text: &str, kind: HudMsgKind) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        // Only inspect combat lines that carry explicit `Name (Vehicle)` tokens.
        match kind {
            HudMsgKind::Kill | HudMsgKind::Crash => {
                if let Some((actor, actor_veh, victim, victim_veh)) =
                    parse_combat_participants(trimmed)
                {
                    if let (Some(a), Some(av)) = (actor, actor_veh) {
                        self.record_alive_sighting(&a, &av);
                    }
                    if let Some(v) = victim {
                        self.record_death(&v, victim_veh.as_deref());
                    }
                } else if kind == HudMsgKind::Crash
                    && let Some((player, veh)) = extract_first_participant(trimmed)
                {
                    self.record_death(&player, Some(&veh));
                }
            }
            HudMsgKind::Crit | HudMsgKind::Fire | HudMsgKind::Award => {
                if let Some((actor, actor_veh)) = extract_first_participant(trimmed) {
                    self.record_alive_sighting(&actor, &actor_veh);
                }
            }
            _ => {}
        }
    }

    fn record_alive_sighting(&mut self, player: &str, vehicle: &str) {
        if looks_like_ai_or_drone(player, vehicle) {
            return;
        }
        if self.dead_players.contains(player)
            && self
                .last_vehicle_by_player
                .get(player)
                .is_some_and(|prev| prev != vehicle)
        {
            self.observed_respawn = true;
            return;
        }
        if self.last_vehicle_by_player.len() < 128 {
            self.last_vehicle_by_player
                .insert(player.to_owned(), vehicle.to_owned());
        }
    }

    fn record_death(&mut self, player: &str, vehicle: Option<&str>) {
        if looks_like_ai_or_drone(player, vehicle.unwrap_or("")) {
            return;
        }
        let count = self.death_counts.entry(player.to_owned()).or_insert(0);
        *count = count.saturating_add(1);
        if *count >= 2 {
            self.observed_respawn = true;
            return;
        }
        if let Some(veh) = vehicle {
            if self.dead_players.contains(player)
                && self
                    .last_vehicle_by_player
                    .get(player)
                    .is_some_and(|prev| prev != veh)
            {
                self.observed_respawn = true;
                return;
            }
            if self.last_vehicle_by_player.len() < 128 {
                self.last_vehicle_by_player
                    .insert(player.to_owned(), veh.to_owned());
            }
        }
        if self.dead_players.len() < 128 {
            self.dead_players.insert(player.to_owned());
        }
    }
}

fn looks_like_ai_or_drone(player: &str, vehicle: &str) -> bool {
    let p = player.trim();
    if p.len() < 2 || p.starts_with("[ai]") || p.starts_with("ai ") {
        return true;
    }
    let v = vehicle.to_ascii_lowercase();
    v.contains("recon micro") || v.contains("uav") || v.contains("бпла") || v.contains("drone")
}

fn extract_first_participant(line: &str) -> Option<(String, String)> {
    let open = line.find(" (")?;
    let name_raw = line[..open].trim();
    if name_raw.is_empty() || name_raw.len() > 64 {
        return None;
    }
    let rest = &line[open + 2..];
    let close = find_matching_paren(rest)?;
    let veh = rest[..close].trim();
    if veh.is_empty() || veh.len() > 64 {
        return None;
    }
    Some((name_raw.to_ascii_lowercase(), veh.to_ascii_lowercase()))
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let mut depth: u32 = 1;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

type CombatParticipants = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn parse_combat_participants(line: &str) -> Option<CombatParticipants> {
    const KILL_VERBS: &[&str] = &[
        " destroyed ",
        " shot down ",
        " уничтожил ",
        " сбил ",
        " потопил ",
        " sunk ",
    ];
    for verb in KILL_VERBS {
        if let Some(pos) = line.find(verb) {
            let lhs = line[..pos].trim();
            let rhs = line[pos + verb.len()..].trim();
            let (actor, actor_veh) =
                extract_first_participant(lhs).map_or((None, None), |(n, v)| (Some(n), Some(v)));
            let (victim, victim_veh) =
                extract_first_participant(rhs).map_or((None, None), |(n, v)| (Some(n), Some(v)));
            if victim.is_some() {
                return Some((actor, actor_veh, victim, victim_veh));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wt_mode_strings_accurately() {
        assert_eq!(
            GameModeCategory::from_wt_mode_string("clan_battles_realistic"),
            GameModeCategory::SquadronRealistic
        );
        assert_eq!(
            GameModeCategory::from_wt_mode_string("clan_battles_1941_realistic"),
            GameModeCategory::SquadronRealistic
        );
        assert_eq!(
            GameModeCategory::from_wt_mode_string("clan_battles_arcade"),
            GameModeCategory::SquadronArcade
        );
        assert_eq!(
            GameModeCategory::from_wt_mode_string("clan_battles_2_e"),
            GameModeCategory::SquadronRealistic
        );
        assert_eq!(
            GameModeCategory::from_wt_mode_string("clan_battles_1_e"),
            GameModeCategory::SquadronArcade
        );
        assert_eq!(
            GameModeCategory::from_wt_mode_string("custom_mode_fullreal"),
            GameModeCategory::AirSimulator
        );
        assert_eq!(
            GameModeCategory::from_wt_mode_string("tank_random_battles_simulation_1"),
            GameModeCategory::GroundSimulator
        );
        assert_eq!(
            GameModeCategory::from_wt_mode_string("pve_main_tank_arcade"),
            GameModeCategory::GroundArcade
        );
        assert_eq!(
            GameModeCategory::from_wt_mode_string("tank_event_in_random_battles_historical"),
            GameModeCategory::GroundRealistic
        );
        assert_eq!(
            GameModeCategory::from_wt_mode_string("tank_event_in_random_battles_arcade"),
            GameModeCategory::GroundArcade
        );
        assert_eq!(
            GameModeCategory::from_wt_mode_string("tank_event_in_random_battles_simulation"),
            GameModeCategory::GroundSimulator
        );
        assert_eq!(
            GameModeCategory::from_wt_mode_string("air_realistic"),
            GameModeCategory::AirRealistic
        );
        assert_eq!(
            GameModeCategory::from_wt_mode_string("ship_event_in_random_battles_historical"),
            GameModeCategory::NavalRealistic
        );
        assert_eq!(
            GameModeCategory::from_wt_mode_string("helicopter_pve_H2M"),
            GameModeCategory::HelicopterPve
        );
        assert_eq!(
            GameModeCategory::from_wt_mode_string("world_war_operation"),
            GameModeCategory::CustomBattle
        );
        assert!(GameModeCategory::SquadronRealistic.is_squadron_battle());
        assert!(!GameModeCategory::GroundRealistic.is_squadron_battle());
        assert!(!GameModeCategory::Unknown.is_squadron_battle());
    }

    #[test]
    fn parses_blk_hangar_mode_and_ignores_unrelated_blocks() {
        let blk = r#"
tankAltCrosshair {
  selected:t="clan_battles_realistic"
}
settings {
  curGameMode:t="tank_event_in_random_battles_historical"
  USEROPT_DIFFICULTY:t="realistic"
}
"#;
        let (mode, raw) = parse_blk_hangar_mode(blk).expect("mode parsed");
        assert_eq!(mode, GameModeCategory::GroundRealistic);
        assert_eq!(raw, "tank_event_in_random_battles_historical");

        let sre_blk = r#"
gameModes {
  selected:t="clan_battles_realistic"
}
"#;
        let (sre_mode, _) = parse_blk_hangar_mode(sre_blk).expect("sre mode");
        assert_eq!(sre_mode, GameModeCategory::SquadronRealistic);

        // Real War Thunder `Saves/<uid>/production/global.blk` layout: `selected_random_battle`
        // inside `accounts { <uid>.production { ... } }`, ignoring `slotbar_presets` & `lastPlayedEvent`.
        let real_global_blk = r#"
content{
  profile{
    accounts{
      82922922.production{
        selected_random_battle:t="clan_battles_2_e"
        battle_type:i=0
        slotbar_presets{
          country_ussr{
            preset:t="4|4,5|ussr_t_80ue1_sm|Preset|air_realistic|4,5"
            selected:i=0
          }
        }
        lastPlayedEvent{
          eventName:t="new_year_aerosledge_event"
        }
      }
    }
  }
}
"#;
        let (real_sre, raw_sre) =
            parse_blk_hangar_mode(real_global_blk).expect("selected_random_battle parsed");
        assert_eq!(real_sre, GameModeCategory::SquadronRealistic);
        assert_eq!(raw_sre, "clan_battles_2_e");

        let real_arb = real_global_blk.replace("clan_battles_2_e", "air_realistic");
        let (arb_mode, arb_raw) =
            parse_blk_hangar_mode(&real_arb).expect("air_realistic selected_random_battle parsed");
        assert_eq!(arb_mode, GameModeCategory::AirRealistic);
        assert_eq!(arb_raw, "air_realistic");

        let real_gab =
            real_global_blk.replace("clan_battles_2_e", "tank_event_in_random_battles_arcade");
        let (gab_mode, _) =
            parse_blk_hangar_mode(&real_gab).expect("ground_arcade selected_random_battle parsed");
        assert_eq!(gab_mode, GameModeCategory::GroundArcade);

        // Multi-account `global.blk`: `parse_blk_hangar_mode_for_uid` picks target UID's block
        // rather than the last account in file order.
        let multi_acct_blk = r#"
content{
  profile{
    countryId2:i=3
    accounts{
      82922922.production{
        selected_random_battle:t="clan_battles_2_e"
      }
      20000002.production{
        selected_random_battle:t="tank_event_in_random_battles_arcade"
      }
    }
  }
}
"#;
        let (m1, _) = parse_blk_hangar_mode_for_uid(multi_acct_blk, Some("82922922"))
            .expect("uid 82922922 mode");
        assert_eq!(m1, GameModeCategory::SquadronRealistic);
        let (m2, _) = parse_blk_hangar_mode_for_uid(multi_acct_blk, Some("20000002"))
            .expect("uid 20000002 mode");
        assert_eq!(m2, GameModeCategory::GroundArcade);

        // Slotbar preset fallback when `selected_random_battle` is absent:
        // `countryId2:i=3` (USSR) + `selected:i=1` -> preset #1 (`tank_event_in_random_battles_historical`).
        let slotbar_only_blk = r#"
content{
  profile{
    countryId2:i=3
    accounts{
      82922922.production{
        slotbar_presets{
          country_ussr{
            preset:t="4|4,5|ussr_t_80ue1_sm|Preset0|air_realistic|4,5"
            preset:t="4|4|ussr_bt_5|Preset1|tank_event_in_random_battles_historical|4,5"
            selected:i=1
          }
        }
      }
    }
  }
}
"#;
        let (slot_m, slot_raw) = parse_blk_hangar_mode_for_uid(slotbar_only_blk, Some("82922922"))
            .expect("slotbar fallback mode");
        assert_eq!(slot_m, GameModeCategory::GroundRealistic);
        assert_eq!(slot_raw, "tank_event_in_random_battles_historical");
    }

    #[test]
    fn battle_signals_prove_and_disprove_squadron_battle() {
        // >= 4 squadmate dots proves 8-player SRE squad even offline.
        let sre_signals = BattleModeSignals {
            hud_type: Some(1),
            has_tank_spawns: true,
            squadmate_dot_count: Some(5),
            friendly_unit_count: Some(8),
            ..BattleModeSignals::default()
        };
        let hint = classify_local_battle_signals(&sre_signals, None, false, false);
        assert_eq!(hint.mode, GameModeCategory::SquadronRealistic);
        assert_eq!(hint.confidence, ModeConfidence::Authoritative);

        // > 8 friendly dots disproves SRE even when pre-battle hint was SRE!
        let random_16v16 = BattleModeSignals {
            hud_type: Some(1),
            has_tank_spawns: true,
            friendly_unit_count: Some(14),
            wrpl_difficulty: Some(BattleDifficulty::Realistic),
            wrpl_tanks_allowed: Some(true),
            ..BattleModeSignals::default()
        };
        assert!(random_16v16.disproves_squadron_battle());
        let hint2 = classify_local_battle_signals(
            &random_16v16,
            Some(GameModeCategory::SquadronRealistic),
            false,
            false,
        );
        assert_eq!(hint2.mode, GameModeCategory::GroundRealistic);
        assert_eq!(hint2.confidence, ModeConfidence::Authoritative);

        // Pure Air map disproves SRE.
        let air_rb = BattleModeSignals {
            hud_type: Some(0),
            has_air_spawns: true,
            has_tank_spawns: false,
            ..BattleModeSignals::default()
        };
        assert!(air_rb.disproves_squadron_battle());
        let hint3 = classify_local_battle_signals(&air_rb, None, false, false);
        assert_eq!(hint3.mode, GameModeCategory::AirRealistic);
    }

    #[test]
    fn respawn_tracker_detects_second_death_and_second_vehicle_after_death() {
        use crate::wt8111::HudMsgStream;
        let mut tracker = RespawnTracker::default();
        tracker.observe_messages(&[LocalHudMessage {
            stream: HudMsgStream::Damage,
            id: 1,
            time_sec: Some(100),
            msg: "Alpha (T-80BVM) destroyed Bravo (Leopard 2A7V)".to_owned(),
            sender: None,
            enemy: false,
        }]);
        assert!(!tracker.observed_respawn());

        // Scout UAV award by an alive player must NOT trigger false respawn!
        tracker.observe_messages(&[LocalHudMessage {
            stream: HudMsgStream::Damage,
            id: 2,
            time_sec: Some(110),
            msg: "Alpha (Recon Micro) has achieved \"Intelligence\"".to_owned(),
            sender: None,
            enemy: false,
        }]);
        assert!(!tracker.observed_respawn());

        // Dead player Bravo reappearing in a different vehicle -> confirmed respawn!
        tracker.observe_messages(&[LocalHudMessage {
            stream: HudMsgStream::Damage,
            id: 3,
            time_sec: Some(160),
            msg: "Bravo (F-16C) destroyed Alpha (T-80BVM)".to_owned(),
            sender: None,
            enemy: false,
        }]);
        assert!(tracker.observed_respawn());
    }

    #[test]
    fn hangar_resolution_prefers_squad_leader_and_fails_closed_for_sre() {
        // Solo with no signal -> Unknown (non-SRE).
        let solo_empty = resolve_effective_mode(&ModeResolutionInput {
            in_battle: false,
            manual_override: None,
            local_battle_hint: None,
            local_battle_signals: None,
            server_mode: None,
            local_hangar_mode: None,
            recent_replay_mode: Some(GameModeCategory::SquadronRealistic),
            in_squad: false,
        });
        assert_eq!(solo_empty.effective_mode, GameModeCategory::Unknown);
        assert!(!solo_empty.is_squadron_battle);

        // In squad: leader's SRE mode overrides member's local Ground RB!
        let server_sre = OverlayGameModeView {
            leader_mode: Some(LeaderModeInfo {
                mode: GameModeCategory::SquadronRealistic,
                leader_wt_user_id: Some("1001".to_owned()),
                leader_nick: Some("Cmdr".to_owned()),
                max_members: Some(8),
                raw_mode_id: Some("clan_battles_realistic".to_owned()),
            }),
            ..OverlayGameModeView::from_mode(
                GameModeCategory::SquadronRealistic,
                ModeDetectionSource::SquadLeaderMsquad,
                ModeConfidence::High,
            )
        };
        let member_view = resolve_effective_mode(&ModeResolutionInput {
            in_battle: false,
            manual_override: None,
            local_battle_hint: None,
            local_battle_signals: None,
            server_mode: Some(&server_sre),
            local_hangar_mode: Some(GameModeCategory::GroundRealistic),
            recent_replay_mode: None,
            in_squad: true,
        });
        assert_eq!(
            member_view.effective_mode,
            GameModeCategory::SquadronRealistic
        );
        assert!(member_view.is_squadron_battle);
        assert_eq!(
            member_view.self_hangar_mode,
            Some(GameModeCategory::GroundRealistic)
        );
    }

    #[test]
    fn classify_wrpl_live_header_respects_difficulty_for_generic_battle_classes() {
        let ground_arcade = WrplLiveHeaderInfo {
            difficulty: BattleDifficulty::Arcade,
            battle_class: "air_ground_Dom".to_owned(),
            level_settings: "gamedata/missions/cta/tanks/alaska_town_dom.blk".to_owned(),
            tanks_allowed: Some(true),
            ..WrplLiveHeaderInfo::default()
        };
        assert_eq!(
            classify_wrpl_live_header(&ground_arcade).map(|(m, _)| m),
            Some(GameModeCategory::GroundArcade)
        );

        let ground_sim = WrplLiveHeaderInfo {
            difficulty: BattleDifficulty::Simulator,
            battle_class: "air_ground_Dom".to_owned(),
            tanks_allowed: Some(true),
            ..WrplLiveHeaderInfo::default()
        };
        assert_eq!(
            classify_wrpl_live_header(&ground_sim).map(|(m, _)| m),
            Some(GameModeCategory::GroundSimulator)
        );

        let naval_rb = WrplLiveHeaderInfo {
            difficulty: BattleDifficulty::Realistic,
            battle_class: "ship_Dom".to_owned(),
            ships_allowed: Some(true),
            ..WrplLiveHeaderInfo::default()
        };
        assert_eq!(
            classify_wrpl_live_header(&naval_rb).map(|(m, _)| m),
            Some(GameModeCategory::NavalRealistic)
        );

        let custom_ground = WrplLiveHeaderInfo {
            difficulty: BattleDifficulty::Custom,
            battle_class: "air_ground_Dom".to_owned(),
            tanks_allowed: Some(true),
            ..WrplLiveHeaderInfo::default()
        };
        assert_eq!(
            classify_wrpl_live_header(&custom_ground).map(|(m, _)| m),
            Some(GameModeCategory::CustomBattle)
        );

        let ground_test_drive = WrplLiveHeaderInfo {
            difficulty: BattleDifficulty::Realistic,
            battle_class: "air_ground_Dom".to_owned(),
            level_settings: "gamedata/missions/training/testdrive_ussr.blk".to_owned(),
            tanks_allowed: Some(true),
            ..WrplLiveHeaderInfo::default()
        };
        assert_eq!(
            classify_wrpl_live_header(&ground_test_drive).map(|(m, _)| m),
            Some(GameModeCategory::TestDrive)
        );
    }
}
