//! Models, JSON decoders, and state machines for War Thunder's official `127.0.0.1:8111` API.

pub mod map_evidence;
pub mod match_detector;
pub mod types;

pub use map_evidence::{
    LocalAirfield, MapBounds, MapGrid, MapSpawnKind, MapSpawnPoint, MapSpawnSide, MapZonePoint,
    ScoutLocalMapEvidence, build_local_map_evidence, build_local_map_evidence_with_hues,
    extract_airfields, extract_airfields_with_hues,
};
pub use match_detector::{MatchDetector, MatchTransition};
pub use types::{
    CaptureZoneSide, HudMsgStream, HudVehiclePreset, LocalCaptureZone, LocalGameChatMessage,
    LocalHudMessage, LocalMapInfo, LocalMapObject, LocalMissionSummary, LocalSquadmateDot,
    LocalVehicleTelemetry, compute_specific_excess_power_ms, extract_capture_zones,
    extract_capture_zones_with_hues, extract_player_map_pos, extract_squadmate_dots,
    is_noise_hudmsg, is_squad_chat_mode, parse_capture_zone_rgb, parse_capture_zone_rgb_with_hues,
    parse_gamechat_json, parse_hudmsg_json, parse_map_info_json, parse_map_objects_json,
    parse_mission_json, parse_vehicle_telemetry_json, refine_capture_zones_with_history,
};
