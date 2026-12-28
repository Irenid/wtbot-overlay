//! Models, JSON decoders, and state machines for War Thunder's official `127.0.0.1:8111` API.

pub mod map_evidence;
pub mod match_detector;
pub mod types;

pub use map_evidence::{
    LocalAirfield, MapBounds, MapGrid, MapSpawnKind, MapSpawnPoint, MapSpawnSide, MapZonePoint,
    ScoutLocalMapEvidence, build_local_map_evidence, extract_airfields,
};
pub use match_detector::{MatchDetector, MatchTransition};
pub use types::{
    CaptureZoneSide, HudMsgStream, HudVehiclePreset, LocalCaptureZone, LocalHudMessage,
    LocalMapInfo, LocalMapObject, LocalMissionSummary, LocalVehicleTelemetry,
    compute_specific_excess_power_ms, extract_capture_zones, extract_player_map_pos,
    parse_capture_zone_rgb, parse_hudmsg_json, parse_map_info_json, parse_map_objects_json,
    parse_mission_json, parse_vehicle_telemetry_json,
};
