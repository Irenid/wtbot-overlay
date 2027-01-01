//! Typed, self-describing settings bundles & granular HUD fragments (`.wtov.json` and
//! compressed clipboard share codes `wtov1:...`), security analyzer, safe merge engine, and
//! smart cross-widget formula-remapping subtree paste.
//!
//! # Security Guarantees
//!
//! - **Zero secrets, zero host bindings, zero billing/entitlement flags, zero hidden PII.**
//! - **Anti-zip-bomb decoding:** hard 4 MiB decompressed cap via `Read::take(MAX + 1)` and
//!   8-byte SHA-256 integrity checksum on `wtov1:...` share codes.
//! - **Quarantine of disruptive hotkeys:** privileged actions (`QuitOverlay`, `ResetRoom`,
//!   `CommanderPing`, `ReconnectServer`) and bare gameplay keys without modifiers are flagged
//!   in [`ImportPreview`] and imported disabled (`enabled = false`) unless explicitly approved.
//! - **Anti-lockout & anti-phishing:** warns if `ToggleEditMode` would be unbound, previews
//!   every `CustomText` template before applying, and keeps optional personal `server_url`
//!   changes strictly unchecked by default (and clears `session_token` whenever accepted).

use std::collections::{HashMap, HashSet};
use std::io::{Read as _, Write as _};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::color_engine::{ColorGradient, StyleSpec};
use crate::config::{
    AudioSection, ClientConfig, DisplayMode, MAX_HOTKEY_BINDINGS, normalize_server_url,
};
use crate::hotkeys::{HotkeyAction, HotkeyBinding, HotkeyRiskReason};
use crate::hud_schema::{
    HudNode, HudProfile, HudWorkspace, MAX_PROFILE_NODES, MAX_PROFILES, MAX_SAVED_STYLES,
    MAX_USER_TEMPLATES, NodeContent, ProfileRoutingConfig, SavedStylePreset,
    VehicleProfileBindings, WidgetKind,
};
use crate::storage::{
    GeneralSettings, MAX_CONFIG_FILE_BYTES, PortableCaptureSettings, PortableHotkeysSettings,
    PortableSettings, STORAGE_FORMAT_ID, STORAGE_SCHEMA_URL, STORAGE_SCHEMA_VERSION,
    UpdaterPolicySettings, WindowedLegacySettings, sanitize_multiline, sanitize_single_line,
    strip_jsonc,
};

/// Prefix for compressed, checksummed clipboard share strings (`wtov1:<base64url>`).
pub const SHARE_CODE_PREFIX: &str = "wtov1:";

/// Maximum raw encoded input accepted for file/clipboard decoding (4 MiB).
pub const MAX_IMPORT_ENCODED_BYTES: usize = MAX_CONFIG_FILE_BYTES;

/// Maximum decompressed JSON bytes allowed when decoding `wtov1:...` share strings (anti-zip-bomb).
pub const MAX_IMPORT_DECOMPRESSED_BYTES: usize = 4 * 1024 * 1024;

/// Length of the truncated SHA-256 integrity tag prepended to `wtov1:` deflate payloads.
const SHARE_CHECKSUM_LEN: usize = 8;

/// Optional human metadata attached to an exported package (never contains OS/user/host PII).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PackageMeta {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app_version: String,
}

impl PackageMeta {
    pub fn is_empty(&self) -> bool {
        self.name.trim().is_empty()
            && self.description.trim().is_empty()
            && self.app_version.trim().is_empty()
    }

    pub fn sanitize(&mut self) {
        self.name = sanitize_single_line(&self.name, 96);
        self.description = sanitize_multiline(&self.description, 512);
        self.app_version = sanitize_single_line(&self.app_version, 32);
    }
}

/// Future-proof optional Ed25519 signature envelope for official / squadron-verified packs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSignature {
    pub alg: String,
    pub key_id: String,
    pub sig: String,
}

impl PackageSignature {
    pub fn sanitize(&mut self) {
        self.alg = sanitize_single_line(&self.alg, 24);
        self.key_id = sanitize_single_line(&self.key_id, 64);
        self.sig = sanitize_single_line(&self.sig, 256);
    }
}

/// Sparse HUD section payload inside a `bundle` (omitted fields stay untouched on import).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PartialHudBundle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_profile_id: Option<String>,
    #[serde(
        default,
        alias = "auto_switch",
        skip_serializing_if = "Option::is_none"
    )]
    pub bindings: Option<VehicleProfileBindings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<ProfileRoutingConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profiles: Option<Vec<HudProfile>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_templates: Option<Vec<HudProfile>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_styles: Option<Vec<SavedStylePreset>>,
}

impl PartialHudBundle {
    pub fn is_empty(&self) -> bool {
        self.active_profile_id.is_none()
            && self.bindings.is_none()
            && self.routing.is_none()
            && self.profiles.is_none()
            && self.user_templates.is_none()
            && self.saved_styles.is_none()
    }

    pub fn sanitize(&mut self) {
        if let Some(id) = &mut self.active_profile_id {
            let clean = crate::storage::sanitize_identifier(id, 64);
            if clean.is_empty() {
                self.active_profile_id = None;
            } else {
                *id = clean;
            }
        }
        if let Some(profiles) = &mut self.profiles {
            if profiles.len() > MAX_PROFILES {
                profiles.truncate(MAX_PROFILES);
            }
            for p in profiles.iter_mut() {
                p.sanitize();
            }
        }
        if let Some(templates) = &mut self.user_templates {
            if templates.len() > MAX_USER_TEMPLATES {
                templates.truncate(MAX_USER_TEMPLATES);
            }
            for t in templates.iter_mut() {
                t.sanitize();
            }
        }
        if let Some(styles) = &mut self.saved_styles {
            if styles.len() > MAX_SAVED_STYLES {
                styles.truncate(MAX_SAVED_STYLES);
            }
            for s in styles.iter_mut() {
                s.sanitize();
            }
        }
    }
}

/// Sparse portable settings bundle (when all sections are populated, wire-identical to `settings.json`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PartialSettingsBundle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub general: Option<GeneralSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioSection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<PortableCaptureSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updater_policy: Option<UpdaterPolicySettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotkeys: Option<PortableHotkeysSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hud: Option<PartialHudBundle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windowed: Option<WindowedLegacySettings>,
    /// Optional Tier-2 field for personal same-user migration (NEVER auto-applied; NEVER carries tokens).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personal_server_url: Option<String>,
    /// Optional Tier-2 field for personal migration (`overlay` vs `windowed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personal_display_mode: Option<DisplayMode>,
}

impl PartialSettingsBundle {
    pub fn is_empty(&self) -> bool {
        self.general.is_none()
            && self.audio.is_none()
            && self.capture.is_none()
            && self.updater_policy.is_none()
            && self.hotkeys.is_none()
            && self.hud.as_ref().is_none_or(PartialHudBundle::is_empty)
            && self.windowed.is_none()
            && self.personal_server_url.is_none()
            && self.personal_display_mode.is_none()
    }

    pub fn sanitize(&mut self) {
        if let Some(g) = &mut self.general {
            g.clamp();
        }
        if let Some(a) = &mut self.audio {
            a.volume = if a.volume.is_finite() {
                a.volume.clamp(0.0, 1.0)
            } else {
                AudioSection::default().volume
            };
        }
        if let Some(c) = &mut self.capture {
            c.clamp();
        }
        if let Some(u) = &mut self.updater_policy {
            u.clamp();
        }
        if let Some(h) = &mut self.hotkeys {
            h.clamp();
        }
        if let Some(hud) = &mut self.hud {
            hud.sanitize();
            if hud.is_empty() {
                self.hud = None;
            }
        }
        if let Some(url) = &mut self.personal_server_url {
            match normalize_server_url(url) {
                Ok(norm) => *url = norm,
                Err(_) => self.personal_server_url = None,
            }
        }
    }
}

/// Typed payload carried inside an [`OverlayPackage`] (full bundle or any single part).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum OverlayFragment {
    /// Complete configuration or sparse subset of portable sections (identical schema to `settings.json`).
    Bundle(PartialSettingsBundle),
    /// Single HUD profile with optional linked hotkeys referencing this profile or its nodes.
    HudProfile {
        profile: HudProfile,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        linked_hotkeys: Vec<HotkeyBinding>,
    },
    /// One or more HUD widgets and/or Group containers with all recursive descendants.
    HudNodes {
        nodes: Vec<HudNode>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        source_profile_name: String,
    },
    /// One or more reusable HUD templates.
    HudTemplates { templates: Vec<HudProfile> },
    /// Single reusable widget/group style specification.
    HudStyle {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        name: String,
        style: StyleSpec,
    },
    /// Single formula-driven color gradient ramp.
    ColorGradient {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        name: String,
        gradient: ColorGradient,
    },
    /// Portable hotkey bindings pack.
    Hotkeys { bindings: Vec<HotkeyBinding> },
}

impl OverlayFragment {
    pub const fn kind_id(&self) -> &'static str {
        match self {
            Self::Bundle(_) => "bundle",
            Self::HudProfile { .. } => "hud_profile",
            Self::HudNodes { .. } => "hud_nodes",
            Self::HudTemplates { .. } => "hud_templates",
            Self::HudStyle { .. } => "hud_style",
            Self::ColorGradient { .. } => "color_gradient",
            Self::Hotkeys { .. } => "hotkeys",
        }
    }

    pub fn sanitize(&mut self) {
        match self {
            Self::Bundle(b) => b.sanitize(),
            Self::HudProfile {
                profile,
                linked_hotkeys,
            } => {
                profile.sanitize();
                if linked_hotkeys.len() > MAX_HOTKEY_BINDINGS {
                    linked_hotkeys.truncate(MAX_HOTKEY_BINDINGS);
                }
                for b in linked_hotkeys.iter_mut() {
                    b.clamp();
                }
            }
            Self::HudNodes {
                nodes,
                source_profile_name,
            } => {
                *source_profile_name = sanitize_single_line(source_profile_name, 96);
                if nodes.len() > MAX_PROFILE_NODES {
                    nodes.truncate(MAX_PROFILE_NODES);
                }
                let mut tmp_prof = HudProfile {
                    nodes: std::mem::take(nodes),
                    ..HudProfile::default()
                };
                tmp_prof.sanitize();
                *nodes = tmp_prof.nodes;
            }
            Self::HudTemplates { templates } => {
                if templates.len() > MAX_USER_TEMPLATES {
                    templates.truncate(MAX_USER_TEMPLATES);
                }
                for t in templates.iter_mut() {
                    t.sanitize();
                }
            }
            Self::HudStyle { name, style } => {
                *name = sanitize_single_line(name, 96);
                style.clamp();
            }
            Self::ColorGradient { name, gradient } => {
                *name = sanitize_single_line(name, 96);
                gradient.normalize();
            }
            Self::Hotkeys { bindings } => {
                if bindings.len() > MAX_HOTKEY_BINDINGS {
                    bindings.truncate(MAX_HOTKEY_BINDINGS);
                }
                for b in bindings.iter_mut() {
                    b.clamp();
                }
            }
        }
    }
}

fn default_pkg_format() -> String {
    STORAGE_FORMAT_ID.to_owned()
}

const fn default_pkg_schema_version() -> u32 {
    STORAGE_SCHEMA_VERSION
}

/// Self-describing export/import envelope shared by `.wtov.json` files, `settings.json`,
/// and compressed `wtov1:...` clipboard strings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverlayPackage {
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema_url: Option<String>,
    #[serde(default = "default_pkg_format")]
    pub format: String,
    #[serde(default = "default_pkg_schema_version")]
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "PackageMeta::is_empty")]
    pub meta: PackageMeta,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<PackageSignature>,
    #[serde(flatten)]
    pub fragment: OverlayFragment,
}

/// Section selector used by the UI and CLI to build full or partial exports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportSelection {
    pub general: bool,
    pub audio: bool,
    pub capture: bool,
    pub updater_policy: bool,
    pub hotkeys: bool,
    pub hud_profiles: bool,
    /// When non-empty and `hud_profiles == true`, exports only the listed profile IDs.
    pub selected_profile_ids: Vec<String>,
    pub hud_auto_switch: bool,
    pub hud_templates: bool,
    pub hud_saved_styles: bool,
    pub windowed: bool,
    /// Tier-2 opt-in for personal backups (NEVER enabled by default; NEVER includes tokens).
    pub include_personal_server_url: bool,
    /// Tier-2 opt-in for personal backups (`overlay` / `windowed`).
    pub include_personal_display_mode: bool,
}

impl Default for ExportSelection {
    fn default() -> Self {
        Self::all_portable()
    }
}

impl ExportSelection {
    /// Selects 100% of portable user settings (safe to share; zero tokens or host bindings).
    #[must_use]
    pub fn all_portable() -> Self {
        Self {
            general: true,
            audio: true,
            capture: true,
            updater_policy: true,
            hotkeys: true,
            hud_profiles: true,
            selected_profile_ids: Vec::new(),
            hud_auto_switch: true,
            hud_templates: true,
            hud_saved_styles: true,
            windowed: false,
            include_personal_server_url: false,
            include_personal_display_mode: false,
        }
    }

    /// Empty selection (caller enables individual parts).
    #[must_use]
    pub fn none() -> Self {
        Self {
            general: false,
            audio: false,
            capture: false,
            updater_policy: false,
            hotkeys: false,
            hud_profiles: false,
            selected_profile_ids: Vec::new(),
            hud_auto_switch: false,
            hud_templates: false,
            hud_saved_styles: false,
            windowed: false,
            include_personal_server_url: false,
            include_personal_display_mode: false,
        }
    }

    pub fn any_selected(&self) -> bool {
        self.general
            || self.audio
            || self.capture
            || self.updater_policy
            || self.hotkeys
            || self.hud_profiles
            || self.hud_auto_switch
            || self.hud_templates
            || self.hud_saved_styles
            || self.windowed
            || self.include_personal_server_url
            || self.include_personal_display_mode
    }

    /// Parses a comma-separated `--parts` CLI list (`all`, `general`, `audio`, `capture`,
    /// `updater`, `hotkeys`, `hud`, `profiles`, `templates`, `styles`, `windowed`).
    pub fn parse_cli_parts(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") {
            return Ok(Self::all_portable());
        }
        let mut sel = Self::none();
        for token in trimmed.split([',', ';', ' ']) {
            let part = token.trim().to_ascii_lowercase();
            if part.is_empty() {
                continue;
            }
            match part.as_str() {
                "all" => return Ok(Self::all_portable()),
                "general" | "prefs" => sel.general = true,
                "audio" => sel.audio = true,
                "capture" => sel.capture = true,
                "updater" | "updater_policy" => sel.updater_policy = true,
                "hotkeys" => sel.hotkeys = true,
                "hud" => {
                    sel.hud_profiles = true;
                    sel.hud_auto_switch = true;
                    sel.hud_templates = true;
                    sel.hud_saved_styles = true;
                }
                "profiles" | "hud_profiles" => sel.hud_profiles = true,
                "auto_switch" | "bindings" => sel.hud_auto_switch = true,
                "templates" | "hud_templates" => sel.hud_templates = true,
                "styles" | "saved_styles" => sel.hud_saved_styles = true,
                "windowed" => sel.windowed = true,
                other => {
                    return Err(format!(
                        "unknown export part '{other}' (expected: all, general, audio, capture, updater, hotkeys, hud, profiles, templates, styles, windowed)"
                    ));
                }
            }
        }
        if !sel.any_selected() {
            return Err("no export parts selected".to_owned());
        }
        Ok(sel)
    }
}

/// Format auto-detected by [`OverlayPackage::decode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodedSourceFormat {
    ShareCodeV1,
    PackageJson,
    PortableSettingsFile,
    LegacyHudProfileV1,
}

/// Decoded and sanitized import package alongside its detected wire format.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedPackage {
    pub source: DecodedSourceFormat,
    pub package: OverlayPackage,
}

impl OverlayPackage {
    pub fn new(fragment: OverlayFragment) -> Self {
        let mut pkg = Self {
            schema_url: Some(STORAGE_SCHEMA_URL.to_owned()),
            format: STORAGE_FORMAT_ID.to_owned(),
            schema_version: STORAGE_SCHEMA_VERSION,
            meta: PackageMeta {
                app_version: env!("CARGO_PKG_VERSION").to_owned(),
                ..PackageMeta::default()
            },
            signature: None,
            fragment,
        };
        pkg.sanitize();
        pkg
    }

    pub fn sanitize(&mut self) {
        STORAGE_FORMAT_ID.clone_into(&mut self.format);
        self.schema_version = STORAGE_SCHEMA_VERSION;
        self.meta.sanitize();
        if let Some(sig) = &mut self.signature {
            sig.sanitize();
        }
        self.fragment.sanitize();
    }

    /// Builds a full or partial `bundle` package from live runtime state according to `selection`.
    pub fn from_selection(
        cfg: &ClientConfig,
        workspace: &HudWorkspace,
        selection: &ExportSelection,
        meta: PackageMeta,
    ) -> Result<Self, String> {
        if !selection.any_selected() {
            return Err("Select at least one section to export.".to_owned());
        }
        let portable = PortableSettings::from_runtime(cfg, workspace);
        let mut bundle = PartialSettingsBundle::default();

        if selection.general {
            bundle.general = Some(portable.general);
        }
        if selection.audio {
            bundle.audio = Some(portable.audio);
        }
        if selection.capture {
            bundle.capture = Some(portable.capture);
        }
        if selection.updater_policy {
            bundle.updater_policy = Some(portable.updater_policy);
        }
        if selection.hotkeys {
            bundle.hotkeys = Some(portable.hotkeys);
        }
        if selection.windowed && !portable.windowed.is_default() {
            bundle.windowed = Some(portable.windowed);
        }

        let mut hud = PartialHudBundle::default();
        if selection.hud_profiles {
            let selected: Vec<HudProfile> = if selection.selected_profile_ids.is_empty() {
                portable.hud.profiles
            } else {
                let wanted: HashSet<&str> = selection
                    .selected_profile_ids
                    .iter()
                    .map(String::as_str)
                    .collect();
                portable
                    .hud
                    .profiles
                    .into_iter()
                    .filter(|p| wanted.contains(p.id.as_str()))
                    .collect()
            };
            if !selected.is_empty() {
                if selected
                    .iter()
                    .any(|p| p.id == portable.hud.active_profile_id)
                {
                    hud.active_profile_id = Some(portable.hud.active_profile_id);
                }
                hud.profiles = Some(selected);
            }
        }
        if selection.hud_auto_switch {
            hud.bindings = Some(portable.hud.bindings);
            hud.routing = Some(portable.hud.routing);
        }
        if selection.hud_templates {
            hud.user_templates = Some(portable.hud.user_templates);
        }
        if selection.hud_saved_styles && !portable.hud.saved_styles.is_empty() {
            hud.saved_styles = Some(portable.hud.saved_styles);
        }
        if !hud.is_empty() {
            bundle.hud = Some(hud);
        }

        if selection.include_personal_server_url
            && let Some(url) = cfg.server_url()
            && let Ok(norm) = normalize_server_url(url)
        {
            bundle.personal_server_url = Some(norm);
        }
        if selection.include_personal_display_mode {
            bundle.personal_display_mode = Some(cfg.overlay.display_mode);
        }

        let mut pkg = Self::new(OverlayFragment::Bundle(bundle));
        if !meta.name.is_empty() {
            pkg.meta.name = meta.name;
        }
        if !meta.description.is_empty() {
            pkg.meta.description = meta.description;
        }
        pkg.sanitize();
        Ok(pkg)
    }

    /// Exports one HUD profile, optionally bundling hotkeys targeting this profile or its nodes.
    pub fn from_profile(profile: &HudProfile, linked_hotkeys: Vec<HotkeyBinding>) -> Self {
        let mut pkg = Self::new(OverlayFragment::HudProfile {
            profile: profile.clone(),
            linked_hotkeys,
        });
        pkg.meta.name.clone_from(&profile.name);
        pkg.meta.description.clone_from(&profile.description);
        pkg.sanitize();
        pkg
    }

    /// Exports one or more selected HUD widgets/groups along with all recursive descendants.
    pub fn from_selected_nodes(
        profile: &HudProfile,
        selected_ids: &[String],
    ) -> Result<Self, String> {
        let nodes = extract_nodes_subtree(profile, selected_ids);
        if nodes.is_empty() {
            return Err("No widgets selected to export.".to_owned());
        }
        let mut pkg = Self::new(OverlayFragment::HudNodes {
            nodes,
            source_profile_name: profile.name.clone(),
        });
        pkg.sanitize();
        Ok(pkg)
    }

    /// Exports one or more HUD templates.
    pub fn from_templates(templates: Vec<HudProfile>) -> Result<Self, String> {
        if templates.is_empty() {
            return Err("No templates selected to export.".to_owned());
        }
        Ok(Self::new(OverlayFragment::HudTemplates { templates }))
    }

    /// Exports a single reusable style specification.
    pub fn from_style(name: impl Into<String>, style: StyleSpec) -> Self {
        Self::new(OverlayFragment::HudStyle {
            name: name.into(),
            style,
        })
    }

    /// Exports a single formula-driven color gradient ramp.
    pub fn from_gradient(name: impl Into<String>, gradient: ColorGradient) -> Self {
        Self::new(OverlayFragment::ColorGradient {
            name: name.into(),
            gradient,
        })
    }

    /// Exports a standalone hotkey bindings pack.
    pub fn from_hotkeys(bindings: Vec<HotkeyBinding>) -> Self {
        Self::new(OverlayFragment::Hotkeys { bindings })
    }

    /// Serializes this package as readable pretty JSON (`.wtov.json` file format).
    pub fn to_pretty_json(&self) -> Result<String, String> {
        let mut clean = self.clone();
        clean.sanitize();
        serde_json::to_string_pretty(&clean).map_err(|err| format!("JSON export failed: {err}"))
    }

    /// Serializes this package as a compressed, SHA-256-checksummed `wtov1:...` clipboard code.
    pub fn to_share_code(&self) -> Result<String, String> {
        let mut clean = self.clone();
        clean.sanitize();
        // Omit `$schema` URL in compact clipboard share codes to keep Discord strings short.
        clean.schema_url = None;
        let json_bytes =
            serde_json::to_vec(&clean).map_err(|err| format!("JSON encode failed: {err}"))?;
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
        encoder
            .write_all(&json_bytes)
            .map_err(|err| format!("compression failed: {err}"))?;
        let compressed = encoder
            .finish()
            .map_err(|err| format!("compression finish failed: {err}"))?;

        let digest = Sha256::digest(&compressed);
        let mut framed = Vec::with_capacity(SHARE_CHECKSUM_LEN + compressed.len());
        framed.extend_from_slice(&digest[..SHARE_CHECKSUM_LEN]);
        framed.extend_from_slice(&compressed);

        let b64 = URL_SAFE_NO_PAD.encode(framed);
        Ok(format!("{SHARE_CODE_PREFIX}{b64}"))
    }

    /// Auto-detects and safely decodes any supported input:
    /// 1. Compressed `wtov1:...` share code (with SHA-256 checksum & 4 MiB anti-zip-bomb limit)
    /// 2. Typed `OverlayPackage` JSON / JSONC (`.wtov.json`)
    /// 3. Direct `settings.json` (`PortableSettings`)
    /// 4. Legacy v1 `HudProfile` JSON (`to_share_json`)
    pub fn decode(raw: &str) -> Result<DecodedPackage, String> {
        if raw.len() > MAX_IMPORT_ENCODED_BYTES {
            return Err(format!(
                "Import payload exceeds maximum allowed size ({MAX_IMPORT_ENCODED_BYTES} bytes)."
            ));
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("Import input is empty.".to_owned());
        }

        if let Some(rest) = trimmed.strip_prefix(SHARE_CODE_PREFIX) {
            let compact: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
            let framed = URL_SAFE_NO_PAD
                .decode(compact.as_bytes())
                .map_err(|err| format!("Invalid wtov1 share code (base64): {err}"))?;
            if framed.len() <= SHARE_CHECKSUM_LEN {
                return Err("Share code is truncated or corrupted.".to_owned());
            }
            let (tag, compressed) = framed.split_at(SHARE_CHECKSUM_LEN);
            let expected = Sha256::digest(compressed);
            if tag != &expected[..SHARE_CHECKSUM_LEN] {
                return Err(
                    "Share code checksum mismatch (copy/paste was truncated or modified)."
                        .to_owned(),
                );
            }

            let mut decoder = DeflateDecoder::new(compressed)
                .take((MAX_IMPORT_DECOMPRESSED_BYTES as u64).saturating_add(1));
            let mut decompressed = Vec::new();
            decoder
                .read_to_end(&mut decompressed)
                .map_err(|err| format!("Corrupted compressed payload: {err}"))?;
            if decompressed.len() > MAX_IMPORT_DECOMPRESSED_BYTES {
                return Err(format!(
                    "Decompressed payload exceeds safety limit ({MAX_IMPORT_DECOMPRESSED_BYTES} bytes)."
                ));
            }
            let json_str = String::from_utf8(decompressed)
                .map_err(|err| format!("Decompressed payload is not valid UTF-8: {err}"))?;
            let mut pkg = parse_package_json(&json_str)?.0;
            pkg.sanitize();
            return Ok(DecodedPackage {
                source: DecodedSourceFormat::ShareCodeV1,
                package: pkg,
            });
        }

        let clean = strip_jsonc(trimmed)?;
        let (mut pkg, fmt) = parse_package_json(&clean)?;
        pkg.sanitize();
        Ok(DecodedPackage {
            source: fmt,
            package: pkg,
        })
    }
}

fn parse_package_json(clean_json: &str) -> Result<(OverlayPackage, DecodedSourceFormat), String> {
    let value: serde_json::Value =
        serde_json::from_str(clean_json).map_err(|err| format!("Invalid JSON: {err}"))?;
    let Some(obj) = value.as_object() else {
        return Err("Expected a JSON object.".to_owned());
    };

    // 1. Native v2 OverlayPackage (explicit `"kind"` tag, including full `settings.json`).
    if obj.get("kind").and_then(|v| v.as_str()).is_some() {
        if let Some(fmt_id) = obj.get("format").and_then(|v| v.as_str())
            && fmt_id != STORAGE_FORMAT_ID
        {
            return Err(format!("Unsupported package format '{fmt_id}'."));
        }
        let is_settings_file = obj.get("kind").and_then(|v| v.as_str()) == Some("bundle")
            && obj.contains_key("general")
            && obj.contains_key("hud");
        let pkg: OverlayPackage = serde_json::from_value(value)
            .map_err(|err| format!("Invalid wtbot-overlay package: {err}"))?;
        let source = if is_settings_file {
            DecodedSourceFormat::PortableSettingsFile
        } else {
            DecodedSourceFormat::PackageJson
        };
        return Ok((pkg, source));
    }

    // 2. Legacy v1 HudProfile JSON (`HudProfile::to_share_json()` — has `nodes` array).
    if obj.get("nodes").is_some_and(serde_json::Value::is_array) {
        let mut profile: HudProfile = serde_json::from_value(value)
            .map_err(|err| format!("Invalid legacy HUD profile JSON: {err}"))?;
        profile.sanitize();
        let pkg = OverlayPackage::from_profile(&profile, Vec::new());
        return Ok((pkg, DecodedSourceFormat::LegacyHudProfileV1));
    }

    // 3. Raw untagged partial settings object (e.g. hand-crafted NixOS JSON containing `general`/`audio`/`hotkeys`/`hud`).
    let has_any_section = [
        "general",
        "audio",
        "capture",
        "updater_policy",
        "hotkeys",
        "hud",
        "windowed",
    ]
    .iter()
    .any(|k| obj.contains_key(*k));
    if has_any_section {
        let mut bundle: PartialSettingsBundle =
            serde_json::from_value(value).map_err(|err| format!("Invalid settings JSON: {err}"))?;
        bundle.sanitize();
        if bundle.is_empty() {
            return Err("Settings JSON contains no recognized sections.".to_owned());
        }
        let pkg = OverlayPackage::new(OverlayFragment::Bundle(bundle));
        return Ok((pkg, DecodedSourceFormat::PortableSettingsFile));
    }

    Err(
        "Unrecognized JSON payload (expected a wtbot-overlay settings file, .wtov.json fragment, wtov1: share code, or HUD profile)."
            .to_owned(),
    )
}

// ---------------------------------------------------------------------------
// Smart Subtree Extraction, Linked Hotkeys & Formula-Aware Paste
// ---------------------------------------------------------------------------

/// Extracts selected nodes together with all recursive child descendants in topological order.
///
/// If both a Group and one of its descendants are selected, the descendant is included only once
/// under its Group. Top-level selected nodes whose parent is outside the selection are detached
/// (`parent_id = None`) so the fragment pastes cleanly into any profile.
pub fn extract_nodes_subtree(profile: &HudProfile, selected_ids: &[String]) -> Vec<HudNode> {
    if selected_ids.is_empty() {
        return Vec::new();
    }
    let selected_set: HashSet<&str> = selected_ids.iter().map(String::as_str).collect();
    // Keep only top-most selected roots (drop nodes that already have a selected ancestor).
    let mut roots: Vec<&str> = Vec::new();
    for id in selected_ids {
        if profile.node(id).is_none() {
            continue;
        }
        let has_selected_ancestor = selected_set
            .iter()
            .any(|&cand| cand != id.as_str() && profile.is_ancestor(cand, id));
        if !has_selected_ancestor && !roots.contains(&id.as_str()) {
            roots.push(id.as_str());
        }
    }

    let mut out: Vec<HudNode> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut stack: Vec<(String, bool)> = Vec::new();
    for r in roots.into_iter().rev() {
        stack.push((r.to_owned(), true));
    }
    while let Some((nid, is_root)) = stack.pop() {
        if !visited.insert(nid.clone()) {
            continue;
        }
        let Some(orig) = profile.node(&nid) else {
            continue;
        };
        let mut cloned = orig.clone();
        if is_root {
            cloned.parent_id = None;
        }
        out.push(cloned);
        let child_indices = profile.child_indices(&nid);
        for &cidx in child_indices.iter().rev() {
            stack.push((profile.nodes[cidx].id.clone(), false));
        }
    }
    out
}

/// Returns all hotkey bindings referencing `profile.id` (`SwitchHudProfile`) or any node ID
/// inside `profile` (`ToggleAtomicNode`).
pub fn extract_linked_hotkeys(
    bindings: &[HotkeyBinding],
    profile: &HudProfile,
) -> Vec<HotkeyBinding> {
    let node_ids: HashSet<&str> = profile.nodes.iter().map(|n| n.id.as_str()).collect();
    bindings
        .iter()
        .filter(|b| match &b.action {
            HotkeyAction::SwitchHudProfile { profile_id } => profile_id == &profile.id,
            HotkeyAction::ToggleAtomicNode { node_id } => node_ids.contains(node_id.as_str()),
            _ => false,
        })
        .cloned()
        .collect()
}

/// Pastes `nodes` (e.g. from a `HudNodes` fragment) into `profile`, resolving ID collisions,
/// remapping internal `parent_id` links, rewriting internal cross-widget formula references
/// (`@id`, `w("id")`, `val("id")`), and shifting top-level pasted nodes by `offset_shift`.
///
/// Returns the IDs of the newly inserted top-level root nodes.
pub fn paste_nodes_into_profile(
    profile: &mut HudProfile,
    nodes: &[HudNode],
    offset_shift: [f32; 2],
) -> Vec<String> {
    if nodes.is_empty() || profile.nodes.len() >= MAX_PROFILE_NODES {
        return Vec::new();
    }
    let available = MAX_PROFILE_NODES.saturating_sub(profile.nodes.len());
    let slice = &nodes[..nodes.len().min(available)];

    let mut reserved: HashSet<String> = profile.nodes.iter().map(|n| n.id.clone()).collect();
    let mut id_map: HashMap<String, String> = HashMap::with_capacity(slice.len());

    // Pass 1: Assign collision-free IDs while preserving non-colliding IDs where safe.
    for node in slice {
        let base = if node.id.trim().is_empty() {
            "node".to_owned()
        } else {
            node.id.trim().to_owned()
        };
        let new_id = if reserved.contains(&base) {
            let mut suffix = 2_usize;
            loop {
                let cand = format!("{base}_{suffix}");
                if !reserved.contains(&cand) {
                    break cand;
                }
                suffix += 1;
            }
        } else {
            base
        };
        reserved.insert(new_id.clone());
        id_map.insert(node.id.clone(), new_id);
    }

    // Pass 2: Clone, remap `id` + `parent_id` + cross-widget formula refs, shift top-level roots.
    let mut new_roots = Vec::new();
    let max_z = profile.nodes.iter().map(|n| n.z_index).max().unwrap_or(0);
    for (idx, orig) in slice.iter().enumerate() {
        let mut node = orig.clone();
        if let Some(mapped) = id_map.get(&orig.id) {
            node.id.clone_from(mapped);
        }
        let is_top_level = match &orig.parent_id {
            Some(pid) => {
                if let Some(mapped_parent) = id_map.get(pid) {
                    node.parent_id = Some(mapped_parent.clone());
                    false
                } else {
                    node.parent_id = None;
                    true
                }
            }
            None => true,
        };
        if is_top_level {
            node.offset[0] += offset_shift[0];
            node.offset[1] += offset_shift[1];
            #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
            {
                node.z_index = max_z.saturating_add(1).saturating_add(idx as i32);
            }
            new_roots.push(node.id.clone());
        }
        node.rewrite_widget_refs(&id_map);
        node.sanitize();
        profile.nodes.push(node);
    }
    profile.sanitize();
    new_roots
}

// ---------------------------------------------------------------------------
// Security Analyzer & Import Preview
// ---------------------------------------------------------------------------

/// Summary of one quarantined hotkey detected during import inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedHotkeyInfo {
    pub id: String,
    pub label: String,
    pub chord: String,
    pub action_kind: &'static str,
    pub reason: HotkeyRiskReason,
}

/// Complete security & content summary shown in the Import Preview UI before anything is applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPreview {
    pub kind_id: &'static str,
    pub source_format: DecodedSourceFormat,
    pub package_name: String,
    pub has_general: bool,
    pub has_audio: bool,
    pub has_capture: bool,
    pub has_updater_policy: bool,
    pub has_hotkeys: bool,
    pub has_hud_profiles: bool,
    pub has_hud_auto_switch: bool,
    pub has_hud_templates: bool,
    pub has_hud_saved_styles: bool,
    pub has_windowed: bool,
    pub profile_count: usize,
    pub node_count: usize,
    pub template_count: usize,
    pub style_count: usize,
    pub hotkey_count: usize,
    pub quarantined_hotkeys: Vec<QuarantinedHotkeyInfo>,
    pub would_unbind_edit_mode: bool,
    pub dangling_hotkey_refs: Vec<String>,
    pub custom_text_snippets: Vec<String>,
    pub server_gated_widget_count: usize,
    pub personal_server_url: Option<String>,
    pub server_url_changes: bool,
    pub personal_display_mode: Option<DisplayMode>,
    pub has_signature: bool,
}

fn collect_profile_security_signals(
    profile: &HudProfile,
    custom_texts: &mut Vec<String>,
    server_gated_count: &mut usize,
) {
    for node in &profile.nodes {
        if node.is_server_gated_widget() {
            *server_gated_count += 1;
        }
        if let NodeContent::Widget(WidgetKind::CustomText { template }) = &node.content {
            let clean = template.trim();
            if !clean.is_empty() && custom_texts.len() < 16 {
                custom_texts.push(clean.to_owned());
            }
        }
    }
}

fn inspect_hotkeys(
    bindings: &[HotkeyBinding],
    known_profile_ids: &HashSet<String>,
    known_node_ids: &HashSet<String>,
    quarantined: &mut Vec<QuarantinedHotkeyInfo>,
    dangling: &mut Vec<String>,
) -> bool {
    let mut has_edit_mode = false;
    for b in bindings {
        if b.enabled
            && matches!(b.action, HotkeyAction::ToggleEditMode)
            && b.parsed_chord().is_some()
        {
            has_edit_mode = true;
        }
        if let Some(reason) = b.import_risk() {
            quarantined.push(QuarantinedHotkeyInfo {
                id: b.id.clone(),
                label: b.label.clone(),
                chord: b.chord.clone(),
                action_kind: b.action.kind_id(),
                reason,
            });
        }
        match &b.action {
            HotkeyAction::SwitchHudProfile { profile_id }
                if !profile_id.is_empty() && !known_profile_ids.contains(profile_id) =>
            {
                dangling.push(format!("profile:{profile_id}"));
            }
            HotkeyAction::ToggleAtomicNode { node_id }
                if !node_id.is_empty() && !known_node_ids.contains(node_id) =>
            {
                dangling.push(format!("node:{node_id}"));
            }
            _ => {}
        }
    }
    !has_edit_mode
}

/// Inspects a decoded package against the current runtime config/workspace without mutating anything.
pub fn analyze_import(
    decoded: &DecodedPackage,
    current_cfg: &ClientConfig,
    current_ws: &HudWorkspace,
) -> ImportPreview {
    let mut preview = ImportPreview {
        kind_id: decoded.package.fragment.kind_id(),
        source_format: decoded.source,
        package_name: decoded.package.meta.name.clone(),
        has_general: false,
        has_audio: false,
        has_capture: false,
        has_updater_policy: false,
        has_hotkeys: false,
        has_hud_profiles: false,
        has_hud_auto_switch: false,
        has_hud_templates: false,
        has_hud_saved_styles: false,
        has_windowed: false,
        profile_count: 0,
        node_count: 0,
        template_count: 0,
        style_count: 0,
        hotkey_count: 0,
        quarantined_hotkeys: Vec::new(),
        would_unbind_edit_mode: false,
        dangling_hotkey_refs: Vec::new(),
        custom_text_snippets: Vec::new(),
        server_gated_widget_count: 0,
        personal_server_url: None,
        server_url_changes: false,
        personal_display_mode: None,
        has_signature: decoded.package.signature.is_some(),
    };

    let mut known_profiles: HashSet<String> =
        current_ws.profiles.iter().map(|p| p.id.clone()).collect();
    let mut known_nodes: HashSet<String> = current_ws
        .profiles
        .iter()
        .flat_map(|p| p.nodes.iter().map(|n| n.id.clone()))
        .collect();

    match &decoded.package.fragment {
        OverlayFragment::Bundle(b) => {
            preview.has_general = b.general.is_some();
            preview.has_audio = b.audio.is_some();
            preview.has_capture = b.capture.is_some();
            preview.has_updater_policy = b.updater_policy.is_some();
            preview.has_windowed = b.windowed.is_some();
            if let Some(hud) = &b.hud {
                if let Some(profiles) = &hud.profiles {
                    preview.has_hud_profiles = !profiles.is_empty();
                    preview.profile_count = profiles.len();
                    for p in profiles {
                        known_profiles.insert(p.id.clone());
                        preview.node_count += p.nodes.len();
                        for n in &p.nodes {
                            known_nodes.insert(n.id.clone());
                        }
                        collect_profile_security_signals(
                            p,
                            &mut preview.custom_text_snippets,
                            &mut preview.server_gated_widget_count,
                        );
                    }
                }
                preview.has_hud_auto_switch = hud.bindings.is_some() || hud.routing.is_some();
                if let Some(tpls) = &hud.user_templates {
                    preview.has_hud_templates = !tpls.is_empty();
                    preview.template_count = tpls.len();
                }
                if let Some(styles) = &hud.saved_styles {
                    preview.has_hud_saved_styles = !styles.is_empty();
                    preview.style_count = styles.len();
                }
            }
            if let Some(hk) = &b.hotkeys {
                preview.has_hotkeys = true;
                preview.hotkey_count = hk.bindings.len();
                preview.would_unbind_edit_mode = inspect_hotkeys(
                    &hk.bindings,
                    &known_profiles,
                    &known_nodes,
                    &mut preview.quarantined_hotkeys,
                    &mut preview.dangling_hotkey_refs,
                );
            }
            if let Some(url) = &b.personal_server_url {
                let cur = current_cfg.server_url().unwrap_or("");
                preview.server_url_changes = !cur.eq_ignore_ascii_case(url);
                preview.personal_server_url = Some(url.clone());
            }
            preview.personal_display_mode = b.personal_display_mode;
        }
        OverlayFragment::HudProfile {
            profile,
            linked_hotkeys,
        } => {
            preview.has_hud_profiles = true;
            preview.profile_count = 1;
            preview.node_count = profile.nodes.len();
            known_profiles.insert(profile.id.clone());
            for n in &profile.nodes {
                known_nodes.insert(n.id.clone());
            }
            collect_profile_security_signals(
                profile,
                &mut preview.custom_text_snippets,
                &mut preview.server_gated_widget_count,
            );
            if !linked_hotkeys.is_empty() {
                preview.has_hotkeys = true;
                preview.hotkey_count = linked_hotkeys.len();
                let _ = inspect_hotkeys(
                    linked_hotkeys,
                    &known_profiles,
                    &known_nodes,
                    &mut preview.quarantined_hotkeys,
                    &mut preview.dangling_hotkey_refs,
                );
            }
        }
        OverlayFragment::HudNodes { nodes, .. } => {
            preview.node_count = nodes.len();
            let tmp = HudProfile {
                nodes: nodes.clone(),
                ..HudProfile::default()
            };
            collect_profile_security_signals(
                &tmp,
                &mut preview.custom_text_snippets,
                &mut preview.server_gated_widget_count,
            );
        }
        OverlayFragment::HudTemplates { templates } => {
            preview.has_hud_templates = !templates.is_empty();
            preview.template_count = templates.len();
            for t in templates {
                preview.node_count += t.nodes.len();
                collect_profile_security_signals(
                    t,
                    &mut preview.custom_text_snippets,
                    &mut preview.server_gated_widget_count,
                );
            }
        }
        OverlayFragment::HudStyle { .. } => {
            preview.has_hud_saved_styles = true;
            preview.style_count = 1;
        }
        OverlayFragment::ColorGradient { .. } => {
            preview.style_count = 1;
        }
        OverlayFragment::Hotkeys { bindings } => {
            preview.has_hotkeys = true;
            preview.hotkey_count = bindings.len();
            preview.would_unbind_edit_mode = inspect_hotkeys(
                bindings,
                &known_profiles,
                &known_nodes,
                &mut preview.quarantined_hotkeys,
                &mut preview.dangling_hotkey_refs,
            );
        }
    }

    preview
}

// ---------------------------------------------------------------------------
// Safe Import Application
// ---------------------------------------------------------------------------

/// Merge strategy when importing multi-item collections (profiles, templates, hotkeys, styles).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImportMergeMode {
    /// Add/update items non-destructively while keeping existing unrelated items intact.
    #[default]
    Merge,
    /// Replace selected sections completely with the imported contents.
    Replace,
}

/// Target strategy when importing a standalone `HudProfile` fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProfileImportMode {
    /// Instantiate as a brand-new profile and activate it.
    #[default]
    AddAsNew,
    /// Save into the reusable `My Templates` library without changing the active profile.
    SaveAsTemplate,
    /// Overwrite the currently active profile's layout (preserving its ID).
    ReplaceActive,
}

/// User-confirmed import options (safe defaults: Tier-3 checked, Tier-2 & quarantined hotkeys OFF).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportOptions {
    pub merge_mode: ImportMergeMode,
    pub profile_mode: ProfileImportMode,
    pub general: bool,
    pub audio: bool,
    pub capture: bool,
    pub updater_policy: bool,
    pub hotkeys: bool,
    pub hud_profiles: bool,
    pub hud_auto_switch: bool,
    pub hud_templates: bool,
    pub hud_saved_styles: bool,
    pub windowed: bool,
    /// Explicitly allow quarantined hotkeys to stay enabled (default `false` -> imported disabled).
    pub allow_quarantined_hotkeys: bool,
    /// Preserve existing `ToggleEditMode` shortcut when replacing hotkeys without one (default `true`).
    pub preserve_edit_mode_hotkey: bool,
    /// Explicitly opt-in to apply `personal_server_url` (default `false`; clears `session_token`!).
    pub apply_personal_server_url: bool,
    /// Explicitly opt-in to apply `personal_display_mode` (default `false`).
    pub apply_personal_display_mode: bool,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self {
            merge_mode: ImportMergeMode::Merge,
            profile_mode: ProfileImportMode::AddAsNew,
            general: true,
            audio: true,
            capture: true,
            updater_policy: true,
            hotkeys: true,
            hud_profiles: true,
            hud_auto_switch: true,
            hud_templates: true,
            hud_saved_styles: true,
            windowed: false,
            allow_quarantined_hotkeys: false,
            preserve_edit_mode_hotkey: true,
            apply_personal_server_url: false,
            apply_personal_display_mode: false,
        }
    }
}

/// Summary of mutations performed by [`apply_import`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub config_changed: bool,
    pub workspace_changed: bool,
    pub local_changed: bool,
    pub server_url_changed: bool,
    pub quarantined_disabled_count: usize,
    pub pasted_node_ids: Vec<String>,
    pub summary_items: Vec<String>,
}

fn sanitize_imported_hotkeys(
    incoming: &[HotkeyBinding],
    allow_quarantined: bool,
    quarantined_disabled_count: &mut usize,
) -> Vec<HotkeyBinding> {
    let mut out = Vec::with_capacity(incoming.len().min(MAX_HOTKEY_BINDINGS));
    for raw in incoming.iter().take(MAX_HOTKEY_BINDINGS) {
        let mut b = raw.clone();
        b.clamp();
        if !allow_quarantined && b.import_risk().is_some() {
            b.enabled = false;
            *quarantined_disabled_count += 1;
        }
        out.push(b);
    }
    out
}

fn apply_hotkeys_list(
    incoming: &[HotkeyBinding],
    options: &ImportOptions,
    cfg: &mut ClientConfig,
    report: &mut ImportReport,
) {
    let sanitized = sanitize_imported_hotkeys(
        incoming,
        options.allow_quarantined_hotkeys,
        &mut report.quarantined_disabled_count,
    );
    match options.merge_mode {
        ImportMergeMode::Replace => {
            let previous_edit_binding = cfg
                .hotkeys
                .bindings
                .iter()
                .find(|b| {
                    b.enabled
                        && matches!(b.action, HotkeyAction::ToggleEditMode)
                        && b.parsed_chord().is_some()
                })
                .cloned();
            cfg.hotkeys.custom_bindings_configured = true;
            cfg.hotkeys.bindings = sanitized;
            let has_edit = cfg.hotkeys.bindings.iter().any(|b| {
                b.enabled
                    && matches!(b.action, HotkeyAction::ToggleEditMode)
                    && b.parsed_chord().is_some()
            });
            if options.preserve_edit_mode_hotkey
                && !has_edit
                && let Some(prev) = previous_edit_binding
            {
                if let Some(slot) = cfg.hotkeys.bindings.iter_mut().find(|b| b.id == prev.id) {
                    *slot = prev;
                } else if cfg.hotkeys.bindings.len() < MAX_HOTKEY_BINDINGS {
                    cfg.hotkeys.bindings.push(prev);
                }
            }
        }
        ImportMergeMode::Merge => {
            cfg.hotkeys.custom_bindings_configured = true;
            for b in sanitized {
                if let Some(existing) = cfg.hotkeys.bindings.iter_mut().find(|e| e.id == b.id) {
                    *existing = b;
                } else if cfg.hotkeys.bindings.len() < MAX_HOTKEY_BINDINGS {
                    cfg.hotkeys.bindings.push(b);
                }
            }
        }
    }
    cfg.hotkeys.sync_legacy_mirrors();
    cfg.hotkeys.normalize();
    report.config_changed = true;
    report.summary_items.push("hotkeys".to_owned());
}

/// Applies a validated [`DecodedPackage`] to live `ClientConfig` + `HudWorkspace` honoring all
/// security guardrails and user selections in `options`.
pub fn apply_import(
    decoded: &DecodedPackage,
    options: &ImportOptions,
    cfg: &mut ClientConfig,
    workspace: &mut HudWorkspace,
    target_style_node_ids: &[String],
) -> Result<ImportReport, String> {
    let mut report = ImportReport::default();

    match &decoded.package.fragment {
        OverlayFragment::Bundle(b) => {
            if options.general
                && let Some(g) = &b.general
            {
                cfg.overlay.language = g.language;
                cfg.overlay.ui_scale = g.ui_scale;
                cfg.overlay.hide_when_unfocused = g.hide_when_unfocused;
                cfg.war_thunder.locale = g.war_thunder_locale;
                cfg.war_thunder.battle_poll_ms = g.battle_poll_ms;
                cfg.war_thunder.hangar_poll_ms = g.hangar_poll_ms;
                cfg.squadron.share_self_telemetry = g.share_self_telemetry;
                cfg.squadron.share_local_wt_identity = g.share_local_wt_identity;
                report.config_changed = true;
                report.summary_items.push("general".to_owned());
            }
            if options.audio
                && let Some(a) = &b.audio
            {
                cfg.audio = a.clone();
                report.config_changed = true;
                report.summary_items.push("audio".to_owned());
            }
            if options.capture
                && let Some(c) = &b.capture
            {
                cfg.capture.auto_capture_tab = c.auto_capture_tab;
                cfg.capture.tab_hold_ms = c.tab_hold_ms;
                report.config_changed = true;
                report.summary_items.push("capture".to_owned());
            }
            if options.updater_policy
                && let Some(u) = &b.updater_policy
            {
                cfg.updater.check_on_startup = u.check_on_startup;
                cfg.updater.check_interval_minutes = u.check_interval_minutes;
                cfg.updater.auto_apply_in_hangar = u.auto_apply_in_hangar;
                report.config_changed = true;
                report.summary_items.push("updater_policy".to_owned());
            }
            if options.windowed
                && let Some(w) = &b.windowed
            {
                cfg.overlay.opacity = w.opacity;
                cfg.overlay.minimap_size = w.minimap_size;
                cfg.overlay.hud_pos = w.hud_pos;
                cfg.overlay.force_bar_pos = w.force_bar_pos;
                cfg.overlay.scout_pos = w.scout_pos;
                cfg.overlay.squad_pos = w.squad_pos;
                cfg.overlay.toast_pos = w.toast_pos;
                cfg.overlay.minimap_pos = w.minimap_pos;
                cfg.overlay.hangar_pos = w.hangar_pos;
                cfg.overlay.per_vehicle_presets = w.per_vehicle_presets;
                cfg.overlay.air_preset.clone_from(&w.air_preset);
                cfg.overlay.heli_preset.clone_from(&w.heli_preset);
                cfg.overlay.ground_preset.clone_from(&w.ground_preset);
                cfg.hud = w.hud.clone();
                cfg.squadron.show_force_bar = w.show_force_bar;
                cfg.squadron.show_scout_panel = w.show_scout_panel;
                cfg.squadron.show_positions = w.show_positions;
                cfg.squadron.show_ally_bar = w.show_ally_bar;
                cfg.squadron.show_tactical_toasts = w.show_tactical_toasts;
                cfg.squadron.show_hangar_panel = w.show_hangar_panel;
                cfg.squadron.show_minimap = w.show_minimap;
                cfg.squadron.show_ally_trails = w.show_ally_trails;
                cfg.squadron.show_detection_zones = w.show_detection_zones;
                cfg.squadron.show_spaa_rings = w.show_spaa_rings;
                report.config_changed = true;
                report.summary_items.push("windowed".to_owned());
            }
            if let Some(hud) = &b.hud {
                if options.hud_profiles
                    && let Some(profiles) = &hud.profiles
                    && !profiles.is_empty()
                {
                    let factories = crate::hud_presets::builtin_profile_presets();
                    match options.merge_mode {
                        ImportMergeMode::Replace => {
                            // Never drop or overwrite immutable built-in presets on Replace:
                            // retain canonical built-ins and import user profiles (preserving any
                            // legacy customized built-in copy under a new custom ID).
                            let mut next_profiles = factories.clone();
                            for p in profiles {
                                if let Some(factory) = factories.iter().find(|f| f.id == p.id) {
                                    let mut norm = p.clone();
                                    norm.sanitize();
                                    if !p.builtin
                                        && norm.differs_from_factory(factory)
                                        && next_profiles.len() < MAX_PROFILES
                                    {
                                        norm.id = format!("{}_imported", factory.id);
                                        norm.builtin = false;
                                        norm.source_template_id = Some(factory.id.clone());
                                        next_profiles.push(norm);
                                    }
                                } else if next_profiles.len() < MAX_PROFILES {
                                    let mut custom = p.clone();
                                    custom.builtin = false;
                                    next_profiles.push(custom);
                                }
                            }
                            workspace.profiles = next_profiles;
                            if let Some(active_id) = &hud.active_profile_id {
                                workspace.active_profile_id.clone_from(active_id);
                            }
                        }
                        ImportMergeMode::Merge => {
                            for p in profiles {
                                if let Some(factory) = factories.iter().find(|f| f.id == p.id) {
                                    let mut norm = p.clone();
                                    norm.sanitize();
                                    if !p.builtin && norm.differs_from_factory(factory) {
                                        let custom_name = if norm.name == factory.name {
                                            format!("{} (Imported)", factory.name)
                                        } else {
                                            norm.name.clone()
                                        };
                                        workspace.save_as_new_profile(&norm, Some(&custom_name));
                                    }
                                    continue;
                                }
                                let mut custom = p.clone();
                                custom.builtin = false;
                                if let Some(slot) = workspace
                                    .profiles
                                    .iter_mut()
                                    .find(|e| e.id == custom.id && !e.builtin)
                                {
                                    *slot = custom;
                                } else if workspace.profiles.len() < MAX_PROFILES {
                                    workspace.profiles.push(custom);
                                }
                            }
                        }
                    }
                    report.workspace_changed = true;
                    report.summary_items.push("hud_profiles".to_owned());
                }
                if options.hud_auto_switch {
                    let mut changed = false;
                    if let Some(bindings) = &hud.bindings {
                        workspace.bindings = bindings.clone();
                        changed = true;
                    }
                    if let Some(routing) = &hud.routing {
                        workspace.routing = routing.clone();
                        changed = true;
                    }
                    if changed {
                        report.workspace_changed = true;
                        report.summary_items.push("hud_auto_switch".to_owned());
                    }
                }
                if options.hud_templates
                    && let Some(templates) = &hud.user_templates
                {
                    match options.merge_mode {
                        ImportMergeMode::Replace => {
                            workspace.user_templates.clone_from(templates);
                        }
                        ImportMergeMode::Merge => {
                            for t in templates {
                                if let Some(slot) =
                                    workspace.user_templates.iter_mut().find(|e| e.id == t.id)
                                {
                                    *slot = t.clone();
                                } else if workspace.user_templates.len() < MAX_USER_TEMPLATES {
                                    workspace.user_templates.push(t.clone());
                                }
                            }
                        }
                    }
                    report.workspace_changed = true;
                    report.summary_items.push("hud_templates".to_owned());
                }
                if options.hud_saved_styles
                    && let Some(styles) = &hud.saved_styles
                {
                    match options.merge_mode {
                        ImportMergeMode::Replace => {
                            workspace.saved_styles.clone_from(styles);
                        }
                        ImportMergeMode::Merge => {
                            for s in styles {
                                if let Some(slot) =
                                    workspace.saved_styles.iter_mut().find(|e| e.id == s.id)
                                {
                                    *slot = s.clone();
                                } else if workspace.saved_styles.len() < MAX_SAVED_STYLES {
                                    workspace.saved_styles.push(s.clone());
                                }
                            }
                        }
                    }
                    report.workspace_changed = true;
                    report.summary_items.push("hud_saved_styles".to_owned());
                }
            }
            if options.hotkeys
                && let Some(hk) = &b.hotkeys
            {
                apply_hotkeys_list(&hk.bindings, options, cfg, &mut report);
            }
            if options.apply_personal_server_url
                && let Some(url) = &b.personal_server_url
            {
                let norm = normalize_server_url(url)?;
                let cur = cfg.server_url().unwrap_or("");
                if !cur.eq_ignore_ascii_case(&norm) {
                    cfg.server.url = norm;
                    // Security invariant: never send an old server's Bearer token to a new server!
                    cfg.server.session_token.clear();
                    report.server_url_changed = true;
                    report.local_changed = true;
                    report.config_changed = true;
                    report.summary_items.push("server_url".to_owned());
                }
            }
            if options.apply_personal_display_mode
                && let Some(mode) = b.personal_display_mode
            {
                cfg.overlay.display_mode = mode;
                report.local_changed = true;
                report.config_changed = true;
                report.summary_items.push("display_mode".to_owned());
            }
        }
        OverlayFragment::HudProfile {
            profile,
            linked_hotkeys,
        } => {
            if options.hud_profiles {
                match options.profile_mode {
                    ProfileImportMode::AddAsNew => {
                        workspace.apply_template_as_new_profile(profile);
                    }
                    ProfileImportMode::SaveAsTemplate => {
                        workspace.save_profile_as_template(profile, None, None);
                    }
                    ProfileImportMode::ReplaceActive => {
                        workspace.apply_template_replace_active(profile);
                    }
                }
                report.workspace_changed = true;
                report.summary_items.push("hud_profile".to_owned());
            }
            if options.hotkeys && !linked_hotkeys.is_empty() {
                let mut merge_opts = options.clone();
                merge_opts.merge_mode = ImportMergeMode::Merge;
                apply_hotkeys_list(linked_hotkeys, &merge_opts, cfg, &mut report);
            }
        }
        OverlayFragment::HudNodes { nodes, .. } => {
            if workspace.is_active_profile_builtin() {
                workspace.duplicate_active_profile();
            }
            let new_ids =
                paste_nodes_into_profile(workspace.active_profile_mut(), nodes, [16.0, 16.0]);
            report.pasted_node_ids = new_ids;
            report.workspace_changed = !report.pasted_node_ids.is_empty();
            report.summary_items.push("hud_nodes".to_owned());
        }
        OverlayFragment::HudTemplates { templates } => {
            for t in templates {
                let mut custom = t.clone();
                custom.builtin = false;
                if let Some(slot) = workspace
                    .user_templates
                    .iter_mut()
                    .find(|e| e.id == custom.id)
                {
                    *slot = custom;
                } else if workspace.user_templates.len() < MAX_USER_TEMPLATES {
                    workspace.user_templates.push(custom);
                }
            }
            report.workspace_changed = true;
            report.summary_items.push("hud_templates".to_owned());
        }
        OverlayFragment::HudStyle { name, style } => {
            if target_style_node_ids.is_empty() {
                let label = if name.trim().is_empty() {
                    "Imported Style"
                } else {
                    name.as_str()
                };
                if workspace.save_style_preset(label, style.clone()).is_some() {
                    report.workspace_changed = true;
                    report.summary_items.push("hud_style_saved".to_owned());
                }
            } else {
                if workspace.is_active_profile_builtin() {
                    workspace.duplicate_active_profile();
                }
                let active = workspace.active_profile_mut();
                for nid in target_style_node_ids {
                    if let Some(node) = active.node_mut(nid) {
                        node.style = style.clone();
                        node.sanitize();
                    }
                }
                report.workspace_changed = true;
                report.summary_items.push("hud_style_applied".to_owned());
            }
        }
        OverlayFragment::ColorGradient { name, gradient } => {
            let style = StyleSpec {
                text_color: crate::color_engine::ColorSource::Gradient {
                    gradient: gradient.clone(),
                },
                ..StyleSpec::default()
            };
            if target_style_node_ids.is_empty() {
                let label = if name.trim().is_empty() {
                    "Imported Gradient"
                } else {
                    name.as_str()
                };
                if workspace.save_style_preset(label, style).is_some() {
                    report.workspace_changed = true;
                    report.summary_items.push("color_gradient_saved".to_owned());
                }
            } else {
                if workspace.is_active_profile_builtin() {
                    workspace.duplicate_active_profile();
                }
                let active = workspace.active_profile_mut();
                for nid in target_style_node_ids {
                    if let Some(node) = active.node_mut(nid) {
                        node.style.text_color = style.text_color.clone();
                        node.sanitize();
                    }
                }
                report.workspace_changed = true;
                report
                    .summary_items
                    .push("color_gradient_applied".to_owned());
            }
        }
        OverlayFragment::Hotkeys { bindings } => {
            if options.hotkeys {
                apply_hotkeys_list(bindings, options, cfg, &mut report);
            }
        }
    }

    cfg.clamp();
    workspace.sanitize();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color_engine::{ColorGradient, ColorSource, GradientSpace, GradientStop, RgbaColor};
    use crate::hotkeys::{HotkeyAction, HotkeyBinding, HotkeyScope, HotkeyTrigger};
    use crate::hud_schema::{GroupConfig, GroupLayoutMode, HudNode, NodeContent, WidgetKind};

    #[test]
    fn full_export_roundtrips_json_and_wtov1_with_zero_secrets_or_host_fields() {
        let mut cfg = ClientConfig::default();
        cfg.server.url = "https://private.squadron.example".to_owned();
        cfg.server.session_token = "wto_must_never_export".to_owned();
        cfg.capture.wayland_restore_token = "restore_must_never_export".to_owned();
        cfg.overlay.monitor = "DP-2".to_owned();
        cfg.startup.auto_launch_with_game = true;
        cfg.updater.github_repo = "PrivateOrg/custom".to_owned();
        cfg.audio.enabled = true;
        cfg.audio.volume = 0.75;
        cfg.clamp();

        let ws = HudWorkspace::default();
        let pkg = OverlayPackage::from_selection(
            &cfg,
            &ws,
            &ExportSelection::all_portable(),
            PackageMeta::default(),
        )
        .expect("build full export");

        let json = pkg.to_pretty_json().expect("pretty json");
        assert!(!json.contains("wto_must_never_export"));
        assert!(!json.contains("restore_must_never_export"));
        assert!(!json.contains("private.squadron.example"));
        assert!(!json.contains("DP-2"));
        assert!(!json.contains("PrivateOrg/custom"));
        assert!(!json.contains("auto_launch_with_game"));

        let code = pkg.to_share_code().expect("share code");
        assert!(code.starts_with(SHARE_CODE_PREFIX));

        let dec_json = OverlayPackage::decode(&json).expect("decode json");
        let dec_code = OverlayPackage::decode(&code).expect("decode code");
        assert_eq!(dec_code.source, DecodedSourceFormat::ShareCodeV1);
        assert_eq!(dec_json.package.fragment, dec_code.package.fragment);
    }

    #[test]
    fn partial_section_import_touches_only_selected_sections() {
        let mut src_cfg = ClientConfig::default();
        src_cfg.audio.enabled = true;
        src_cfg.audio.volume = 0.9;
        src_cfg.overlay.ui_scale = 1.5;
        let src_ws = HudWorkspace::default();

        let mut sel = ExportSelection::none();
        sel.audio = true;
        let pkg = OverlayPackage::from_selection(&src_cfg, &src_ws, &sel, PackageMeta::default())
            .expect("audio-only export");
        let code = pkg.to_share_code().expect("encode");

        let mut dst_cfg = ClientConfig::default();
        dst_cfg.audio.enabled = false;
        dst_cfg.audio.volume = 0.2;
        dst_cfg.overlay.ui_scale = 1.1;
        let mut dst_ws = HudWorkspace::default();
        dst_ws.create_blank_profile("Keep Me Untouched");

        let decoded = OverlayPackage::decode(&code).expect("decode");
        let report = apply_import(
            &decoded,
            &ImportOptions::default(),
            &mut dst_cfg,
            &mut dst_ws,
            &[],
        )
        .expect("apply partial");
        assert!(report.config_changed);
        assert!(!report.workspace_changed);
        assert!(dst_cfg.audio.enabled);
        assert!((dst_cfg.audio.volume - 0.9).abs() < 1e-6);
        // Untouched sections remain intact!
        assert!((dst_cfg.overlay.ui_scale - 1.1).abs() < 1e-6);
        assert!(
            dst_ws
                .profiles
                .iter()
                .any(|p| p.name == "Keep Me Untouched")
        );
    }

    #[test]
    fn hostile_injected_fields_and_entitlements_are_strictly_ignored() {
        let hostile_json = r#"{
            "format": "wtbot-overlay",
            "schema_version": 2,
            "kind": "bundle",
            "session_token": "wto_hijack",
            "wayland_restore_token": "hijack_restore",
            "updater_github_repo": "Evil/repo",
            "startup": { "auto_launch_with_game": true },
            "local_api_url": "http://evil.example:8111",
            "plan": "pro",
            "entitlements": ["all"],
            "audio": { "enabled": true, "volume": 0.42 }
        }"#;
        let decoded = OverlayPackage::decode(hostile_json).expect("decode ignores unknown");
        let mut cfg = ClientConfig::default();
        cfg.server.session_token = "wto_real_user_token".to_owned();
        let mut ws = HudWorkspace::default();

        apply_import(&decoded, &ImportOptions::default(), &mut cfg, &mut ws, &[]).expect("apply");
        assert!(cfg.audio.enabled);
        assert_eq!(cfg.server.session_token, "wto_real_user_token");
        assert_eq!(
            cfg.updater.github_repo,
            crate::config::DEFAULT_UPDATE_GITHUB_REPO
        );
        assert!(!cfg.startup.auto_launch_with_game);
        assert_eq!(
            cfg.war_thunder.local_api_url,
            crate::config::DEFAULT_LOCAL_API_URL
        );
    }

    #[test]
    fn wtov1_rejects_zip_bomb_and_corrupted_checksum() {
        // Craft a valid-checksum deflate zip-bomb expanding to > 4 MiB of zero bytes.
        let bomb_raw = vec![b' '; MAX_IMPORT_DECOMPRESSED_BYTES + 16_384];
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
        enc.write_all(&bomb_raw).expect("write bomb");
        let compressed = enc.finish().expect("finish bomb");
        assert!(compressed.len() < 32 * 1024, "bomb must be tiny compressed");

        let digest = Sha256::digest(&compressed);
        let mut framed = Vec::with_capacity(SHARE_CHECKSUM_LEN + compressed.len());
        framed.extend_from_slice(&digest[..SHARE_CHECKSUM_LEN]);
        framed.extend_from_slice(&compressed);
        let bomb_code = format!("{SHARE_CODE_PREFIX}{}", URL_SAFE_NO_PAD.encode(&framed));

        let err = OverlayPackage::decode(&bomb_code).expect_err("must reject zip bomb");
        assert!(err.contains("safety limit"));

        // Corrupt 1 byte of a legitimate share code -> checksum mismatch.
        let legit = OverlayPackage::from_hotkeys(Vec::new())
            .to_share_code()
            .expect("encode");
        let mut tampered = legit.into_bytes();
        let last = tampered.len() - 1;
        tampered[last] = if tampered[last] == b'A' { b'B' } else { b'A' };
        let tampered_str = String::from_utf8(tampered).expect("utf8");
        let chk_err = OverlayPackage::decode(&tampered_str).expect_err("must reject tampered");
        assert!(chk_err.contains("checksum") || chk_err.contains("base64"));
    }

    #[test]
    fn smart_subtree_copy_paste_remaps_ids_parents_and_cross_widget_formulas() {
        let mut profile = HudProfile::default();
        let group = HudNode {
            id: "eng_grp".to_owned(),
            name: "Engine Group".to_owned(),
            content: NodeContent::Group(GroupConfig {
                layout: GroupLayoutMode::Vertical {
                    gap: 4.0,
                    align: crate::hud_schema::StackAlign::Start,
                    collapse_hidden: false,
                },
                ..GroupConfig::default()
            }),
            ..HudNode::default()
        };
        let mut water = HudNode {
            id: "water_t".to_owned(),
            name: "Water".to_owned(),
            parent_id: Some("eng_grp".to_owned()),
            content: NodeContent::Widget(WidgetKind::MetricReadout {
                label: "WTR".to_owned(),
                expr: "water_temp".to_owned(),
                unit: "C".to_owned(),
                format: ".0".to_owned(),
                layout: crate::hud_schema::MetricLayout::Inline,
                label_width: 36.0,
            }),
            ..HudNode::default()
        };
        water.style.text_color = ColorSource::Gradient {
            gradient: ColorGradient {
                expr: "max(@water_t, w(\"oil_t\"))".to_owned(),
                space: GradientSpace::Oklab,
                stops: vec![
                    GradientStop {
                        at: 80.0,
                        color: RgbaColor::WHITE,
                    },
                    GradientStop {
                        at: 110.0,
                        color: RgbaColor::DANGER,
                    },
                ],
                fallback: RgbaColor::WHITE,
            },
        };
        let oil = HudNode {
            id: "oil_t".to_owned(),
            name: "Oil".to_owned(),
            parent_id: Some("eng_grp".to_owned()),
            content: NodeContent::Widget(WidgetKind::CustomText {
                template: "H2O {@water_t:.0} / OIL {val(\"oil_t\"):.0}".to_owned(),
            }),
            ..HudNode::default()
        };
        profile.nodes = vec![group, water, oil];
        profile.sanitize();

        // Export ONLY the group -> must pull both child widgets automatically.
        let pkg = OverlayPackage::from_selected_nodes(&profile, &["eng_grp".to_owned()])
            .expect("export group");
        let code = pkg.to_share_code().expect("encode");
        let decoded = OverlayPackage::decode(&code).expect("decode");
        let OverlayFragment::HudNodes { nodes, .. } = decoded.package.fragment else {
            panic!("expected HudNodes");
        };
        assert_eq!(nodes.len(), 3);

        // Paste back into the SAME profile -> all IDs collide and must remap cleanly!
        let new_roots = paste_nodes_into_profile(&mut profile, &nodes, [20.0, 20.0]);
        assert_eq!(new_roots, vec!["eng_grp_2".to_owned()]);

        let water2 = profile.node("water_t_2").expect("water_t_2");
        assert_eq!(water2.parent_id.as_deref(), Some("eng_grp_2"));
        let ColorSource::Gradient { gradient } = &water2.style.text_color else {
            panic!("expected gradient");
        };
        assert_eq!(gradient.expr, "max(@water_t_2, w(\"oil_t_2\"))");

        let oil2 = profile.node("oil_t_2").expect("oil_t_2");
        assert_eq!(oil2.parent_id.as_deref(), Some("eng_grp_2"));
        let NodeContent::Widget(WidgetKind::CustomText { template }) = &oil2.content else {
            panic!("expected CustomText");
        };
        assert_eq!(template, "H2O {@water_t_2:.0} / OIL {val(\"oil_t_2\"):.0}");
    }

    #[test]
    fn hotkey_quarantine_and_anti_lockout_defend_against_hostile_packs() {
        let hostile_bindings = vec![
            HotkeyBinding {
                id: "grief_quit".to_owned(),
                enabled: true,
                chord: "W".to_owned(),
                extra_chords: Vec::new(),
                trigger: HotkeyTrigger::OnPress,
                scope: HotkeyScope::Global,
                action: HotkeyAction::QuitOverlay,
                label: "Quit on W".to_owned(),
            },
            HotkeyBinding {
                id: "grief_reset".to_owned(),
                enabled: true,
                chord: "F8".to_owned(),
                extra_chords: Vec::new(),
                trigger: HotkeyTrigger::OnPress,
                scope: HotkeyScope::InBattle,
                action: HotkeyAction::ResetRoom,
                label: "Nuke Room".to_owned(),
            },
            HotkeyBinding {
                id: "safe_hide".to_owned(),
                enabled: true,
                chord: "Alt+V".to_owned(),
                extra_chords: Vec::new(),
                trigger: HotkeyTrigger::OnPress,
                scope: HotkeyScope::Global,
                action: HotkeyAction::ToggleVisibility,
                label: "Toggle".to_owned(),
            },
        ];

        let pkg = OverlayPackage::from_hotkeys(hostile_bindings);
        let decoded = DecodedPackage {
            source: DecodedSourceFormat::PackageJson,
            package: pkg,
        };
        let mut cfg = ClientConfig::default();
        let mut ws = HudWorkspace::default();

        let preview = analyze_import(&decoded, &cfg, &ws);
        assert_eq!(preview.quarantined_hotkeys.len(), 2);
        assert!(preview.would_unbind_edit_mode);

        // Apply in Replace mode with default safe options:
        // - Both quarantined bindings MUST be disabled
        // - Existing Alt+O ToggleEditMode MUST be preserved!
        let opts = ImportOptions {
            merge_mode: ImportMergeMode::Replace,
            ..ImportOptions::default()
        };
        let report = apply_import(&decoded, &opts, &mut cfg, &mut ws, &[]).expect("apply");
        assert_eq!(report.quarantined_disabled_count, 2);
        assert!(
            !cfg.hotkeys
                .bindings
                .iter()
                .find(|b| b.id == "grief_quit")
                .expect("grief_quit")
                .enabled
        );
        assert!(
            !cfg.hotkeys
                .bindings
                .iter()
                .find(|b| b.id == "grief_reset")
                .expect("grief_reset")
                .enabled
        );
        assert!(
            cfg.hotkeys
                .bindings
                .iter()
                .find(|b| b.id == "safe_hide")
                .expect("safe_hide")
                .enabled
        );
        assert_eq!(cfg.hotkeys.display_edit_mode().as_deref(), Some("Alt+O"));
    }

    #[test]
    fn personal_server_url_is_opt_in_and_clears_session_token_when_accepted() {
        let mut src = ClientConfig::default();
        src.server.url = "https://new-server.example.com".to_owned();
        let ws = HudWorkspace::default();
        let mut sel = ExportSelection::none();
        sel.include_personal_server_url = true;
        let pkg = OverlayPackage::from_selection(&src, &ws, &sel, PackageMeta::default())
            .expect("personal backup");
        let decoded = DecodedPackage {
            source: DecodedSourceFormat::PackageJson,
            package: pkg,
        };

        let mut dst = ClientConfig::default();
        dst.server.url = "https://old-server.example.com".to_owned();
        dst.server.session_token = "wto_old_token".to_owned();
        let mut dst_ws = HudWorkspace::default();

        // Default options: does NOT touch server_url or session_token.
        let r1 = apply_import(
            &decoded,
            &ImportOptions::default(),
            &mut dst,
            &mut dst_ws,
            &[],
        )
        .expect("apply default");
        assert!(!r1.server_url_changed);
        assert_eq!(dst.server.url, "https://old-server.example.com");
        assert_eq!(dst.server.session_token, "wto_old_token");

        // Explicit opt-in: switches server_url AND clears old Bearer token!
        let opts = ImportOptions {
            apply_personal_server_url: true,
            ..ImportOptions::default()
        };
        let r2 = apply_import(&decoded, &opts, &mut dst, &mut dst_ws, &[]).expect("apply opt-in");
        assert!(r2.server_url_changed);
        assert_eq!(dst.server.url, "https://new-server.example.com");
        assert_eq!(dst.server.session_token, "");
    }

    #[test]
    fn legacy_v1_hud_profile_json_and_template_dos_caps_work() {
        let legacy_profile = crate::hud_presets::preset_air_rb_pro();
        let raw_v1 = legacy_profile.to_share_json().expect("v1 json");
        let decoded = OverlayPackage::decode(&raw_v1).expect("auto-decode v1");
        assert_eq!(decoded.source, DecodedSourceFormat::LegacyHudProfileV1);
        assert_eq!(decoded.package.fragment.kind_id(), "hud_profile");

        // Template-bomb: 60 placeholders must cap cleanly at MAX_TEMPLATE_PLACEHOLDERS (16).
        let bomb_tpl = "{1+1}".repeat(60);
        let rendered = crate::formula::format_template_with(
            &bomb_tpl,
            |_| Ok(Some(2.0)),
            |v, _| format!("{v:.0}"),
        );
        assert!(rendered.chars().count() <= crate::formula::MAX_TEMPLATE_OUTPUT_CHARS);
        assert!(rendered.contains('…'));

        // Oversized stops/profiles are deterministically capped during sanitize.
        let mut grad = ColorGradient {
            expr: "ias".to_owned(),
            space: GradientSpace::Oklab,
            stops: (0_u16..200)
                .map(|i| GradientStop {
                    at: f32::from(i),
                    color: RgbaColor::WHITE,
                })
                .collect(),
            fallback: RgbaColor::WHITE,
        };
        grad.normalize();
        assert_eq!(grad.stops.len(), crate::color_engine::MAX_GRADIENT_STOPS);
    }

    #[test]
    fn imports_never_overwrite_or_delete_builtin_presets() {
        let mut cfg = ClientConfig::default();
        let mut ws = HudWorkspace::default();
        ws.sanitize();
        let orig_default_nodes = ws.active_profile().nodes.len();
        assert!(ws.is_active_profile_builtin());

        // 1. ReplaceActive on a built-in profile must fork into a new editable profile instead.
        let mut incoming = crate::hud_presets::preset_blank_canvas();
        incoming.name = "Imported Blank".to_owned();
        let pkg_prof = OverlayPackage::from_profile(&incoming, Vec::new());
        let dec_prof = DecodedPackage {
            source: DecodedSourceFormat::PackageJson,
            package: pkg_prof,
        };
        let opts_replace = ImportOptions {
            hud_profiles: true,
            profile_mode: ProfileImportMode::ReplaceActive,
            ..ImportOptions::default()
        };
        apply_import(&dec_prof, &opts_replace, &mut cfg, &mut ws, &[]).expect("import profile");
        assert!(!ws.is_active_profile_builtin());
        assert_eq!(ws.active_profile().nodes.len(), 0);
        let builtin_default = ws
            .profiles
            .iter()
            .find(|p| p.id == "default_tactical")
            .expect("built-in still present");
        assert!(builtin_default.builtin);
        assert_eq!(builtin_default.nodes.len(), orig_default_nodes);

        // 2. Pasting HudNodes while a built-in preset is active forks an editable copy first.
        ws.active_profile_id = "default_tactical".to_owned();
        let node_pkg = OverlayPackage::from_selected_nodes(
            ws.active_profile(),
            &[ws.active_profile().nodes[0].id.clone()],
        )
        .expect("extract node");
        let dec_nodes = DecodedPackage {
            source: DecodedSourceFormat::PackageJson,
            package: node_pkg,
        };
        apply_import(
            &dec_nodes,
            &ImportOptions::default(),
            &mut cfg,
            &mut ws,
            &[],
        )
        .expect("paste nodes");
        assert!(!ws.is_active_profile_builtin());
        assert!(ws.active_profile().nodes.len() > orig_default_nodes);
        let builtin_default_after = ws
            .profiles
            .iter()
            .find(|p| p.id == "default_tactical")
            .expect("built-in untouched");
        assert_eq!(builtin_default_after.nodes.len(), orig_default_nodes);

        // 3. Full bundle Replace import still retains all canonical built-in presets.
        let mut src_ws = HudWorkspace::default();
        src_ws.create_blank_profile("Custom From Backup");
        let pkg_bundle = OverlayPackage::from_selection(
            &cfg,
            &src_ws,
            &ExportSelection::all_portable(),
            PackageMeta::default(),
        )
        .expect("bundle export");
        let dec_bundle = DecodedPackage {
            source: DecodedSourceFormat::PackageJson,
            package: pkg_bundle,
        };
        let opts_bundle = ImportOptions {
            merge_mode: ImportMergeMode::Replace,
            ..ImportOptions::default()
        };
        apply_import(&dec_bundle, &opts_bundle, &mut cfg, &mut ws, &[]).expect("bundle import");
        for builtin_id in crate::hud_presets::BUILTIN_PRESET_IDS {
            assert!(
                ws.profiles.iter().any(|p| p.id == *builtin_id && p.builtin),
                "built-in preset {builtin_id} must remain intact after Replace import"
            );
        }
        assert!(
            ws.profiles
                .iter()
                .any(|p| !p.builtin && p.name == "Custom From Backup")
        );
    }
}
