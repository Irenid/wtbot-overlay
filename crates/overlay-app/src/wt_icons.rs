//! War Thunder UI icon atlas & `symbols_skyquake.ttf` vector glyph engine.
//!
//! Combines two authentic War Thunder icon sources with zero proprietary assets committed to
//! this public open-source repository:
//! 1. **War Thunder UI & Flag Sprite Atlas (`atlas.png` + `manifest.json`)** synced from the
//!    companion server (`GET /api/overlay/v1/icons/{manifest,atlas}`), cached on disk and
//!    uploaded once to GPU as a single `egui::TextureHandle` (full-color official War Thunder
//!    nation flags, audio speakers, LWS laser warning triangle, fire/repair/breech/scouting
//!    indicators, squad shields, ordnance, and minimap airfield/helipad markers).
//! 2. **War Thunder Symbol Font (`symbols_skyquake.ttf`)** synced via [`crate::wt_fonts`] and
//!    addressed explicitly via `FontFamily::Name("wt_symbols")` so every vehicle class, capture
//!    zone, combat badge, and navigation tab renders as a resolution-independent vector glyph
//!    dynamically tinted to match team/severity/formula colors without hijacking Latin text.
//!
//! When offline (before first server sync), every painting helper falls back deterministically
//! inside the exact same fixed layout slot so controls never shift width or height.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use arc_swap::ArcSwap;
use egui::{
    Align2, Color32, ColorImage, CornerRadius, FontFamily, FontId, Pos2, Rect, Response, Sense,
    Stroke, TextureHandle, TextureOptions, TextureWrapMode, Vec2,
};
use overlay_core::protocol::{OverlayIconSprite, OverlayIconsManifest};
use overlay_net::client::OverlayApiClient;
use sha2::{Digest, Sha256};

use crate::ui::theme::{COLOR_MUTED, COLOR_SHADOW, COLOR_TEXT, font_micro, rgba_const};

const MAX_ATLAS_BYTES: usize = 4 * 1024 * 1024;
const FILE_MANIFEST: &str = "manifest.json";
const FILE_ATLAS: &str = "atlas.png";
const FONT_FAMILY_WT_SYMBOLS: &str = "wt_symbols";

/// Complete catalog of verified official War Thunder `symbols_skyquake.ttf` vector glyphs
/// (visually audited against the game's 260-glyph `symbols_skyquake.ttf` contact sheet).
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum WtFontGlyph {
    // Official War Thunder radar / scoreboard vehicle class badges
    ClassFighter,
    ClassStrike,
    ClassBomber,
    ClassHeli,
    ClassHeavyTank,
    ClassMediumTank,
    ClassLightTank,
    ClassTankDestroyer,
    ClassSpaa,
    ClassDrone,

    // Official War Thunder vehicle silhouettes
    SilFighter,
    SilAttacker,
    SilBomber,
    SilPlaneTop,
    SilHeli,
    SilHeliFront,
    SilTank,
    SilTankSide,
    SilSpaa,
    SilBoat,
    SilShip,

    // Official War Thunder capture zone badges
    ZoneDiamondA,
    ZoneDiamondB,
    ZoneDiamondC,
    ZoneCircleA,
    ZoneCircleB,
    ZoneCircleC,

    // Official War Thunder nation marks (monochrome vector fallback for flags)
    NationGermany,
    NationUssr,
    NationUsa,
    NationBritain,
    NationJapan,
    NationChina,
    NationItaly,
    NationFrance,
    NationSweden,
    NationIsrael,

    // Combat, damage & tactical warnings
    Skull,
    SkullBold,
    SkullCrossbones,
    Fire,
    OilDrop,
    Wrench,
    Stopwatch,
    Hourglass,
    Track,
    CritExplosion,
    ImpactBlast,
    AirKill,
    LwsTarget,
    Lightning,
    Nuke,
    Checkmark,
    MedicalCross,

    // Ordnance & tactical roles
    Bomb,
    GuidedBomb,
    Missile,
    Rocket,
    SamLaunch,
    AmmoBelt,
    TankShell,
    AceWreath,
    DogfightCap,
    CrossedSabers,
    Shield,
    BrokenShield,
    ReserveCrate,

    // Recon, map & commander
    Binoculars,
    Crosshair,
    TargetRing,
    Compass,
    MapPin,
    TimedPin,
    Waypoint,
    Flag,
    Bugle,
    Lightbulb,
    CheckeredFlag,
    PlaneEta,

    // UI chrome, tabs & HUD Studio controls
    Gear,
    CursorLayout,
    ControlsWheel,
    Monitor,
    Gamepad,
    SyncArrows,
    Pulse,
    BarChart,
    List,
    Search,
    ExitDoor,
    Trophy,
    RegimentTower,
    CrewHelmets,
    Globe,
    SlashedEye,
    Star,
    ChevronUp,
    Plus,
}

impl WtFontGlyph {
    /// Returns the exact verified Unicode codepoint in War Thunder's `symbols_skyquake.ttf`.
    pub(crate) const fn ch(self) -> char {
        match self {
            Self::ClassFighter => '\u{2524}',
            Self::ClassStrike => '\u{251E}',
            Self::ClassBomber => '\u{2520}',
            Self::ClassHeli => '\u{2526}',
            Self::ClassHeavyTank => '\u{2528}',
            Self::ClassMediumTank => '\u{252C}',
            Self::ClassLightTank => '\u{252A}',
            Self::ClassTankDestroyer => '\u{252E}',
            Self::ClassSpaa => '\u{2530}',
            Self::ClassDrone => '\u{25EA}',

            Self::SilFighter => '\u{258D}',
            Self::SilAttacker => '\u{258F}',
            Self::SilBomber => '\u{258E}',
            Self::SilPlaneTop => '\u{25AD}',
            Self::SilHeli => '\u{250E}',
            Self::SilHeliFront => '\u{22A6}',
            Self::SilTank => '\u{2560}',
            Self::SilTankSide => '\u{25AE}',
            Self::SilSpaa => '\u{25AF}',
            Self::SilBoat => '\u{2519}',
            Self::SilShip => '\u{251A}',

            Self::ZoneDiamondA => '\u{2578}',
            Self::ZoneDiamondB => '\u{2579}',
            Self::ZoneDiamondC => '\u{257A}',
            Self::ZoneCircleA => '\u{257C}',
            Self::ZoneCircleB => '\u{257D}',
            Self::ZoneCircleC => '\u{257E}',

            Self::NationGermany => '\u{2580}',
            Self::NationUssr => '\u{2582}',
            Self::NationUsa => '\u{2583}',
            Self::NationBritain => '\u{2584}',
            Self::NationJapan => '\u{2585}',
            Self::NationChina => '\u{2586}',
            Self::NationItaly => '\u{25C4}',
            Self::NationFrance => '\u{25C5}',
            Self::NationSweden => '\u{25C6}',
            Self::NationIsrael => '\u{F059}',

            Self::Skull => '\u{259D}',
            Self::SkullBold => '\u{258A}',
            Self::SkullCrossbones => '\u{25B4}',
            Self::Fire => '\u{2590}',
            Self::OilDrop => '\u{2597}',
            Self::Wrench => '\u{25A8}',
            Self::Stopwatch => '\u{25A9}',
            Self::Hourglass => '\u{25AB}',
            Self::Track => '\u{2599}',
            Self::CritExplosion => '\u{2595}',
            Self::ImpactBlast => '\u{259A}',
            Self::AirKill => '\u{25A0}',
            Self::LwsTarget => '\u{25EC}',
            Self::Lightning => '\u{254D}',
            Self::Nuke => '\u{2622}',
            Self::Checkmark => '\u{2714}',
            Self::MedicalCross => '\u{25CC}',

            Self::Bomb => '\u{2513}',
            Self::GuidedBomb => '\u{2514}',
            Self::Missile => '\u{25A2}',
            Self::Rocket => '\u{2515}',
            Self::SamLaunch => '\u{25A4}',
            Self::AmmoBelt => '\u{25E8}',
            Self::TankShell => '\u{25A6}',
            Self::AceWreath => '\u{25B1}',
            Self::DogfightCap => '\u{25B0}',
            Self::CrossedSabers => '\u{258C}',
            Self::Shield => '\u{2566}',
            Self::BrokenShield => '\u{25E6}',
            Self::ReserveCrate => '\u{256A}',

            Self::Binoculars => '\u{2302}',
            Self::Crosshair => '\u{258B}',
            Self::TargetRing => '\u{250D}',
            Self::Compass => '\u{2567}',
            Self::MapPin => '\u{25B5}',
            Self::TimedPin => '\u{25B6}',
            Self::Waypoint => '\u{25B3}',
            Self::Flag => '\u{25B7}',
            Self::Bugle => '\u{2563}',
            Self::Lightbulb => '\u{2589}',
            Self::CheckeredFlag => '\u{25B9}',
            Self::PlaneEta => '\u{25B8}',

            Self::Gear => '\u{22E5}',
            Self::CursorLayout => '\u{25E7}',
            Self::ControlsWheel => '\u{25D8}',
            Self::Monitor => '\u{22C6}',
            Self::Gamepad => '\u{22C7}',
            Self::SyncArrows => '\u{2573}',
            Self::Pulse => '\u{2509}',
            Self::BarChart => '\u{250B}',
            Self::List => '\u{250C}',
            Self::Search => '\u{2321}',
            Self::ExitDoor => '\u{2421}',
            Self::Trophy => '\u{2419}',
            Self::RegimentTower => '\u{241D}',
            Self::CrewHelmets => '\u{25D9}',
            Self::Globe => '\u{256B}',
            Self::SlashedEye => '\u{25D6}',
            Self::Star => '\u{2510}',
            Self::ChevronUp => '\u{25BA}',
            Self::Plus => '\u{25EB}',
        }
    }
}

/// Curated official War Thunder `gameuiskin/*.svg` sprite IDs packed in the synced atlas.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum WtAtlasIcon {
    // Full-color War Thunder nation & operator flags
    FlagUsa,
    FlagGermany,
    FlagUssr,
    FlagBritain,
    FlagJapan,
    FlagChina,
    FlagItaly,
    FlagFrance,
    FlagSweden,
    FlagIsrael,
    FlagFinland,
    FlagHungary,
    FlagSouthAfrica,
    FlagCanada,
    FlagRepublicChina,

    // Audio & UI controls
    SoundOn,
    SoundOff,
    PresetMouseKeyboard,
    BtnEdit,
    BtnSearch,
    BtnUndo,
    BtnClose,
    Refresh,
    Trash,
    Locked,
    Unlocked,
    Check,
    TaskCheck,
    Hourglass,
    Timer,
    ReplayPlay,

    // Combat, damage & tactical warnings
    FireIndicator,
    ExtinguishFire,
    HitFire,
    HitCrew,
    HitModule,
    Repair,
    Dead,
    Skull,
    KillSkull,
    UrgentWarning,
    EngineState,
    GunState,
    BarrelState,
    TrackState,
    TurretDriveState,
    TransmissionState,
    RocketLauncherState,
    CrewGunner,
    CrewDriver,
    CrewHeal,
    CrewCount,
    ReloadWeapon,
    AmmoIndicator,
    Scouting,
    LwsAlert,

    // Ordnance & air roles
    Aam,
    Bombs,
    Rockets,
    Countermeasures,
    WeapMissile,
    WeapBomb,
    JetSilhouette,
    HeliSilhouette,
    MissileSilhouette,

    // Squadron, hangar readiness & commander
    SquadShield,
    BestSquad,
    SquadLeader,
    SquadReady,
    SquadNotReady,
    PlayerReady,
    PlayerNotReady,
    PlayerInGame,
    PlayerOnline,
    AceSkill,
    ChatAttack,

    // Tactical map markers & capture zones
    MapAirfield,
    MapHelipad,
    MapPlayerTank,
    MapInterestPoint,
    BasezoneA,
    BasezoneB,
    BasezoneC,
}

impl WtAtlasIcon {
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::FlagUsa => "flag_usa",
            Self::FlagGermany => "flag_germany",
            Self::FlagUssr => "flag_ussr",
            Self::FlagBritain => "flag_britain",
            Self::FlagJapan => "flag_japan",
            Self::FlagChina => "flag_china",
            Self::FlagItaly => "flag_italy",
            Self::FlagFrance => "flag_france",
            Self::FlagSweden => "flag_sweden",
            Self::FlagIsrael => "flag_israel",
            Self::FlagFinland => "flag_finland",
            Self::FlagHungary => "flag_hungary",
            Self::FlagSouthAfrica => "flag_south_africa",
            Self::FlagCanada => "flag_canada",
            Self::FlagRepublicChina => "flag_republic_china",

            Self::SoundOn => "sound_on",
            Self::SoundOff => "sound_off",
            Self::PresetMouseKeyboard => "preset_mouse_keyboard",
            Self::BtnEdit => "btn_edit",
            Self::BtnSearch => "btn_search",
            Self::BtnUndo => "btn_undo",
            Self::BtnClose => "btn_close",
            Self::Refresh => "refresh",
            Self::Trash => "trash",
            Self::Locked => "locked",
            Self::Unlocked => "unlocked",
            Self::Check => "check",
            Self::TaskCheck => "task_check",
            Self::Hourglass => "hourglass",
            Self::Timer => "timer",
            Self::ReplayPlay => "replay_play",

            Self::FireIndicator => "fire_indicator",
            Self::ExtinguishFire => "extinguish_fire",
            Self::HitFire => "hit_fire",
            Self::HitCrew => "hit_crew",
            Self::HitModule => "hit_module",
            Self::Repair => "repair",
            Self::Dead => "dead",
            Self::Skull => "skull",
            Self::KillSkull => "kill_skull",
            Self::UrgentWarning => "urgent_warning",
            Self::EngineState => "engine_state",
            Self::GunState => "gun_state",
            Self::BarrelState => "barrel_state",
            Self::TrackState => "track_state",
            Self::TurretDriveState => "turret_drive_state",
            Self::TransmissionState => "transmission_state",
            Self::RocketLauncherState => "rocket_launcher_state",
            Self::CrewGunner => "crew_gunner",
            Self::CrewDriver => "crew_driver",
            Self::CrewHeal => "crew_heal",
            Self::CrewCount => "crew_count",
            Self::ReloadWeapon => "reload_weapon",
            Self::AmmoIndicator => "ammo_indicator",
            Self::Scouting => "scouting",
            Self::LwsAlert => "lws_alert",

            Self::Aam => "aam",
            Self::Bombs => "bombs",
            Self::Rockets => "rockets",
            Self::Countermeasures => "countermeasures",
            Self::WeapMissile => "weap_missile",
            Self::WeapBomb => "weap_bomb",
            Self::JetSilhouette => "jet_silhouette",
            Self::HeliSilhouette => "heli_silhouette",
            Self::MissileSilhouette => "missile_silhouette",

            Self::SquadShield => "squad_shield",
            Self::BestSquad => "best_squad",
            Self::SquadLeader => "squad_leader",
            Self::SquadReady => "squad_ready",
            Self::SquadNotReady => "squad_not_ready",
            Self::PlayerReady => "player_ready",
            Self::PlayerNotReady => "player_not_ready",
            Self::PlayerInGame => "player_in_game",
            Self::PlayerOnline => "player_online",
            Self::AceSkill => "ace_skill",
            Self::ChatAttack => "chat_attack",

            Self::MapAirfield => "map_airfield",
            Self::MapHelipad => "map_helipad",
            Self::MapPlayerTank => "map_player_tank",
            Self::MapInterestPoint => "map_interestpoint",
            Self::BasezoneA => "basezone_a",
            Self::BasezoneB => "basezone_b",
            Self::BasezoneC => "basezone_c",
        }
    }

    /// True for full-color War Thunder artwork that should be rendered with `Color32::WHITE`
    /// rather than tinted by monochrome UI text colors.
    pub(crate) const fn is_full_color(self) -> bool {
        matches!(
            self,
            Self::FlagUsa
                | Self::FlagGermany
                | Self::FlagUssr
                | Self::FlagBritain
                | Self::FlagJapan
                | Self::FlagChina
                | Self::FlagItaly
                | Self::FlagFrance
                | Self::FlagSweden
                | Self::FlagIsrael
                | Self::FlagFinland
                | Self::FlagHungary
                | Self::FlagSouthAfrica
                | Self::FlagCanada
                | Self::FlagRepublicChina
                | Self::TaskCheck
                | Self::Timer
                | Self::Dead
                | Self::Skull
                | Self::UrgentWarning
                | Self::WeapMissile
                | Self::WeapBomb
                | Self::SquadShield
                | Self::BestSquad
                | Self::SquadReady
                | Self::PlayerReady
                | Self::AceSkill
                | Self::MapPlayerTank
                | Self::MapInterestPoint
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct SpriteUv {
    uv: Rect,
    aspect: f32,
}

/// Decoded War Thunder sprite atlas ready to upload to `egui`.
#[derive(Clone)]
pub(crate) struct LoadedWtIconAtlas {
    pub(crate) version: Option<String>,
    pub(crate) image: ColorImage,
    sprites: HashMap<String, SpriteUv>,
}

impl std::fmt::Debug for LoadedWtIconAtlas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedWtIconAtlas")
            .field("version", &self.version)
            .field("size", &self.image.size)
            .field("sprite_count", &self.sprites.len())
            .finish()
    }
}

/// Lock-free snapshot of the active War Thunder icon atlas.
#[derive(Debug, Clone, Default)]
pub(crate) struct WtIconAtlasSnapshot {
    pub(crate) generation: u64,
    pub(crate) version: Option<String>,
    pub(crate) atlas: Option<Arc<LoadedWtIconAtlas>>,
}

#[derive(Clone)]
struct CtxAtlasCache {
    generation: u64,
    texture: TextureHandle,
    atlas: Arc<LoadedWtIconAtlas>,
}

static ATLAS_STORE: OnceLock<ArcSwap<WtIconAtlasSnapshot>> = OnceLock::new();
static ATLAS_GEN: AtomicU64 = AtomicU64::new(0);

fn atlas_store() -> &'static ArcSwap<WtIconAtlasSnapshot> {
    ATLAS_STORE.get_or_init(|| ArcSwap::from_pointee(WtIconAtlasSnapshot::default()))
}

/// Publishes a decoded War Thunder icon atlas for lock-free GPU upload on the next frame.
pub(crate) fn publish_icon_atlas(atlas: LoadedWtIconAtlas) {
    let version = atlas.version.clone();
    let next_gen = ATLAS_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    atlas_store().store(Arc::new(WtIconAtlasSnapshot {
        generation: next_gen,
        version,
        atlas: Some(Arc::new(atlas)),
    }));
}

/// Lock-free read of the current War Thunder icon atlas snapshot.
pub(crate) fn current_snapshot() -> Arc<WtIconAtlasSnapshot> {
    atlas_store().load_full()
}

/// True when War Thunder's `symbols_skyquake.ttf` font has been published globally.
pub(crate) fn wt_symbols_available() -> bool {
    crate::wt_fonts::current_snapshot().fonts.is_some()
}

/// True when War Thunder's `symbols_skyquake.ttf` font is actually installed into `ctx`
/// (preventing `□` tofu glyphs before font sync completes or in isolated `egui::Context`s).
pub(crate) fn wt_symbols_ready_in_ctx(ctx: &egui::Context) -> bool {
    wt_symbols_available()
        && ctx.fonts(|f| {
            f.lock()
                .fonts
                .definitions()
                .font_data
                .contains_key(FONT_FAMILY_WT_SYMBOLS)
        })
}

/// True when `ctx` has `symbols_skyquake.ttf` installed AND actually contains `glyph`'s codepoint.
pub(crate) fn has_wt_glyph_in_ctx(ctx: &egui::Context, glyph: WtFontGlyph) -> bool {
    wt_symbols_ready_in_ctx(ctx)
        && ctx.fonts(|f| {
            let font_id = FontId::new(14.0, FontFamily::Name(FONT_FAMILY_WT_SYMBOLS.into()));
            f.has_glyph(&font_id, glyph.ch())
        })
}

/// True when either the specified atlas sprite or `symbols_skyquake.ttf` glyph is ready to paint.
pub(crate) fn has_icon_asset(
    ctx: &egui::Context,
    atlas: Option<WtAtlasIcon>,
    glyph: Option<WtFontGlyph>,
) -> bool {
    if let Some(a) = atlas
        && lookup_ctx_sprite(ctx, a).is_some()
    {
        return true;
    }
    glyph.is_some_and(|g| has_wt_glyph_in_ctx(ctx, g))
}

/// Ensures the per-`egui::Context` GPU texture for the War Thunder icon atlas is up to date.
pub(crate) fn sync_egui_texture(ctx: &egui::Context) {
    let snap = current_snapshot();
    let Some(atlas) = snap.atlas.as_ref().map(Arc::clone) else {
        return;
    };
    let key = egui::Id::new("wtbot_wt_icon_atlas_tex");
    let up_to_date = ctx.data(|d| {
        d.get_temp::<CtxAtlasCache>(key)
            .is_some_and(|c| c.generation == snap.generation)
    });
    if up_to_date {
        return;
    }
    let opts = TextureOptions {
        magnification: egui::TextureFilter::Linear,
        minification: egui::TextureFilter::Linear,
        wrap_mode: TextureWrapMode::ClampToEdge,
        mipmap_mode: Some(egui::TextureFilter::Linear),
    };
    let texture = ctx.load_texture("wt_overlay_icon_atlas", atlas.image.clone(), opts);
    ctx.data_mut(|d| {
        d.insert_temp(
            key,
            CtxAtlasCache {
                generation: snap.generation,
                texture,
                atlas,
            },
        );
    });
}

fn lookup_ctx_sprite(
    ctx: &egui::Context,
    icon: WtAtlasIcon,
) -> Option<(egui::TextureId, SpriteUv)> {
    let key = egui::Id::new("wtbot_wt_icon_atlas_tex");
    ctx.data(|d| {
        let cached = d.get_temp::<CtxAtlasCache>(key)?;
        let sprite = *cached.atlas.sprites.get(icon.id())?;
        Some((cached.texture.id(), sprite))
    })
}

/// Resolves the local disk cache directory for downloaded War Thunder icon atlas assets.
pub(crate) fn default_icon_cache_dir(config_path: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA")
            && !local.trim().is_empty()
        {
            return PathBuf::from(local).join("wtbot-overlay").join("icons");
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(xdg_cache) = std::env::var("XDG_CACHE_HOME")
            && !xdg_cache.trim().is_empty()
        {
            return PathBuf::from(xdg_cache).join("wtbot-overlay").join("icons");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join(".cache")
                .join("wtbot-overlay")
                .join("icons");
        }
    }
    config_path
        .parent()
        .map_or_else(|| PathBuf::from("icons-cache"), |p| p.join("icons-cache"))
}

/// Loads cached (or user-placed `<config_dir>/icons/`) War Thunder icon atlas synchronously on boot.
pub(crate) fn load_cached_icon_atlas(config_path: &Path) -> Option<LoadedWtIconAtlas> {
    if let Some(user_dir) = config_path.parent().map(|p| p.join("icons"))
        && let Some(loaded) = load_icon_atlas_from_dir(&user_dir)
    {
        return Some(loaded);
    }
    let cache_dir = default_icon_cache_dir(config_path);
    load_icon_atlas_from_dir(&cache_dir)
}

#[cfg(test)]
pub(crate) fn load_icon_atlas_from_dir_for_test(dir: &Path) -> Option<LoadedWtIconAtlas> {
    load_icon_atlas_from_dir(dir)
}

fn load_icon_atlas_from_dir(dir: &Path) -> Option<LoadedWtIconAtlas> {
    let manifest_raw = fs::read(dir.join(FILE_MANIFEST)).ok()?;
    let manifest: OverlayIconsManifest = serde_json::from_slice(&manifest_raw).ok()?;
    let png_bytes = fs::read(dir.join(FILE_ATLAS)).ok()?;
    decode_atlas(manifest, &png_bytes).ok()
}

/// Syncs the War Thunder icon sprite atlas from `GET /api/overlay/v1/icons/{manifest,atlas}`,
/// verifying SHA-256 integrity and skipping downloads when disk cache matches.
pub(crate) async fn sync_icon_atlas_from_server(
    server_base: &str,
    config_path: &Path,
) -> Result<Option<LoadedWtIconAtlas>, String> {
    let cache_dir = default_icon_cache_dir(config_path);
    sync_icon_atlas_into(server_base, &cache_dir).await
}

async fn sync_icon_atlas_into(
    server_base: &str,
    cache_dir: &Path,
) -> Result<Option<LoadedWtIconAtlas>, String> {
    let client = OverlayApiClient::new(server_base, None)?;
    let manifest = client.fetch_icons_manifest().await?;
    let Some(expected_sha) = manifest
        .sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| s.len() == 64)
    else {
        return Ok(None);
    };
    if manifest.icons.is_empty() || manifest.width == 0 || manifest.height == 0 {
        return Ok(None);
    }

    let atlas_path = cache_dir.join(FILE_ATLAS);
    let manifest_path = cache_dir.join(FILE_MANIFEST);

    let cached_png = fs::read(&atlas_path)
        .ok()
        .filter(|bytes| !bytes.is_empty() && bytes.len() <= MAX_ATLAS_BYTES)
        .filter(|bytes| sha256_hex(bytes).eq_ignore_ascii_case(expected_sha));

    let current = current_snapshot();
    if cached_png.is_some()
        && current.atlas.is_some()
        && manifest.version.is_some()
        && current.version == manifest.version
    {
        return Ok(None);
    }

    let png_bytes = if let Some(bytes) = cached_png {
        bytes
    } else {
        let bytes = client.download_icons_atlas(expected_sha).await?;
        let _ = fs::create_dir_all(cache_dir);
        write_file_atomic(&atlas_path, &bytes)?;
        bytes
    };

    let manifest_json = serde_json::to_vec_pretty(&manifest)
        .map_err(|err| format!("serialize icons manifest: {err}"))?;
    let _ = fs::create_dir_all(cache_dir);
    let _ = write_file_atomic(&manifest_path, &manifest_json);

    let loaded = decode_atlas(manifest, &png_bytes)?;
    Ok(Some(loaded))
}

fn decode_atlas(
    manifest: OverlayIconsManifest,
    png_bytes: &[u8],
) -> Result<LoadedWtIconAtlas, String> {
    if png_bytes.is_empty() || png_bytes.len() > MAX_ATLAS_BYTES {
        return Err("icon atlas PNG size out of bounds".to_owned());
    }
    let decoded = image::load_from_memory_with_format(png_bytes, image::ImageFormat::Png)
        .map_err(|err| format!("decode icon atlas PNG: {err}"))?;
    let rgba = decoded.to_rgba8();
    let img_w = rgba.width();
    let img_h = rgba.height();
    if img_w == 0 || img_h == 0 {
        return Err("icon atlas PNG has zero dimensions".to_owned());
    }
    #[allow(clippy::cast_precision_loss)]
    let wf = img_w as f32;
    #[allow(clippy::cast_precision_loss)]
    let hf = img_h as f32;

    let mut sprites = HashMap::with_capacity(manifest.icons.len());
    for OverlayIconSprite { id, x, y, w, h } in manifest.icons {
        if w == 0 || h == 0 || x.saturating_add(w) > img_w || y.saturating_add(h) > img_h {
            continue;
        }
        #[allow(clippy::cast_precision_loss)]
        let uv = Rect::from_min_max(
            Pos2::new(x as f32 / wf, y as f32 / hf),
            Pos2::new((x + w) as f32 / wf, (y + h) as f32 / hf),
        );
        #[allow(clippy::cast_precision_loss)]
        let aspect = (w as f32 / h as f32).clamp(0.25, 4.0);
        sprites.insert(id, SpriteUv { uv, aspect });
    }
    if sprites.is_empty() {
        return Err("icon atlas manifest contained no valid sprite bounds".to_owned());
    }
    let color_image = ColorImage::from_rgba_unmultiplied([img_w as usize, img_h as usize], &rgba);
    Ok(LoadedWtIconAtlas {
        version: manifest.version,
        image: color_image,
        sprites,
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = target.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|err| format!("write {}: {err}", tmp.display()))?;
    #[cfg(target_os = "windows")]
    if target.exists() {
        let _ = fs::remove_file(target);
    }
    fs::rename(&tmp, target).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!("rename {} -> {}: {err}", tmp.display(), target.display())
    })
}

// ---------------------------------------------------------------------------
// Direct UI painting primitives (atlas sprites, `symbols_skyquake` glyphs, flags)
// ---------------------------------------------------------------------------

/// Paints one `symbols_skyquake.ttf` vector glyph centered at `center` with crisp drop shadow.
/// Returns `true` if `wt_symbols` is loaded and painted, `false` when offline.
pub(crate) fn paint_wt_glyph_at(
    painter: &egui::Painter,
    center: Pos2,
    glyph: WtFontGlyph,
    size: f32,
    color: Color32,
    shadow: bool,
) -> bool {
    if !has_wt_glyph_in_ctx(painter.ctx(), glyph) {
        return false;
    }
    let font = FontId::new(size, FontFamily::Name(FONT_FAMILY_WT_SYMBOLS.into()));
    let mut buf = [0_u8; 4];
    let text: &str = glyph.ch().encode_utf8(&mut buf);
    let pos = Pos2::new(center.x.round(), center.y.round());
    if shadow {
        let sc = Color32::from_rgba_unmultiplied(
            COLOR_SHADOW.r(),
            COLOR_SHADOW.g(),
            COLOR_SHADOW.b(),
            u8::try_from((u16::from(color.a()) * u16::from(COLOR_SHADOW.a())) / 255).unwrap_or(180),
        );
        painter.text(
            pos + Vec2::new(0.8, 0.9),
            Align2::CENTER_CENTER,
            text,
            font.clone(),
            sc,
        );
    }
    painter.text(pos, Align2::CENTER_CENTER, text, font, color);
    true
}

/// Allocates a fixed `box_size × box_size` slot and paints a `symbols_skyquake.ttf` glyph.
pub(crate) fn paint_wt_glyph(
    ui: &mut egui::Ui,
    glyph: WtFontGlyph,
    box_size: f32,
    color: Color32,
    shadow: bool,
) -> bool {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(box_size), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return wt_symbols_ready_in_ctx(ui.ctx());
    }
    paint_wt_glyph_at(
        ui.painter(),
        rect.center(),
        glyph,
        box_size * 0.94,
        color,
        shadow,
    )
}

/// Paints a sprite from the War Thunder icon atlas centered at `center`, scaled cleanly to fit
/// within `max_size × max_size` while preserving its exact aspect ratio.
/// Full-color War Thunder artwork automatically uses `Color32::WHITE` (preserving alpha from `tint`).
pub(crate) fn paint_wt_atlas_icon_at(
    painter: &egui::Painter,
    ctx: &egui::Context,
    center: Pos2,
    icon: WtAtlasIcon,
    max_size: f32,
    tint: Color32,
) -> bool {
    let Some((tex_id, sprite)) = lookup_ctx_sprite(ctx, icon) else {
        return false;
    };
    let (w, h) = if sprite.aspect >= 1.0 {
        (max_size, (max_size / sprite.aspect).max(1.0))
    } else {
        ((max_size * sprite.aspect).max(1.0), max_size)
    };
    let rect = Rect::from_center_size(
        Pos2::new(center.x.round(), center.y.round()),
        Vec2::new(w, h),
    );
    let effective_tint = if icon.is_full_color() {
        Color32::from_rgba_unmultiplied(255, 255, 255, tint.a())
    } else {
        tint
    };
    painter.image(tex_id, rect, sprite.uv, effective_tint);
    true
}

/// Allocates a fixed `box_size × box_size` slot and paints the preferred War Thunder icon:
/// 1. Official War Thunder `gameuiskin` atlas sprite (if provided & synced),
/// 2. Official War Thunder `symbols_skyquake.ttf` vector glyph (if provided & synced),
/// 3. Subtle geometric fallback dot so alignment remains 100% invariant offline.
pub(crate) fn paint_wt_icon(
    ui: &mut egui::Ui,
    atlas: Option<WtAtlasIcon>,
    glyph: Option<WtFontGlyph>,
    box_size: f32,
    tint: Color32,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(box_size), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_wt_icon_at(
            ui.painter(),
            ui.ctx(),
            rect.center(),
            atlas,
            glyph,
            box_size,
            tint,
            false,
        );
    }
    resp
}

/// Direct-coordinate version of [`paint_wt_icon`] for custom buttons, nav tabs, and map markers.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_wt_icon_at(
    painter: &egui::Painter,
    ctx: &egui::Context,
    center: Pos2,
    atlas: Option<WtAtlasIcon>,
    glyph: Option<WtFontGlyph>,
    size: f32,
    tint: Color32,
    shadow: bool,
) -> bool {
    if let Some(a) = atlas
        && paint_wt_atlas_icon_at(painter, ctx, center, a, size, tint)
    {
        return true;
    }
    if let Some(g) = glyph
        && paint_wt_glyph_at(painter, center, g, size * 0.94, tint, shadow)
    {
        return true;
    }
    // Minimal offline placeholder dot preserving exact visual rhythm when neither asset is synced yet.
    painter.circle_filled(center, (size * 0.16).clamp(1.6, 2.8), tint);
    false
}

/// Maps any War Thunder country code / label (`"USA"`, `"usa"`, `"country_germany"`, `"GER"`,
/// `"USSR"`, `"UK"`, `"britain"`, etc.) to its official atlas flag sprite, font nation emblem,
/// and compact display label.
pub(crate) fn resolve_wt_nation(
    raw: &str,
) -> (Option<WtAtlasIcon>, Option<WtFontGlyph>, &'static str) {
    let norm = raw.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    let key = norm.strip_prefix("country_").unwrap_or(&norm);
    match key {
        "usa" | "us" | "usa_modern" | "united_states" => (
            Some(WtAtlasIcon::FlagUsa),
            Some(WtFontGlyph::NationUsa),
            "USA",
        ),
        "germany" | "ger" | "de" | "germ" | "germany_modern" => (
            Some(WtAtlasIcon::FlagGermany),
            Some(WtFontGlyph::NationGermany),
            "GER",
        ),
        "ussr" | "ru" | "rus" | "russia" | "soviet" | "soviet_union" => (
            Some(WtAtlasIcon::FlagUssr),
            Some(WtFontGlyph::NationUssr),
            "USSR",
        ),
        "britain" | "uk" | "gb" | "gbr" | "great_britain" => (
            Some(WtAtlasIcon::FlagBritain),
            Some(WtFontGlyph::NationBritain),
            "UK",
        ),
        "japan" | "jp" | "jpn" => (
            Some(WtAtlasIcon::FlagJapan),
            Some(WtFontGlyph::NationJapan),
            "JPN",
        ),
        "china" | "cn" | "chn" => (
            Some(WtAtlasIcon::FlagChina),
            Some(WtFontGlyph::NationChina),
            "CHN",
        ),
        "italy" | "it" | "ita" | "italy_modern" => (
            Some(WtAtlasIcon::FlagItaly),
            Some(WtFontGlyph::NationItaly),
            "ITA",
        ),
        "france" | "fr" | "fra" => (
            Some(WtAtlasIcon::FlagFrance),
            Some(WtFontGlyph::NationFrance),
            "FRA",
        ),
        "sweden" | "se" | "swe" => (
            Some(WtAtlasIcon::FlagSweden),
            Some(WtFontGlyph::NationSweden),
            "SWE",
        ),
        "israel" | "il" | "isr" => (
            Some(WtAtlasIcon::FlagIsrael),
            Some(WtFontGlyph::NationIsrael),
            "ISR",
        ),
        "finland" | "fi" | "fin" => (
            Some(WtAtlasIcon::FlagFinland),
            Some(WtFontGlyph::NationSweden),
            "FIN",
        ),
        "hungary" | "hu" | "hun" => (
            Some(WtAtlasIcon::FlagHungary),
            Some(WtFontGlyph::NationItaly),
            "HUN",
        ),
        "south_africa" | "za" | "rsa" => (
            Some(WtAtlasIcon::FlagSouthAfrica),
            Some(WtFontGlyph::NationBritain),
            "RSA",
        ),
        "canada" | "ca" | "can" => (
            Some(WtAtlasIcon::FlagCanada),
            Some(WtFontGlyph::NationBritain),
            "CAN",
        ),
        "republic_china" | "roc" | "taiwan" | "tw" => (
            Some(WtAtlasIcon::FlagRepublicChina),
            Some(WtFontGlyph::NationChina),
            "ROC",
        ),
        _ => (None, None, ""),
    }
}

/// Paints an official War Thunder nation flag (`3:2` crisp framed sprite at `height` px) with
/// tooltip, falling back cleanly to the official `symbols_skyquake.ttf` nation emblem glyph
/// or compact tag when offline.
pub(crate) fn paint_wt_flag(
    ui: &mut egui::Ui,
    raw_country: &str,
    height: f32,
    alpha: f32,
) -> Response {
    let (atlas_opt, glyph_opt, short_code) = resolve_wt_nation(raw_country);
    let label = if short_code.is_empty() {
        raw_country.trim()
    } else {
        short_code
    };
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;

    if let Some(flag_icon) = atlas_opt
        && let Some((tex_id, sprite)) = lookup_ctx_sprite(ui.ctx(), flag_icon)
    {
        let h = height.max(10.0);
        let w = (h * sprite.aspect).round().max(14.0);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
        if ui.is_rect_visible(rect) {
            let p = ui.painter();
            let draw_r = Rect::from_min_size(
                Pos2::new(rect.min.x.round(), rect.min.y.round()),
                Vec2::new(w, h),
            );
            p.image(
                tex_id,
                draw_r,
                sprite.uv,
                Color32::from_rgba_unmultiplied(255, 255, 255, a),
            );
            p.rect_stroke(
                draw_r,
                CornerRadius::same(1),
                Stroke::new(
                    1.0_f32,
                    Color32::from_rgba_unmultiplied(
                        0,
                        0,
                        0,
                        u8::try_from((u16::from(a) * 165) / 255).unwrap_or(140),
                    ),
                ),
                egui::StrokeKind::Inside,
            );
        }
        return resp.on_hover_text(label);
    }

    if let Some(glyph) = glyph_opt
        && wt_symbols_ready_in_ctx(ui.ctx())
    {
        let sz = (height + 1.0).max(12.0);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(sz + 2.0, sz), Sense::hover());
        if ui.is_rect_visible(rect) {
            let col =
                Color32::from_rgba_unmultiplied(COLOR_TEXT.r(), COLOR_TEXT.g(), COLOR_TEXT.b(), a);
            paint_wt_glyph_at(ui.painter(), rect.center(), glyph, sz, col, true);
        }
        return resp.on_hover_text(label);
    }

    // Crisp text badge fallback when neither atlas nor WT fonts are synced yet.
    let font = font_micro((height - 2.0).clamp(9.0, 11.0));
    let text_col =
        Color32::from_rgba_unmultiplied(COLOR_MUTED.r(), COLOR_MUTED.g(), COLOR_MUTED.b(), a);
    let g = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, text_col);
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new((g.size().x + 6.0).ceil(), height.max(12.0)),
        Sense::hover(),
    );
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.rect_filled(
            rect,
            CornerRadius::same(2),
            rgba_const(
                26,
                33,
                40,
                u8::try_from((u16::from(a) * 175) / 255).unwrap_or(150),
            ),
        );
        p.galley(
            Pos2::new(
                (rect.center().x - g.size().x * 0.5).round(),
                (rect.center().y - g.size().y * 0.5).round(),
            ),
            g,
            text_col,
        );
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_all_ten_war_thunder_nations_and_aliases() {
        for (raw, expected_icon, expected_code) in [
            ("USA", WtAtlasIcon::FlagUsa, "USA"),
            ("country_germany", WtAtlasIcon::FlagGermany, "GER"),
            ("ger", WtAtlasIcon::FlagGermany, "GER"),
            ("USSR", WtAtlasIcon::FlagUssr, "USSR"),
            ("britain", WtAtlasIcon::FlagBritain, "UK"),
            ("UK", WtAtlasIcon::FlagBritain, "UK"),
            ("japan", WtAtlasIcon::FlagJapan, "JPN"),
            ("china", WtAtlasIcon::FlagChina, "CHN"),
            ("italy", WtAtlasIcon::FlagItaly, "ITA"),
            ("france", WtAtlasIcon::FlagFrance, "FRA"),
            ("sweden", WtAtlasIcon::FlagSweden, "SWE"),
            ("israel", WtAtlasIcon::FlagIsrael, "ISR"),
        ] {
            let (icon, glyph, code) = resolve_wt_nation(raw);
            assert_eq!(icon, Some(expected_icon), "flag mismatch for {raw}");
            assert!(glyph.is_some(), "missing symbol glyph fallback for {raw}");
            assert_eq!(code, expected_code);
        }
    }

    #[test]
    fn decodes_real_wt_icon_atlas_when_dir_is_provided() {
        let Ok(dir) = std::env::var("WTBOT_OVERLAY_TEST_WT_ICONS_DIR") else {
            return;
        };
        let loaded = load_icon_atlas_from_dir(Path::new(&dir))
            .expect("expected valid atlas.png + manifest.json in WTBOT_OVERLAY_TEST_WT_ICONS_DIR");
        assert!(loaded.image.size[0] >= 64);
        assert!(loaded.image.size[1] >= 64);
        for icon in [
            WtAtlasIcon::FlagUsa,
            WtAtlasIcon::FlagGermany,
            WtAtlasIcon::FlagUssr,
            WtAtlasIcon::SoundOn,
            WtAtlasIcon::SoundOff,
            WtAtlasIcon::FireIndicator,
            WtAtlasIcon::Repair,
            WtAtlasIcon::LwsAlert,
            WtAtlasIcon::Scouting,
            WtAtlasIcon::MapAirfield,
            WtAtlasIcon::MapHelipad,
        ] {
            assert!(
                loaded.sprites.contains_key(icon.id()),
                "missing sprite {}",
                icon.id()
            );
        }
    }
}
