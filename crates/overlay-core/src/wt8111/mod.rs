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
    CaptureZoneSide, GameChatChannel, HudMsgKind, HudMsgStream, HudVehiclePreset,
    LOCAL_FM_EDITOR_ROUTES, LOCAL_WEB_RPC_CATALOG, LocalApiHealth, LocalBattleFeedStats,
    LocalCaptureZone, LocalDmLogState, LocalEngineTelemetry, LocalFmLogState, LocalFmProperties,
    LocalGameChatMessage, LocalHudMessage, LocalLocLookupResult, LocalLogEntry, LocalMapInfo,
    LocalMapObject, LocalMapObjectivePoint, LocalMapObjectsSummary, LocalMissionObjective,
    LocalMissionSummary, LocalNearestAirfield, LocalNearestObjective, LocalReplayStatus,
    LocalRpcCallResult, LocalSquadmateDot, LocalVehicleTelemetry, LocalWebLogState,
    MAX_RAW_TELEMETRY_KEYS, ModuleDamageSeverity, TankModuleStates, classify_hud_message,
    compute_specific_excess_power_ms, cruise_control_label, drive_mode_label,
    enrich_capture_zones_with_nav, explain_raw_api_key, extract_capture_zones,
    extract_capture_zones_with_hues, extract_player_map_pos, extract_player_map_pos_and_heading,
    extract_squadmate_dots, heading_deg_from_map_dir, hud_type_label, is_hud_upload_noise,
    is_noise_hudmsg, is_squad_chat_mode, parse_capture_zone_rgb, parse_capture_zone_rgb_with_hues,
    parse_fm_log_response, parse_fm_properties_json, parse_gamechat_json, parse_hudmsg_json,
    parse_map_info_hud_type, parse_map_info_json, parse_map_objects_json, parse_mission_json,
    parse_replay_status_json, parse_vehicle_telemetry_json, parse_webui_log_json,
    refine_capture_zones_with_history, rpc_handler_info, summarize_map_objects,
};
