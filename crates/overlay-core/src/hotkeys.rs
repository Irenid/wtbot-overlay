//! Cross-platform customizable hotkey model, parser, conflict detector, and stateful engine.
//!
//! Pure domain logic (`#![forbid(unsafe_code)]`) shared by `config.toml`, the Settings UI,
//! and all OS input hosts (Win32, Linux X11, Linux Wayland, Linux `evdev`, and Windowed).

use std::collections::{HashMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::protocol::CommanderActionKind;

/// Stable ID for the built-in "Toggle Settings / Edit Mode" binding.
pub const CORE_ID_EDIT_MODE: &str = "core_edit_mode";
/// Stable ID for the built-in "Toggle Overlay Visibility" binding.
pub const CORE_ID_TOGGLE_VISIBILITY: &str = "core_toggle_visibility";
/// Stable ID for the built-in "Capture Enemy Scoreboard" binding.
pub const CORE_ID_CAPTURE_SCOREBOARD: &str = "core_capture_scoreboard";
/// Stable ID for the built-in "Quit Overlay" binding.
pub const CORE_ID_QUIT_OVERLAY: &str = "core_quit_overlay";

/// Default chord string for toggling Settings / Edit Mode.
pub const DEFAULT_CHORD_EDIT_MODE: &str = "Alt+O";
/// Default chord string for toggling overlay visibility.
pub const DEFAULT_CHORD_TOGGLE_VISIBILITY: &str = "Alt+H";
/// Default chord string for manual Tab scoreboard capture.
pub const DEFAULT_CHORD_CAPTURE_SCOREBOARD: &str = "F9";
/// Default chord string for quitting the overlay cleanly.
pub const DEFAULT_CHORD_QUIT_OVERLAY: &str = "Alt+Shift+Q";

/// Cross-platform layout-independent physical key or extra mouse button identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HotkeyKey {
    /// Physical Latin letter key (`b'A'..=b'Z'`).
    Letter(u8),
    /// Top-row digit key (`b'0'..=b'9'`).
    Digit(u8),
    /// Function key (`1..=24`).
    Fn(u8),
    /// Numpad digit (`0..=9`).
    Numpad(u8),
    NumAdd,
    NumSubtract,
    NumMultiply,
    NumDivide,
    NumDecimal,
    NumEnter,
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    Space,
    Tab,
    Enter,
    Backspace,
    Pause,
    PrintScreen,
    ScrollLock,
    CapsLock,
    Backquote,
    Minus,
    Equal,
    BracketLeft,
    BracketRight,
    Backslash,
    Semicolon,
    Quote,
    Comma,
    Period,
    Slash,
    /// Middle mouse button (`Mouse3`).
    MouseMiddle,
    /// Side mouse button 1 / Back (`Mouse4`).
    MouseBack,
    /// Side mouse button 2 / Forward (`Mouse5`).
    MouseForward,
}

impl HotkeyKey {
    /// Returns `true` for mouse buttons (`Mouse3` / `Mouse4` / `Mouse5`).
    pub const fn is_mouse(self) -> bool {
        matches!(
            self,
            Self::MouseMiddle | Self::MouseBack | Self::MouseForward
        )
    }

    /// Returns `true` when this key is commonly pressed during War Thunder gameplay without
    /// modifiers (used for non-blocking UX hints in the Hotkeys tab).
    pub const fn is_common_gameplay_key(self) -> bool {
        matches!(
            self,
            Self::Letter(_)
                | Self::Digit(_)
                | Self::Space
                | Self::Tab
                | Self::Enter
                | Self::Backspace
        )
    }

    /// Canonical display & config token for this key.
    pub fn canonical_name(self) -> String {
        match self {
            Self::Letter(b) => (b as char).to_string(),
            Self::Digit(d) => (d as char).to_string(),
            Self::Fn(n) => format!("F{n}"),
            Self::Numpad(n) => format!("Num{n}"),
            Self::NumAdd => "Num+".to_owned(),
            Self::NumSubtract => "Num-".to_owned(),
            Self::NumMultiply => "Num*".to_owned(),
            Self::NumDivide => "Num/".to_owned(),
            Self::NumDecimal => "Num.".to_owned(),
            Self::NumEnter => "NumEnter".to_owned(),
            Self::Insert => "Insert".to_owned(),
            Self::Delete => "Delete".to_owned(),
            Self::Home => "Home".to_owned(),
            Self::End => "End".to_owned(),
            Self::PageUp => "PageUp".to_owned(),
            Self::PageDown => "PageDown".to_owned(),
            Self::Up => "Up".to_owned(),
            Self::Down => "Down".to_owned(),
            Self::Left => "Left".to_owned(),
            Self::Right => "Right".to_owned(),
            Self::Space => "Space".to_owned(),
            Self::Tab => "Tab".to_owned(),
            Self::Enter => "Enter".to_owned(),
            Self::Backspace => "Backspace".to_owned(),
            Self::Pause => "Pause".to_owned(),
            Self::PrintScreen => "PrintScreen".to_owned(),
            Self::ScrollLock => "ScrollLock".to_owned(),
            Self::CapsLock => "CapsLock".to_owned(),
            Self::Backquote => "`".to_owned(),
            Self::Minus => "-".to_owned(),
            Self::Equal => "=".to_owned(),
            Self::BracketLeft => "[".to_owned(),
            Self::BracketRight => "]".to_owned(),
            Self::Backslash => "\\".to_owned(),
            Self::Semicolon => ";".to_owned(),
            Self::Quote => "'".to_owned(),
            Self::Comma => ",".to_owned(),
            Self::Period => ".".to_owned(),
            Self::Slash => "/".to_owned(),
            Self::MouseMiddle => "Mouse3".to_owned(),
            Self::MouseBack => "Mouse4".to_owned(),
            Self::MouseForward => "Mouse5".to_owned(),
        }
    }

    /// Parses a single key token (tolerant of common aliases).
    pub fn parse_token(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        match lower.as_str() {
            "ins" | "insert" => return Some(Self::Insert),
            "del" | "delete" => return Some(Self::Delete),
            "home" => return Some(Self::Home),
            "end" => return Some(Self::End),
            "pgup" | "pageup" | "page_up" => return Some(Self::PageUp),
            "pgdn" | "pagedown" | "page_down" => return Some(Self::PageDown),
            "up" | "arrowup" => return Some(Self::Up),
            "down" | "arrowdown" => return Some(Self::Down),
            "left" | "arrowleft" => return Some(Self::Left),
            "right" | "arrowright" => return Some(Self::Right),
            "space" | "spacebar" => return Some(Self::Space),
            "tab" => return Some(Self::Tab),
            "enter" | "return" => return Some(Self::Enter),
            "backspace" | "bksp" => return Some(Self::Backspace),
            "pause" | "break" => return Some(Self::Pause),
            "printscreen" | "prtsc" | "prtscr" | "print" | "snapshot" => {
                return Some(Self::PrintScreen);
            }
            "scrolllock" | "scrlk" | "scroll_lock" => return Some(Self::ScrollLock),
            "capslock" | "caps" | "caps_lock" => return Some(Self::CapsLock),
            "`" | "~" | "grave" | "backtick" | "backquote" | "tilde" => {
                return Some(Self::Backquote);
            }
            "-" | "minus" | "dash" => return Some(Self::Minus),
            "=" | "equal" | "equals" | "plus" => return Some(Self::Equal),
            "[" | "bracketleft" | "openbracket" | "lbracket" => return Some(Self::BracketLeft),
            "]" | "bracketright" | "closebracket" | "rbracket" => return Some(Self::BracketRight),
            "\\" | "backslash" => return Some(Self::Backslash),
            ";" | "semicolon" => return Some(Self::Semicolon),
            "'" | "quote" | "apostrophe" => return Some(Self::Quote),
            "," | "comma" => return Some(Self::Comma),
            "." | "period" | "dot" => return Some(Self::Period),
            "/" | "slash" => return Some(Self::Slash),
            "num+" | "numadd" | "numpadadd" | "kp_add" | "kp+" => return Some(Self::NumAdd),
            "num-" | "numsub" | "numsubtract" | "numpadsubtract" | "kp_subtract" | "kp-" => {
                return Some(Self::NumSubtract);
            }
            "num*" | "nummul" | "nummultiply" | "numpadmultiply" | "kp_multiply" | "kp*" => {
                return Some(Self::NumMultiply);
            }
            "num/" | "numdiv" | "numdivide" | "numpaddivide" | "kp_divide" | "kp/" => {
                return Some(Self::NumDivide);
            }
            "num." | "numdec" | "numdecimal" | "numpaddecimal" | "kp_decimal" | "kp." => {
                return Some(Self::NumDecimal);
            }
            "numenter" | "numpadenter" | "kp_enter" => return Some(Self::NumEnter),
            "mouse3" | "mb3" | "m3" | "mousemiddle" | "middleclick" | "mmb" => {
                return Some(Self::MouseMiddle);
            }
            "mouse4" | "mb4" | "m4" | "mouseback" | "xbutton1" | "x1" => {
                return Some(Self::MouseBack);
            }
            "mouse5" | "mb5" | "m5" | "mouseforward" | "xbutton2" | "x2" => {
                return Some(Self::MouseForward);
            }
            _ => {}
        }

        if let Some(rest) = lower.strip_prefix('f')
            && let Ok(n) = rest.parse::<u8>()
            && (1..=24).contains(&n)
        {
            return Some(Self::Fn(n));
        }

        for prefix in ["numpad", "num", "kp_", "kp"] {
            if let Some(rest) = lower.strip_prefix(prefix)
                && rest.len() == 1
                && let Some(d) = rest.as_bytes().first().copied()
                && d.is_ascii_digit()
            {
                return Some(Self::Numpad(d - b'0'));
            }
        }

        if trimmed.len() == 1 {
            let b = trimmed.as_bytes()[0].to_ascii_uppercase();
            if b.is_ascii_uppercase() {
                return Some(Self::Letter(b));
            }
            if b.is_ascii_digit() {
                return Some(Self::Digit(b));
            }
        }
        None
    }

    /// Converts to XDG `GlobalShortcuts` preferred trigger key token (keyboard keys only).
    pub fn to_xdg_token(self) -> Option<String> {
        Some(match self {
            Self::Letter(b) => (b as char).to_ascii_lowercase().to_string(),
            Self::Digit(d) => (d as char).to_string(),
            Self::Fn(n) => format!("F{n}"),
            Self::Numpad(n) => format!("KP_{n}"),
            Self::NumAdd => "KP_Add".to_owned(),
            Self::NumSubtract => "KP_Subtract".to_owned(),
            Self::NumMultiply => "KP_Multiply".to_owned(),
            Self::NumDivide => "KP_Divide".to_owned(),
            Self::NumDecimal => "KP_Decimal".to_owned(),
            Self::NumEnter => "KP_Enter".to_owned(),
            Self::Insert => "Insert".to_owned(),
            Self::Delete => "Delete".to_owned(),
            Self::Home => "Home".to_owned(),
            Self::End => "End".to_owned(),
            Self::PageUp => "Page_Up".to_owned(),
            Self::PageDown => "Page_Down".to_owned(),
            Self::Up => "Up".to_owned(),
            Self::Down => "Down".to_owned(),
            Self::Left => "Left".to_owned(),
            Self::Right => "Right".to_owned(),
            Self::Space => "space".to_owned(),
            Self::Tab => "Tab".to_owned(),
            Self::Enter => "Return".to_owned(),
            Self::Backspace => "BackSpace".to_owned(),
            Self::Pause => "Pause".to_owned(),
            Self::PrintScreen => "Print".to_owned(),
            Self::ScrollLock => "Scroll_Lock".to_owned(),
            Self::CapsLock => "Caps_Lock".to_owned(),
            Self::Backquote => "grave".to_owned(),
            Self::Minus => "minus".to_owned(),
            Self::Equal => "equal".to_owned(),
            Self::BracketLeft => "bracketleft".to_owned(),
            Self::BracketRight => "bracketright".to_owned(),
            Self::Backslash => "backslash".to_owned(),
            Self::Semicolon => "semicolon".to_owned(),
            Self::Quote => "apostrophe".to_owned(),
            Self::Comma => "comma".to_owned(),
            Self::Period => "period".to_owned(),
            Self::Slash => "slash".to_owned(),
            Self::MouseMiddle | Self::MouseBack | Self::MouseForward => return None,
        })
    }
}

/// Active keyboard modifier state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct HotkeyModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
}

impl HotkeyModifiers {
    pub const NONE: Self = Self {
        ctrl: false,
        alt: false,
        shift: false,
        super_key: false,
    };

    pub const fn any(self) -> bool {
        self.ctrl || self.alt || self.shift || self.super_key
    }
}

/// Parsed layout-independent shortcut chord (modifier flags + physical key or mouse button).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HotkeyChord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
    pub key: HotkeyKey,
}

impl HotkeyChord {
    #[allow(clippy::fn_params_excessive_bools)]
    pub const fn new(ctrl: bool, alt: bool, shift: bool, super_key: bool, key: HotkeyKey) -> Self {
        Self {
            ctrl,
            alt,
            shift,
            super_key,
            key,
        }
    }

    pub const fn modifiers(self) -> HotkeyModifiers {
        HotkeyModifiers {
            ctrl: self.ctrl,
            alt: self.alt,
            shift: self.shift,
            super_key: self.super_key,
        }
    }

    pub const fn modifiers_match(self, mods: HotkeyModifiers) -> bool {
        self.ctrl == mods.ctrl
            && self.alt == mods.alt
            && self.shift == mods.shift
            && self.super_key == mods.super_key
    }

    /// Parses a human-readable hotkey string such as `"Alt+O"`, `"Ctrl+Shift+Num+"`, `"Super+F13"`,
    /// or `"Mouse4"`. Returns `None` when empty or unrecognized.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }

        // Preserve trailing `Num+` token before splitting on `+`.
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut super_key = false;
        let mut key: Option<HotkeyKey> = None;

        // Handle literal `Num+` at the end (e.g. `Ctrl+Num+` or `Num+`).
        let (head, num_plus_suffix) = if let Some(prefix) = trimmed
            .strip_suffix("Num+")
            .or_else(|| trimmed.strip_suffix("num+"))
            .or_else(|| trimmed.strip_suffix("NUM+"))
            .or_else(|| trimmed.strip_suffix("kp+"))
            .or_else(|| trimmed.strip_suffix("KP+"))
        {
            (prefix.trim_end_matches('+'), true)
        } else {
            (trimmed, false)
        };

        if num_plus_suffix {
            key = Some(HotkeyKey::NumAdd);
        }

        for token in head.split('+').map(str::trim).filter(|s| !s.is_empty()) {
            let lower = token.to_ascii_lowercase();
            match lower.as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" | "option" => alt = true,
                "shift" => shift = true,
                "super" | "win" | "meta" | "cmd" | "logo" => super_key = true,
                _ => {
                    let parsed = HotkeyKey::parse_token(token)?;
                    key = Some(parsed);
                }
            }
        }

        key.map(|k| Self {
            ctrl,
            alt,
            shift,
            super_key,
            key: k,
        })
    }

    /// Parses `raw`, falling back to `default` only if `raw` is unrecognized or empty.
    pub fn parse_or_default(raw: &str, default: Self) -> Self {
        Self::parse(raw).unwrap_or(default)
    }

    /// Canonical string representation stored in `config.toml` and shown in keycap badges.
    pub fn format_canonical(self) -> String {
        let mut parts: Vec<String> = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("Ctrl".to_owned());
        }
        if self.alt {
            parts.push("Alt".to_owned());
        }
        if self.shift {
            parts.push("Shift".to_owned());
        }
        if self.super_key {
            parts.push("Super".to_owned());
        }
        parts.push(self.key.canonical_name());
        parts.join("+")
    }

    /// Converts to XDG Desktop Portal `GlobalShortcuts` preferred trigger format (`None` for mouse).
    pub fn to_xdg_trigger(self) -> Option<String> {
        let key_tok = self.key.to_xdg_token()?;
        let mut parts: Vec<String> = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("CTRL".to_owned());
        }
        if self.alt {
            parts.push("ALT".to_owned());
        }
        if self.shift {
            parts.push("SHIFT".to_owned());
        }
        if self.super_key {
            parts.push("LOGO".to_owned());
        }
        parts.push(key_tok);
        Some(parts.join("+"))
    }
}

impl fmt::Display for HotkeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_canonical())
    }
}

/// How a hotkey activates when pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum HotkeyTrigger {
    /// Fires once immediately on key press.
    #[default]
    OnPress,
    /// Fires once when the key is released.
    OnRelease,
    /// Fires once after holding the chord continuously for `hold_ms` milliseconds.
    Hold {
        #[serde(default = "default_hold_ms")]
        hold_ms: u32,
    },
    /// Fires when pressed twice within `window_ms` milliseconds.
    DoubleTap {
        #[serde(default = "default_double_tap_ms")]
        window_ms: u32,
    },
    /// Activates while held and automatically reverts on release (Push-to-Show / Push-to-Mute / Push-to-Profile).
    WhileHeld,
}

const fn default_hold_ms() -> u32 {
    350
}

const fn default_double_tap_ms() -> u32 {
    300
}

impl HotkeyTrigger {
    #[must_use]
    pub fn clamp(self) -> Self {
        match self {
            Self::Hold { hold_ms } => Self::Hold {
                hold_ms: hold_ms.clamp(100, 3_000),
            },
            Self::DoubleTap { window_ms } => Self::DoubleTap {
                window_ms: window_ms.clamp(150, 800),
            },
            other => other,
        }
    }

    pub const fn discriminant_index(self) -> u8 {
        match self {
            Self::OnPress => 0,
            Self::OnRelease => 1,
            Self::Hold { .. } => 2,
            Self::DoubleTap { .. } => 3,
            Self::WhileHeld => 4,
        }
    }
}

/// Execution context filter controlling when a hotkey is allowed to fire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyScope {
    /// Active everywhere globally.
    #[default]
    Global,
    /// Active only when War Thunder (or the overlay itself) is focused.
    WarThunderFocused,
    /// Active only during an active War Thunder battle while focused.
    InBattle,
    /// Active only in Hangar (not in battle) while focused.
    InHangar,
}

impl HotkeyScope {
    pub const fn matches(self, ctx: HotkeyContext) -> bool {
        match self {
            Self::Global => true,
            Self::WarThunderFocused => ctx.wt_focused || ctx.edit_mode,
            Self::InBattle => (ctx.wt_focused || ctx.edit_mode) && ctx.in_battle,
            Self::InHangar => (ctx.wt_focused || ctx.edit_mode) && !ctx.in_battle,
        }
    }

    /// Returns `true` when two scopes can be active at the same time (used for conflict detection).
    pub const fn overlaps(self, other: Self) -> bool {
        !matches!(
            (self, other),
            (Self::InBattle, Self::InHangar) | (Self::InHangar, Self::InBattle)
        )
    }
}

/// Grouping category for filtering and organizing actions in the Hotkeys UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyCategory {
    Core,
    Hud,
    Widgets,
    AudioSession,
    Commander,
}

/// Any overlay operation that can be bound to a hotkey.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HotkeyAction {
    // ── Core ──
    ToggleEditMode,
    OpenHudStudio,
    ToggleVisibility,
    ShowOverlay,
    HideOverlay,
    CaptureScoreboard {
        #[serde(default)]
        force_refresh: bool,
    },
    QuitOverlay,
    QuitOverlayAndWatcher,

    // ── HUD Profiles & Appearance ──
    SwitchHudProfile {
        #[serde(default)]
        profile_id: String,
    },
    CycleHudProfileNext,
    CycleHudProfilePrev,
    ToggleAutoSwitchProfiles,
    AdjustHudOpacity {
        #[serde(default = "default_opacity_delta_pct")]
        delta_pct: i8,
    },
    ToggleHideWhenUnfocused,

    // ── Individual Atomic Nodes & Legacy Modules ──
    ToggleAtomicNode {
        #[serde(default)]
        node_id: String,
    },
    ToggleLocalTelemetryHud,
    ToggleMinimap,
    ToggleScoutPanel,
    ToggleForceBar,
    ToggleAllyBar,
    ToggleTacticalToasts,
    ToggleHangarPanel,

    // ── Audio & Session ──
    ToggleAudioMute,
    ToggleAudioEnabled,
    ReconnectServer,
    ResetRoom,

    // ── Commander Tactical Actions ──
    CommanderPing {
        #[serde(default = "default_commander_action")]
        action: CommanderActionKind,
        #[serde(default)]
        sector: String,
        #[serde(default)]
        note: String,
    },
}

const fn default_opacity_delta_pct() -> i8 {
    10
}

const fn default_commander_action() -> CommanderActionKind {
    CommanderActionKind::Ping
}

impl HotkeyAction {
    pub const fn category(&self) -> HotkeyCategory {
        match self {
            Self::ToggleEditMode
            | Self::OpenHudStudio
            | Self::ToggleVisibility
            | Self::ShowOverlay
            | Self::HideOverlay
            | Self::CaptureScoreboard { .. }
            | Self::QuitOverlay
            | Self::QuitOverlayAndWatcher => HotkeyCategory::Core,
            Self::SwitchHudProfile { .. }
            | Self::CycleHudProfileNext
            | Self::CycleHudProfilePrev
            | Self::ToggleAutoSwitchProfiles
            | Self::AdjustHudOpacity { .. }
            | Self::ToggleHideWhenUnfocused => HotkeyCategory::Hud,
            Self::ToggleAtomicNode { .. }
            | Self::ToggleLocalTelemetryHud
            | Self::ToggleMinimap
            | Self::ToggleScoutPanel
            | Self::ToggleForceBar
            | Self::ToggleAllyBar
            | Self::ToggleTacticalToasts
            | Self::ToggleHangarPanel => HotkeyCategory::Widgets,
            Self::ToggleAudioMute
            | Self::ToggleAudioEnabled
            | Self::ReconnectServer
            | Self::ResetRoom => HotkeyCategory::AudioSession,
            Self::CommanderPing { .. } => HotkeyCategory::Commander,
        }
    }

    /// Stable identifier for dropdown selection of action variants.
    pub const fn kind_id(&self) -> &'static str {
        match self {
            Self::ToggleEditMode => "toggle_edit_mode",
            Self::OpenHudStudio => "open_hud_studio",
            Self::ToggleVisibility => "toggle_visibility",
            Self::ShowOverlay => "show_overlay",
            Self::HideOverlay => "hide_overlay",
            Self::CaptureScoreboard { .. } => "capture_scoreboard",
            Self::QuitOverlay => "quit_overlay",
            Self::QuitOverlayAndWatcher => "quit_overlay_and_watcher",
            Self::SwitchHudProfile { .. } => "switch_hud_profile",
            Self::CycleHudProfileNext => "cycle_hud_profile_next",
            Self::CycleHudProfilePrev => "cycle_hud_profile_prev",
            Self::ToggleAutoSwitchProfiles => "toggle_auto_switch_profiles",
            Self::AdjustHudOpacity { .. } => "adjust_hud_opacity",
            Self::ToggleHideWhenUnfocused => "toggle_hide_when_unfocused",
            Self::ToggleAtomicNode { .. } => "toggle_atomic_node",
            Self::ToggleLocalTelemetryHud => "toggle_local_telemetry_hud",
            Self::ToggleMinimap => "toggle_minimap",
            Self::ToggleScoutPanel => "toggle_scout_panel",
            Self::ToggleForceBar => "toggle_force_bar",
            Self::ToggleAllyBar => "toggle_ally_bar",
            Self::ToggleTacticalToasts => "toggle_tactical_toasts",
            Self::ToggleHangarPanel => "toggle_hangar_panel",
            Self::ToggleAudioMute => "toggle_audio_mute",
            Self::ToggleAudioEnabled => "toggle_audio_enabled",
            Self::ReconnectServer => "reconnect_server",
            Self::ResetRoom => "reset_room",
            Self::CommanderPing { .. } => "commander_ping",
        }
    }

    /// Constructs a default instance of an action from its `kind_id`.
    pub fn default_for_kind(kind_id: &str) -> Self {
        match kind_id {
            "toggle_edit_mode" => Self::ToggleEditMode,
            "open_hud_studio" => Self::OpenHudStudio,
            "show_overlay" => Self::ShowOverlay,
            "hide_overlay" => Self::HideOverlay,
            "capture_scoreboard" => Self::CaptureScoreboard {
                force_refresh: false,
            },
            "quit_overlay" => Self::QuitOverlay,
            "quit_overlay_and_watcher" => Self::QuitOverlayAndWatcher,
            "switch_hud_profile" => Self::SwitchHudProfile {
                profile_id: String::new(),
            },
            "cycle_hud_profile_next" => Self::CycleHudProfileNext,
            "cycle_hud_profile_prev" => Self::CycleHudProfilePrev,
            "toggle_auto_switch_profiles" => Self::ToggleAutoSwitchProfiles,
            "adjust_hud_opacity" => Self::AdjustHudOpacity { delta_pct: 10 },
            "toggle_hide_when_unfocused" => Self::ToggleHideWhenUnfocused,
            "toggle_atomic_node" => Self::ToggleAtomicNode {
                node_id: String::new(),
            },
            "toggle_local_telemetry_hud" => Self::ToggleLocalTelemetryHud,
            "toggle_minimap" => Self::ToggleMinimap,
            "toggle_scout_panel" => Self::ToggleScoutPanel,
            "toggle_force_bar" => Self::ToggleForceBar,
            "toggle_ally_bar" => Self::ToggleAllyBar,
            "toggle_tactical_toasts" => Self::ToggleTacticalToasts,
            "toggle_hangar_panel" => Self::ToggleHangarPanel,
            "toggle_audio_mute" => Self::ToggleAudioMute,
            "toggle_audio_enabled" => Self::ToggleAudioEnabled,
            "reconnect_server" => Self::ReconnectServer,
            "reset_room" => Self::ResetRoom,
            "commander_ping" => Self::CommanderPing {
                action: CommanderActionKind::Ping,
                sector: String::new(),
                note: String::new(),
            },
            _ => Self::ToggleVisibility,
        }
    }

    /// Ordered list of all selectable action kind IDs for UI dropdowns.
    pub const ALL_KIND_IDS: &'static [&'static str] = &[
        "toggle_edit_mode",
        "open_hud_studio",
        "toggle_visibility",
        "show_overlay",
        "hide_overlay",
        "capture_scoreboard",
        "quit_overlay",
        "quit_overlay_and_watcher",
        "switch_hud_profile",
        "cycle_hud_profile_next",
        "cycle_hud_profile_prev",
        "toggle_auto_switch_profiles",
        "adjust_hud_opacity",
        "toggle_hide_when_unfocused",
        "toggle_atomic_node",
        "toggle_local_telemetry_hud",
        "toggle_minimap",
        "toggle_scout_panel",
        "toggle_force_bar",
        "toggle_ally_bar",
        "toggle_tactical_toasts",
        "toggle_hangar_panel",
        "toggle_audio_mute",
        "toggle_audio_enabled",
        "reconnect_server",
        "reset_room",
        "commander_ping",
    ];

    /// Whether `HotkeyTrigger::WhileHeld` cleanly reverses this action on release.
    pub const fn supports_while_held(&self) -> bool {
        matches!(
            self,
            Self::ToggleEditMode
                | Self::ToggleVisibility
                | Self::ShowOverlay
                | Self::HideOverlay
                | Self::SwitchHudProfile { .. }
                | Self::ToggleAutoSwitchProfiles
                | Self::ToggleHideWhenUnfocused
                | Self::ToggleAtomicNode { .. }
                | Self::ToggleLocalTelemetryHud
                | Self::ToggleMinimap
                | Self::ToggleScoutPanel
                | Self::ToggleForceBar
                | Self::ToggleAllyBar
                | Self::ToggleTacticalToasts
                | Self::ToggleHangarPanel
                | Self::ToggleAudioMute
                | Self::ToggleAudioEnabled
        )
    }

    pub fn clamp(&mut self) {
        if let Self::AdjustHudOpacity { delta_pct } = self {
            *delta_pct = (*delta_pct).clamp(-50, 50);
            if *delta_pct == 0 {
                *delta_pct = 10;
            }
        }
    }
}

/// One user-configurable keybinding entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyBinding {
    pub id: String,
    pub enabled: bool,
    /// Canonical chord string (e.g. `"Alt+O"`, `"Ctrl+Shift+F9"`, `"Mouse4"`). Empty = unbound.
    pub chord: String,
    pub trigger: HotkeyTrigger,
    pub scope: HotkeyScope,
    pub action: HotkeyAction,
    /// Optional user-defined name displayed in the Hotkeys UI.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

impl Default for HotkeyBinding {
    fn default() -> Self {
        Self {
            id: "custom_1".to_owned(),
            enabled: true,
            chord: String::new(),
            trigger: HotkeyTrigger::OnPress,
            scope: HotkeyScope::Global,
            action: HotkeyAction::ToggleVisibility,
            label: String::new(),
        }
    }
}

impl HotkeyBinding {
    pub fn parsed_chord(&self) -> Option<HotkeyChord> {
        HotkeyChord::parse(&self.chord)
    }

    pub fn is_builtin_core(&self) -> bool {
        matches!(
            self.id.as_str(),
            CORE_ID_EDIT_MODE
                | CORE_ID_TOGGLE_VISIBILITY
                | CORE_ID_CAPTURE_SCOREBOARD
                | CORE_ID_QUIT_OVERLAY
        )
    }

    pub fn default_chord_for_core(&self) -> Option<&'static str> {
        match self.id.as_str() {
            CORE_ID_EDIT_MODE => Some(DEFAULT_CHORD_EDIT_MODE),
            CORE_ID_TOGGLE_VISIBILITY => Some(DEFAULT_CHORD_TOGGLE_VISIBILITY),
            CORE_ID_CAPTURE_SCOREBOARD => Some(DEFAULT_CHORD_CAPTURE_SCOREBOARD),
            CORE_ID_QUIT_OVERLAY => Some(DEFAULT_CHORD_QUIT_OVERLAY),
            _ => None,
        }
    }

    pub fn clamp(&mut self) {
        self.trigger = self.trigger.clamp();
        self.action.clamp();
        if let Some(parsed) = HotkeyChord::parse(&self.chord) {
            self.chord = parsed.format_canonical();
        } else {
            self.chord = self.chord.trim().to_owned();
        }
    }
}

/// Builds the 4 default built-in core bindings from the legacy string fields.
pub fn default_core_bindings(
    edit_mode: &str,
    toggle_visibility: &str,
    manual_scout_capture: &str,
    quit_overlay: &str,
) -> Vec<HotkeyBinding> {
    let normalize = |raw: &str, fallback: &str| -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            fallback.to_owned()
        } else {
            HotkeyChord::parse(trimmed)
                .map_or_else(|| fallback.to_owned(), HotkeyChord::format_canonical)
        }
    };

    vec![
        HotkeyBinding {
            id: CORE_ID_EDIT_MODE.to_owned(),
            enabled: true,
            chord: normalize(edit_mode, DEFAULT_CHORD_EDIT_MODE),
            trigger: HotkeyTrigger::OnPress,
            scope: HotkeyScope::Global,
            action: HotkeyAction::ToggleEditMode,
            label: String::new(),
        },
        HotkeyBinding {
            id: CORE_ID_TOGGLE_VISIBILITY.to_owned(),
            enabled: true,
            chord: normalize(toggle_visibility, DEFAULT_CHORD_TOGGLE_VISIBILITY),
            trigger: HotkeyTrigger::OnPress,
            scope: HotkeyScope::Global,
            action: HotkeyAction::ToggleVisibility,
            label: String::new(),
        },
        HotkeyBinding {
            id: CORE_ID_CAPTURE_SCOREBOARD.to_owned(),
            enabled: true,
            chord: normalize(manual_scout_capture, DEFAULT_CHORD_CAPTURE_SCOREBOARD),
            trigger: HotkeyTrigger::OnPress,
            scope: HotkeyScope::Global,
            action: HotkeyAction::CaptureScoreboard {
                force_refresh: false,
            },
            label: String::new(),
        },
        HotkeyBinding {
            id: CORE_ID_QUIT_OVERLAY.to_owned(),
            enabled: true,
            chord: normalize(quit_overlay, DEFAULT_CHORD_QUIT_OVERLAY),
            trigger: HotkeyTrigger::OnPress,
            scope: HotkeyScope::Global,
            action: HotkeyAction::QuitOverlay,
            label: String::new(),
        },
    ]
}

/// Generates a unique ID for a newly added custom binding.
pub fn next_custom_binding_id(bindings: &[HotkeyBinding]) -> String {
    let existing: HashSet<&str> = bindings.iter().map(|b| b.id.as_str()).collect();
    for idx in 1..=10_000 {
        let candidate = format!("custom_{idx}");
        if !existing.contains(candidate.as_str()) {
            return candidate;
        }
    }
    "custom_extra".to_owned()
}

/// Finds indices of enabled bindings that share the same chord, overlapping scope, and
/// conflicting trigger mode (non-blocking: used for visual conflict badges in Settings).
pub fn find_conflicts(bindings: &[HotkeyBinding]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for i in 0..bindings.len() {
        let a = &bindings[i];
        if !a.enabled {
            continue;
        }
        let Some(ca) = a.parsed_chord() else {
            continue;
        };
        for (j, b) in bindings.iter().enumerate().skip(i + 1) {
            if !b.enabled {
                continue;
            }
            let Some(cb) = b.parsed_chord() else {
                continue;
            };
            if ca == cb && a.scope.overlaps(b.scope) && triggers_conflict(a.trigger, b.trigger) {
                out.push((i, j));
            }
        }
    }
    out
}

const fn triggers_conflict(a: HotkeyTrigger, b: HotkeyTrigger) -> bool {
    // Hold vs DoubleTap on the same key can coexist cleanly; Press/Release/WhileHeld overlap.
    !matches!(
        (a, b),
        (HotkeyTrigger::Hold { .. }, HotkeyTrigger::DoubleTap { .. })
            | (HotkeyTrigger::DoubleTap { .. }, HotkeyTrigger::Hold { .. })
    )
}

/// Returns `true` if any enabled binding uses a mouse button (`Mouse3`/`Mouse4`/`Mouse5`).
pub fn has_mouse_binding(bindings: &[HotkeyBinding]) -> bool {
    bindings
        .iter()
        .any(|b| b.enabled && b.parsed_chord().is_some_and(|c| c.key.is_mouse()))
}

/// Current runtime context evaluated against each binding's `HotkeyScope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HotkeyContext {
    pub wt_focused: bool,
    pub in_battle: bool,
    pub edit_mode: bool,
    pub recording_hotkey: bool,
}

/// Event emitted by [`HotkeyEngine`] when a binding activates or releases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyDispatch {
    /// One-shot activation (`OnPress`, `OnRelease`, `Hold`, `DoubleTap`).
    Trigger {
        binding_id: String,
        action: HotkeyAction,
    },
    /// Press phase of `HotkeyTrigger::WhileHeld`.
    HoldStart {
        binding_id: String,
        action: HotkeyAction,
    },
    /// Release phase of `HotkeyTrigger::WhileHeld`.
    HoldEnd {
        binding_id: String,
        action: HotkeyAction,
    },
}

#[derive(Debug, Default, Clone)]
struct BindingRuntimeState {
    was_down: bool,
    armed_release: bool,
    pressed_since_ms: Option<u64>,
    hold_fired: bool,
    last_tap_ms: Option<u64>,
    while_held_active: bool,
    while_held_action: Option<HotkeyAction>,
}

/// Stateful, zero-allocation-on-idle hotkey matcher supporting Press, Release, Hold, `DoubleTap`,
/// `WhileHeld`, Scope filtering, and live Recording pause/debounce.
#[derive(Debug, Default)]
pub struct HotkeyEngine {
    states: HashMap<String, BindingRuntimeState>,
    wait_for_release_after_recording: bool,
}

impl HotkeyEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates all `bindings` against the current key/modifier state at `now_ms`.
    pub fn poll(
        &mut self,
        bindings: &[HotkeyBinding],
        ctx: HotkeyContext,
        mods: HotkeyModifiers,
        is_key_down: impl Fn(HotkeyKey) -> bool,
        now_ms: u64,
    ) -> Vec<HotkeyDispatch> {
        let mut events = Vec::new();

        if ctx.recording_hotkey {
            // Release any active WhileHeld bindings cleanly and suspend all dispatching.
            for (id, st) in &mut self.states {
                if st.while_held_active {
                    st.while_held_active = false;
                    if let Some(action) = st.while_held_action.take() {
                        events.push(HotkeyDispatch::HoldEnd {
                            binding_id: id.clone(),
                            action,
                        });
                    }
                }
                st.was_down = false;
                st.armed_release = false;
                st.pressed_since_ms = None;
                st.hold_fired = false;
                st.last_tap_ms = None;
            }
            self.wait_for_release_after_recording = true;
            return events;
        }

        if self.wait_for_release_after_recording {
            let any_bound_down = mods.any()
                || bindings
                    .iter()
                    .filter(|b| b.enabled)
                    .filter_map(HotkeyBinding::parsed_chord)
                    .any(|c| is_key_down(c.key));
            if any_bound_down {
                return events;
            }
            self.wait_for_release_after_recording = false;
        }

        // Release WhileHeld bindings whose config entry was removed or disabled.
        let active_ids: HashSet<&str> = bindings
            .iter()
            .filter(|b| b.enabled)
            .map(|b| b.id.as_str())
            .collect();
        self.states.retain(|id, st| {
            if active_ids.contains(id.as_str()) {
                return true;
            }
            if st.while_held_active
                && let Some(action) = st.while_held_action.take()
            {
                events.push(HotkeyDispatch::HoldEnd {
                    binding_id: id.clone(),
                    action,
                });
            }
            false
        });

        for binding in bindings {
            if !binding.enabled {
                continue;
            }
            let Some(chord) = binding.parsed_chord() else {
                continue;
            };
            let chord_down = chord.modifiers_match(mods) && is_key_down(chord.key);
            let scope_ok = binding.scope.matches(ctx);

            let st = self.states.entry(binding.id.clone()).or_default();
            let rising = chord_down && !st.was_down;
            let falling = !chord_down && st.was_down;

            match binding.trigger.clamp() {
                HotkeyTrigger::OnPress => {
                    if rising && scope_ok {
                        events.push(HotkeyDispatch::Trigger {
                            binding_id: binding.id.clone(),
                            action: binding.action.clone(),
                        });
                    }
                }
                HotkeyTrigger::OnRelease => {
                    if rising && scope_ok {
                        st.armed_release = true;
                    } else if falling && st.armed_release {
                        st.armed_release = false;
                        events.push(HotkeyDispatch::Trigger {
                            binding_id: binding.id.clone(),
                            action: binding.action.clone(),
                        });
                    } else if !chord_down {
                        st.armed_release = false;
                    }
                }
                HotkeyTrigger::Hold { hold_ms } => {
                    if rising && scope_ok {
                        st.pressed_since_ms = Some(now_ms);
                        st.hold_fired = false;
                    } else if chord_down {
                        if !st.hold_fired
                            && let Some(since) = st.pressed_since_ms
                            && now_ms.saturating_sub(since) >= u64::from(hold_ms)
                            && scope_ok
                        {
                            st.hold_fired = true;
                            events.push(HotkeyDispatch::Trigger {
                                binding_id: binding.id.clone(),
                                action: binding.action.clone(),
                            });
                        }
                    } else {
                        st.pressed_since_ms = None;
                        st.hold_fired = false;
                    }
                }
                HotkeyTrigger::DoubleTap { window_ms } => {
                    if rising && scope_ok {
                        if let Some(prev) = st.last_tap_ms
                            && now_ms.saturating_sub(prev) <= u64::from(window_ms)
                        {
                            st.last_tap_ms = None;
                            events.push(HotkeyDispatch::Trigger {
                                binding_id: binding.id.clone(),
                                action: binding.action.clone(),
                            });
                        } else {
                            st.last_tap_ms = Some(now_ms);
                        }
                    }
                }
                HotkeyTrigger::WhileHeld => {
                    if rising && scope_ok && !st.while_held_active {
                        st.while_held_active = true;
                        st.while_held_action = Some(binding.action.clone());
                        events.push(HotkeyDispatch::HoldStart {
                            binding_id: binding.id.clone(),
                            action: binding.action.clone(),
                        });
                    } else if !chord_down && st.while_held_active {
                        st.while_held_active = false;
                        let action = st
                            .while_held_action
                            .take()
                            .unwrap_or_else(|| binding.action.clone());
                        events.push(HotkeyDispatch::HoldEnd {
                            binding_id: binding.id.clone(),
                            action,
                        });
                    }
                }
            }

            st.was_down = chord_down;
        }

        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_all_key_families_and_modifiers() {
        let cases = [
            (
                "Alt+O",
                HotkeyChord::new(false, true, false, false, HotkeyKey::Letter(b'O')),
                "Alt+O",
            ),
            (
                "ctrl+shift+super+f15",
                HotkeyChord::new(true, false, true, true, HotkeyKey::Fn(15)),
                "Ctrl+Shift+Super+F15",
            ),
            (
                "Ctrl+Num+",
                HotkeyChord::new(true, false, false, false, HotkeyKey::NumAdd),
                "Ctrl+Num+",
            ),
            (
                "Num5",
                HotkeyChord::new(false, false, false, false, HotkeyKey::Numpad(5)),
                "Num5",
            ),
            (
                "Alt+`",
                HotkeyChord::new(false, true, false, false, HotkeyKey::Backquote),
                "Alt+`",
            ),
            (
                "Shift+Mouse4",
                HotkeyChord::new(false, false, true, false, HotkeyKey::MouseBack),
                "Shift+Mouse4",
            ),
            (
                "Mouse5",
                HotkeyChord::new(false, false, false, false, HotkeyKey::MouseForward),
                "Mouse5",
            ),
            (
                "Win+PageUp",
                HotkeyChord::new(false, false, false, true, HotkeyKey::PageUp),
                "Super+PageUp",
            ),
        ];

        for (raw, expected, canonical) in cases {
            let parsed = HotkeyChord::parse(raw).unwrap_or_else(|| panic!("failed to parse {raw}"));
            assert_eq!(parsed, expected, "raw={raw}");
            assert_eq!(parsed.format_canonical(), canonical);
            assert_eq!(HotkeyChord::parse(canonical), Some(expected));
        }

        assert_eq!(HotkeyChord::parse(""), None);
        assert_eq!(HotkeyChord::parse("   "), None);
        assert_eq!(HotkeyChord::parse("Ctrl+Alt"), None);
        assert_eq!(HotkeyChord::parse("Ctrl+NonExistentKey"), None);
    }

    #[test]
    fn xdg_trigger_converts_keyboard_and_skips_mouse() {
        let kb = HotkeyChord::parse("Ctrl+Super+F12").expect("kb");
        assert_eq!(kb.to_xdg_trigger().as_deref(), Some("CTRL+LOGO+F12"));
        let mouse = HotkeyChord::parse("Mouse4").expect("mouse");
        assert_eq!(mouse.to_xdg_trigger(), None);
    }

    #[test]
    fn engine_handles_press_release_hold_double_tap_and_while_held() {
        let bindings = vec![
            HotkeyBinding {
                id: "b_press".to_owned(),
                enabled: true,
                chord: "F1".to_owned(),
                trigger: HotkeyTrigger::OnPress,
                scope: HotkeyScope::Global,
                action: HotkeyAction::ToggleVisibility,
                label: String::new(),
            },
            HotkeyBinding {
                id: "b_rel".to_owned(),
                enabled: true,
                chord: "F2".to_owned(),
                trigger: HotkeyTrigger::OnRelease,
                scope: HotkeyScope::Global,
                action: HotkeyAction::ToggleAudioMute,
                label: String::new(),
            },
            HotkeyBinding {
                id: "b_hold".to_owned(),
                enabled: true,
                chord: "F3".to_owned(),
                trigger: HotkeyTrigger::Hold { hold_ms: 300 },
                scope: HotkeyScope::Global,
                action: HotkeyAction::QuitOverlay,
                label: String::new(),
            },
            HotkeyBinding {
                id: "b_dt".to_owned(),
                enabled: true,
                chord: "F4".to_owned(),
                trigger: HotkeyTrigger::DoubleTap { window_ms: 300 },
                scope: HotkeyScope::Global,
                action: HotkeyAction::CycleHudProfileNext,
                label: String::new(),
            },
            HotkeyBinding {
                id: "b_wh".to_owned(),
                enabled: true,
                chord: "Mouse4".to_owned(),
                trigger: HotkeyTrigger::WhileHeld,
                scope: HotkeyScope::InBattle,
                action: HotkeyAction::ShowOverlay,
                label: String::new(),
            },
        ];

        let mut engine = HotkeyEngine::new();
        let battle_ctx = HotkeyContext {
            wt_focused: true,
            in_battle: true,
            edit_mode: false,
            recording_hotkey: false,
        };
        let mods = HotkeyModifiers::NONE;

        // OnPress fires once on down, not while held.
        let ev1 = engine.poll(&bindings, battle_ctx, mods, |k| k == HotkeyKey::Fn(1), 100);
        assert_eq!(ev1.len(), 1);
        assert!(matches!(ev1[0], HotkeyDispatch::Trigger { .. }));
        let ev2 = engine.poll(&bindings, battle_ctx, mods, |k| k == HotkeyKey::Fn(1), 125);
        assert_eq!(ev2, []);

        // OnRelease fires on release, not press.
        assert_eq!(
            engine.poll(&bindings, battle_ctx, mods, |k| k == HotkeyKey::Fn(2), 200),
            []
        );
        let ev_rel = engine.poll(&bindings, battle_ctx, mods, |_| false, 250);
        assert_eq!(ev_rel.len(), 1);
        assert!(matches!(
            &ev_rel[0],
            HotkeyDispatch::Trigger { binding_id, .. } if binding_id == "b_rel"
        ));

        // Hold fires once after >= 300ms.
        assert_eq!(
            engine.poll(&bindings, battle_ctx, mods, |k| k == HotkeyKey::Fn(3), 1000),
            []
        );
        assert_eq!(
            engine.poll(&bindings, battle_ctx, mods, |k| k == HotkeyKey::Fn(3), 1250),
            []
        );
        let ev_hold = engine.poll(&bindings, battle_ctx, mods, |k| k == HotkeyKey::Fn(3), 1300);
        assert_eq!(ev_hold.len(), 1);
        assert!(matches!(
            &ev_hold[0],
            HotkeyDispatch::Trigger { binding_id, .. } if binding_id == "b_hold"
        ));
        assert_eq!(
            engine.poll(&bindings, battle_ctx, mods, |k| k == HotkeyKey::Fn(3), 1400),
            []
        );
        let _ = engine.poll(&bindings, battle_ctx, mods, |_| false, 1450);

        // DoubleTap fires on 2nd press within 300ms.
        assert_eq!(
            engine.poll(&bindings, battle_ctx, mods, |k| k == HotkeyKey::Fn(4), 2000),
            []
        );
        assert_eq!(
            engine.poll(&bindings, battle_ctx, mods, |_| false, 2050),
            []
        );
        let ev_dt = engine.poll(&bindings, battle_ctx, mods, |k| k == HotkeyKey::Fn(4), 2200);
        assert_eq!(ev_dt.len(), 1);
        assert!(matches!(
            &ev_dt[0],
            HotkeyDispatch::Trigger { binding_id, .. } if binding_id == "b_dt"
        ));
        let _ = engine.poll(&bindings, battle_ctx, mods, |_| false, 2250);

        // WhileHeld respects scope (ignored in hangar, active in battle, releases on key up).
        let hangar_ctx = HotkeyContext {
            wt_focused: true,
            in_battle: false,
            edit_mode: false,
            recording_hotkey: false,
        };
        assert_eq!(
            engine.poll(
                &bindings,
                hangar_ctx,
                mods,
                |k| k == HotkeyKey::MouseBack,
                3000
            ),
            []
        );
        let _ = engine.poll(&bindings, hangar_ctx, mods, |_| false, 3050);

        let ev_start = engine.poll(
            &bindings,
            battle_ctx,
            mods,
            |k| k == HotkeyKey::MouseBack,
            3100,
        );
        assert_eq!(ev_start.len(), 1);
        assert!(matches!(ev_start[0], HotkeyDispatch::HoldStart { .. }));
        let ev_end = engine.poll(&bindings, battle_ctx, mods, |_| false, 3500);
        assert_eq!(ev_end.len(), 1);
        assert!(matches!(ev_end[0], HotkeyDispatch::HoldEnd { .. }));
    }

    #[test]
    fn engine_suspends_during_recording_and_waits_for_release() {
        let bindings = vec![HotkeyBinding {
            id: "b1".to_owned(),
            enabled: true,
            chord: "Alt+O".to_owned(),
            trigger: HotkeyTrigger::OnPress,
            scope: HotkeyScope::Global,
            action: HotkeyAction::ToggleEditMode,
            label: String::new(),
        }];
        let mut engine = HotkeyEngine::new();
        let rec_ctx = HotkeyContext {
            wt_focused: true,
            in_battle: false,
            edit_mode: true,
            recording_hotkey: true,
        };
        let norm_ctx = HotkeyContext {
            recording_hotkey: false,
            ..rec_ctx
        };
        let alt = HotkeyModifiers {
            alt: true,
            ..HotkeyModifiers::NONE
        };

        // Pressing Alt+O during recording does NOT dispatch.
        assert_eq!(
            engine.poll(
                &bindings,
                rec_ctx,
                alt,
                |k| k == HotkeyKey::Letter(b'O'),
                100
            ),
            []
        );
        // Immediately after recording ends while Alt+O is still held down -> still suppressed.
        assert_eq!(
            engine.poll(
                &bindings,
                norm_ctx,
                alt,
                |k| k == HotkeyKey::Letter(b'O'),
                120
            ),
            []
        );
        // Release all keys -> re-arms engine.
        assert_eq!(
            engine.poll(&bindings, norm_ctx, HotkeyModifiers::NONE, |_| false, 150),
            []
        );
        // Next fresh press fires normally.
        let ev = engine.poll(
            &bindings,
            norm_ctx,
            alt,
            |k| k == HotkeyKey::Letter(b'O'),
            200,
        );
        assert_eq!(ev.len(), 1);
    }

    #[test]
    fn conflict_detector_distinguishes_scopes_and_triggers() {
        let bindings = vec![
            HotkeyBinding {
                id: "a".to_owned(),
                enabled: true,
                chord: "F5".to_owned(),
                trigger: HotkeyTrigger::OnPress,
                scope: HotkeyScope::InBattle,
                action: HotkeyAction::ToggleMinimap,
                label: String::new(),
            },
            HotkeyBinding {
                id: "b".to_owned(),
                enabled: true,
                chord: "F5".to_owned(),
                trigger: HotkeyTrigger::OnPress,
                scope: HotkeyScope::InHangar,
                action: HotkeyAction::ToggleHangarPanel,
                label: String::new(),
            },
            HotkeyBinding {
                id: "c".to_owned(),
                enabled: true,
                chord: "F5".to_owned(),
                trigger: HotkeyTrigger::OnPress,
                scope: HotkeyScope::Global,
                action: HotkeyAction::ToggleAudioMute,
                label: String::new(),
            },
        ];
        // a vs b: InBattle vs InHangar -> NO conflict!
        // a vs c and b vs c: Global overlaps both -> conflicts!
        assert_eq!(find_conflicts(&bindings), vec![(0, 2), (1, 2)]);
    }
}
