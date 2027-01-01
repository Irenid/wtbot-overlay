//! Cross-platform customizable hotkey model, parser, conflict detector, and stateful engine.
//!
//! Pure domain logic (`#![forbid(unsafe_code)]`) shared by `config.toml`, the Settings UI,
//! and all OS input hosts (Win32, Linux X11, Linux Wayland, Linux `evdev`, and Windowed).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::protocol::CommanderActionKind;
use crate::storage::{sanitize_identifier, sanitize_single_line};

/// Maximum alternative chords permitted on a single hotkey binding (anti-DoS bound).
pub const MAX_EXTRA_CHORDS: usize = 8;

/// Security reason why an imported hotkey binding should be quarantined until explicitly approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyRiskReason {
    /// Privileged or disruptive action (`QuitOverlay`, `ResetRoom`, `CommanderPing`, `ReconnectServer`).
    PrivilegedAction,
    /// Bare gameplay key without modifiers (e.g. `W`, `Space`, `Tab`, `Mouse1`) that could hijack play.
    BareGameplayKey,
}

/// Stable ID for the built-in "Toggle Settings / Edit Mode" binding.
pub const CORE_ID_EDIT_MODE: &str = "core_edit_mode";
/// Stable ID for the built-in "Toggle Overlay Visibility" binding.
pub const CORE_ID_TOGGLE_VISIBILITY: &str = "core_toggle_visibility";
/// Stable ID for the built-in "Capture Enemy Scoreboard" binding.
pub const CORE_ID_CAPTURE_SCOREBOARD: &str = "core_capture_scoreboard";
/// Stable ID for the built-in "Quit Overlay" binding.
pub const CORE_ID_QUIT_OVERLAY: &str = "core_quit_overlay";

/// Standard ID for "Open / Toggle HUD Studio" layout editor.
pub const STD_ID_OPEN_HUD_STUDIO: &str = "std_open_hud_studio";
/// Standard ID for "Previous HUD Preset".
pub const STD_ID_CYCLE_PROFILE_PREV: &str = "std_cycle_profile_prev";
/// Standard ID for "Next HUD Preset".
pub const STD_ID_CYCLE_PROFILE_NEXT: &str = "std_cycle_profile_next";
/// Standard ID for direct HUD Preset Slot #1.
pub const STD_ID_PROFILE_SLOT_1: &str = "std_profile_slot_1";
/// Standard ID for direct HUD Preset Slot #2.
pub const STD_ID_PROFILE_SLOT_2: &str = "std_profile_slot_2";
/// Standard ID for direct HUD Preset Slot #3.
pub const STD_ID_PROFILE_SLOT_3: &str = "std_profile_slot_3";
/// Standard ID for toggling vehicle auto-switch presets.
pub const STD_ID_TOGGLE_AUTO_SWITCH: &str = "std_toggle_auto_switch";
/// Standard ID for muting/unmuting audio alerts.
pub const STD_ID_TOGGLE_AUDIO_MUTE: &str = "std_toggle_audio_mute";
/// Standard ID for decreasing HUD opacity.
pub const STD_ID_OPACITY_DOWN: &str = "std_opacity_down";
/// Standard ID for increasing HUD opacity.
pub const STD_ID_OPACITY_UP: &str = "std_opacity_up";

/// Default chord string for toggling Settings / Edit Mode.
pub const DEFAULT_CHORD_EDIT_MODE: &str = "Alt+O";
/// Default chord string for toggling overlay visibility.
pub const DEFAULT_CHORD_TOGGLE_VISIBILITY: &str = "Alt+H";
/// Default chord string for manual Tab scoreboard capture.
pub const DEFAULT_CHORD_CAPTURE_SCOREBOARD: &str = "F9";
/// Default chord string for quitting the overlay cleanly.
pub const DEFAULT_CHORD_QUIT_OVERLAY: &str = "Alt+Shift+Q";
/// Default chord string for opening / toggling HUD Studio.
pub const DEFAULT_CHORD_OPEN_HUD_STUDIO: &str = "Alt+E";
/// Default chord string for selecting the previous HUD preset.
pub const DEFAULT_CHORD_CYCLE_PROFILE_PREV: &str = "Alt+[";
/// Default chord string for selecting the next HUD preset.
pub const DEFAULT_CHORD_CYCLE_PROFILE_NEXT: &str = "Alt+]";
/// Default chord string for direct HUD Preset #1.
pub const DEFAULT_CHORD_PROFILE_SLOT_1: &str = "Alt+Shift+1";
/// Default chord string for direct HUD Preset #2.
pub const DEFAULT_CHORD_PROFILE_SLOT_2: &str = "Alt+Shift+2";
/// Default chord string for direct HUD Preset #3.
pub const DEFAULT_CHORD_PROFILE_SLOT_3: &str = "Alt+Shift+3";
/// Default chord string for toggling auto-switch presets by vehicle.
pub const DEFAULT_CHORD_TOGGLE_AUTO_SWITCH: &str = "Alt+Shift+A";
/// Default chord string for toggling audio alerts mute.
pub const DEFAULT_CHORD_TOGGLE_AUDIO_MUTE: &str = "Alt+M";
/// Default chord string for decreasing HUD opacity (-10%).
pub const DEFAULT_CHORD_OPACITY_DOWN: &str = "Alt+-";
/// Default chord string for increasing HUD opacity (+10%).
pub const DEFAULT_CHORD_OPACITY_UP: &str = "Alt+=";

/// Cross-platform layout-independent physical key, modifier, or mouse button identifier.
///
/// Variant ordering defines the canonical display order inside multi-key [`HotkeyChord`]s
/// (`Ctrl` -> `Alt` -> `Shift` -> `Super` -> letters -> digits -> function keys -> numpad ->
/// navigation/special -> punctuation -> mouse buttons).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HotkeyKey {
    /// Control modifier (`LCtrl` / `RCtrl`).
    Ctrl,
    /// Alt modifier (`LAlt` / `RAlt`).
    Alt,
    /// Shift modifier (`LShift` / `RShift`).
    Shift,
    /// Super / Win / Meta modifier (`LSuper` / `RSuper`).
    Super,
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
    NumLock,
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
    Menu,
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
    /// Primary / left mouse button (`Mouse1`).
    MouseLeft,
    /// Secondary / right mouse button (`Mouse2`).
    MouseRight,
    /// Middle mouse button (`Mouse3`).
    MouseMiddle,
    /// Side mouse button 1 / Back (`Mouse4`).
    MouseBack,
    /// Side mouse button 2 / Forward (`Mouse5`).
    MouseForward,
}

impl HotkeyKey {
    /// All four modifier keys in canonical order.
    pub const ALL_MODIFIERS: [Self; 4] = [Self::Ctrl, Self::Alt, Self::Shift, Self::Super];

    /// Complete ordered list of every supported physical key and mouse button (used by OS polling
    /// recorders and the interactive Key Picker).
    pub const ALL_KEYS: &'static [Self] = &[
        Self::Ctrl,
        Self::Alt,
        Self::Shift,
        Self::Super,
        Self::Letter(b'A'),
        Self::Letter(b'B'),
        Self::Letter(b'C'),
        Self::Letter(b'D'),
        Self::Letter(b'E'),
        Self::Letter(b'F'),
        Self::Letter(b'G'),
        Self::Letter(b'H'),
        Self::Letter(b'I'),
        Self::Letter(b'J'),
        Self::Letter(b'K'),
        Self::Letter(b'L'),
        Self::Letter(b'M'),
        Self::Letter(b'N'),
        Self::Letter(b'O'),
        Self::Letter(b'P'),
        Self::Letter(b'Q'),
        Self::Letter(b'R'),
        Self::Letter(b'S'),
        Self::Letter(b'T'),
        Self::Letter(b'U'),
        Self::Letter(b'V'),
        Self::Letter(b'W'),
        Self::Letter(b'X'),
        Self::Letter(b'Y'),
        Self::Letter(b'Z'),
        Self::Digit(b'0'),
        Self::Digit(b'1'),
        Self::Digit(b'2'),
        Self::Digit(b'3'),
        Self::Digit(b'4'),
        Self::Digit(b'5'),
        Self::Digit(b'6'),
        Self::Digit(b'7'),
        Self::Digit(b'8'),
        Self::Digit(b'9'),
        Self::Fn(1),
        Self::Fn(2),
        Self::Fn(3),
        Self::Fn(4),
        Self::Fn(5),
        Self::Fn(6),
        Self::Fn(7),
        Self::Fn(8),
        Self::Fn(9),
        Self::Fn(10),
        Self::Fn(11),
        Self::Fn(12),
        Self::Fn(13),
        Self::Fn(14),
        Self::Fn(15),
        Self::Fn(16),
        Self::Fn(17),
        Self::Fn(18),
        Self::Fn(19),
        Self::Fn(20),
        Self::Fn(21),
        Self::Fn(22),
        Self::Fn(23),
        Self::Fn(24),
        Self::Numpad(0),
        Self::Numpad(1),
        Self::Numpad(2),
        Self::Numpad(3),
        Self::Numpad(4),
        Self::Numpad(5),
        Self::Numpad(6),
        Self::Numpad(7),
        Self::Numpad(8),
        Self::Numpad(9),
        Self::NumAdd,
        Self::NumSubtract,
        Self::NumMultiply,
        Self::NumDivide,
        Self::NumDecimal,
        Self::NumEnter,
        Self::NumLock,
        Self::Insert,
        Self::Delete,
        Self::Home,
        Self::End,
        Self::PageUp,
        Self::PageDown,
        Self::Up,
        Self::Down,
        Self::Left,
        Self::Right,
        Self::Space,
        Self::Tab,
        Self::Enter,
        Self::Backspace,
        Self::Pause,
        Self::PrintScreen,
        Self::ScrollLock,
        Self::CapsLock,
        Self::Menu,
        Self::Backquote,
        Self::Minus,
        Self::Equal,
        Self::BracketLeft,
        Self::BracketRight,
        Self::Backslash,
        Self::Semicolon,
        Self::Quote,
        Self::Comma,
        Self::Period,
        Self::Slash,
        Self::MouseLeft,
        Self::MouseRight,
        Self::MouseMiddle,
        Self::MouseBack,
        Self::MouseForward,
    ];

    /// Returns `true` for keyboard modifier keys (`Ctrl` / `Alt` / `Shift` / `Super`).
    pub const fn is_modifier(self) -> bool {
        matches!(self, Self::Ctrl | Self::Alt | Self::Shift | Self::Super)
    }

    /// Returns `true` for mouse buttons (`Mouse1`..`Mouse5`).
    pub const fn is_mouse(self) -> bool {
        matches!(
            self,
            Self::MouseLeft
                | Self::MouseRight
                | Self::MouseMiddle
                | Self::MouseBack
                | Self::MouseForward
        )
    }

    /// Returns `true` when this key may be captured by press-to-record without conflicting
    /// with clicking Settings UI buttons (`Mouse1`/`Mouse2` remain selectable via the Key Picker
    /// and manual syntax).
    pub const fn is_recordable_live(self) -> bool {
        !matches!(self, Self::MouseLeft | Self::MouseRight)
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
                | Self::MouseLeft
                | Self::MouseRight
        )
    }

    /// Canonical display & config token for this key.
    pub fn canonical_name(self) -> String {
        match self {
            Self::Ctrl => "Ctrl".to_owned(),
            Self::Alt => "Alt".to_owned(),
            Self::Shift => "Shift".to_owned(),
            Self::Super => "Super".to_owned(),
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
            Self::NumLock => "NumLock".to_owned(),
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
            Self::Menu => "Menu".to_owned(),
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
            Self::MouseLeft => "Mouse1".to_owned(),
            Self::MouseRight => "Mouse2".to_owned(),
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
            "ctrl" | "control" | "lctrl" | "rctrl" => return Some(Self::Ctrl),
            "alt" | "option" | "lalt" | "ralt" => return Some(Self::Alt),
            "shift" | "lshift" | "rshift" => return Some(Self::Shift),
            "super" | "win" | "meta" | "cmd" | "logo" | "lsuper" | "rsuper" => {
                return Some(Self::Super);
            }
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
            "numlock" | "numlk" | "num_lock" => return Some(Self::NumLock),
            "menu" | "apps" | "contextmenu" | "context_menu" => return Some(Self::Menu),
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
            "mouse1" | "mb1" | "m1" | "mouseleft" | "leftclick" | "lmb" => {
                return Some(Self::MouseLeft);
            }
            "mouse2" | "mb2" | "m2" | "mouseright" | "rightclick" | "rmb" => {
                return Some(Self::MouseRight);
            }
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

    /// Converts to XDG `GlobalShortcuts` preferred trigger key token (non-modifier keyboard keys only).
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
            Self::NumLock => "Num_Lock".to_owned(),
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
            Self::Menu => "Menu".to_owned(),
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
            Self::Ctrl
            | Self::Alt
            | Self::Shift
            | Self::Super
            | Self::MouseLeft
            | Self::MouseRight
            | Self::MouseMiddle
            | Self::MouseBack
            | Self::MouseForward => return None,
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

    /// Appends any active modifier keys into `out`.
    pub fn push_keys(self, out: &mut Vec<HotkeyKey>) {
        if self.ctrl {
            out.push(HotkeyKey::Ctrl);
        }
        if self.alt {
            out.push(HotkeyKey::Alt);
        }
        if self.shift {
            out.push(HotkeyKey::Shift);
        }
        if self.super_key {
            out.push(HotkeyKey::Super);
        }
    }
}

/// Parsed layout-independent shortcut chord consisting of ANY non-empty set of keys
/// (1, 2, 3, or more keys — modifiers, keyboard keys, and/or mouse buttons in any combination).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HotkeyChord {
    keys: Vec<HotkeyKey>,
}

impl HotkeyChord {
    /// Constructs a canonical chord from any iterator of keys (sorted and deduplicated).
    /// Returns `None` when the iterator yields no keys.
    pub fn from_keys(iter: impl IntoIterator<Item = HotkeyKey>) -> Option<Self> {
        let mut keys: Vec<HotkeyKey> = iter.into_iter().collect();
        if keys.is_empty() {
            return None;
        }
        keys.sort_unstable();
        keys.dedup();
        Some(Self { keys })
    }

    /// Constructs a single-key chord.
    pub fn single(key: HotkeyKey) -> Self {
        Self { keys: vec![key] }
    }

    /// Convenience constructor combining modifier booleans with a key.
    #[allow(clippy::fn_params_excessive_bools)]
    pub fn new(ctrl: bool, alt: bool, shift: bool, super_key: bool, key: HotkeyKey) -> Self {
        let mut keys = Vec::with_capacity(5);
        if ctrl {
            keys.push(HotkeyKey::Ctrl);
        }
        if alt {
            keys.push(HotkeyKey::Alt);
        }
        if shift {
            keys.push(HotkeyKey::Shift);
        }
        if super_key {
            keys.push(HotkeyKey::Super);
        }
        keys.push(key);
        keys.sort_unstable();
        keys.dedup();
        Self { keys }
    }

    /// Canonical sorted slice of keys in this chord (always non-empty).
    pub fn keys(&self) -> &[HotkeyKey] {
        &self.keys
    }

    pub fn contains(&self, key: HotkeyKey) -> bool {
        self.keys.binary_search(&key).is_ok()
    }

    /// Returns a new chord with `key` added.
    #[must_use]
    pub fn with_key(&self, key: HotkeyKey) -> Self {
        let mut keys = self.keys.clone();
        keys.push(key);
        keys.sort_unstable();
        keys.dedup();
        Self { keys }
    }

    /// Returns a new chord with `key` removed, or `None` if it was the last key.
    #[must_use]
    pub fn without_key(&self, key: HotkeyKey) -> Option<Self> {
        let keys: Vec<HotkeyKey> = self.keys.iter().copied().filter(|&k| k != key).collect();
        if keys.is_empty() {
            None
        } else {
            Some(Self { keys })
        }
    }

    /// Toggles `key` in or out of this chord, returning `None` if removing the final key.
    #[must_use]
    pub fn toggle_key(&self, key: HotkeyKey) -> Option<Self> {
        if self.contains(key) {
            self.without_key(key)
        } else {
            Some(self.with_key(key))
        }
    }

    pub fn modifiers(&self) -> HotkeyModifiers {
        HotkeyModifiers {
            ctrl: self.contains(HotkeyKey::Ctrl),
            alt: self.contains(HotkeyKey::Alt),
            shift: self.contains(HotkeyKey::Shift),
            super_key: self.contains(HotkeyKey::Super),
        }
    }

    /// Returns `true` if any key in this chord is a mouse button.
    pub fn has_mouse(&self) -> bool {
        self.keys.iter().any(|k| k.is_mouse())
    }

    /// Returns `true` if this chord is a single unmodified common gameplay key.
    pub fn is_single_common_gameplay_key(&self) -> bool {
        self.keys.len() == 1 && self.keys[0].is_common_gameplay_key()
    }

    /// Evaluates whether this chord is currently pressed:
    /// - Modifiers (`Ctrl`/`Alt`/`Shift`/`Super`) must match **exactly** so `Alt+O` does not
    ///   trigger when `Ctrl+Alt+O` is pressed and `J+K` does not trigger on `Ctrl+J+K`.
    /// - Every key in `self.keys` must be held simultaneously (while allowing unrelated gameplay
    ///   keys such as `W` to stay held).
    pub fn is_down(&self, is_key_down: impl Fn(HotkeyKey) -> bool) -> bool {
        for m in HotkeyKey::ALL_MODIFIERS {
            if is_key_down(m) != self.contains(m) {
                return false;
            }
        }
        self.keys.iter().all(|&k| is_key_down(k))
    }

    /// Parses a human-readable hotkey string such as `"Alt+O"`, `"J+K"`, `"Ctrl+Shift+A+S"`,
    /// `"Ctrl+Num+"`, `"Num++F1"`, `"Ctrl+Alt"`, `"Shift"`, or `"Mouse4+Q"`.
    /// Returns `None` when empty or any token is unrecognized.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }

        let tokens = tokenize_chord_string(trimmed)?;
        let mut keys = Vec::with_capacity(tokens.len());
        for token in tokens {
            keys.push(HotkeyKey::parse_token(&token)?);
        }
        Self::from_keys(keys)
    }

    /// Parses `raw`, falling back to `default` only if `raw` is unrecognized or empty.
    pub fn parse_or_default(raw: &str, default: Self) -> Self {
        Self::parse(raw).unwrap_or(default)
    }

    /// Canonical string representation stored in `config.toml` and shown in keycap badges.
    pub fn format_canonical(&self) -> String {
        let parts: Vec<String> = self.keys.iter().map(|k| k.canonical_name()).collect();
        parts.join("+")
    }

    /// Converts to XDG Desktop Portal `GlobalShortcuts` preferred trigger format.
    /// Returns `None` for mouse chords, modifier-only chords, or multi-non-modifier chords.
    pub fn to_xdg_trigger(&self) -> Option<String> {
        if self.has_mouse() {
            return None;
        }
        let mut non_mod: Option<HotkeyKey> = None;
        let mut mods = HotkeyModifiers::NONE;
        for &k in &self.keys {
            match k {
                HotkeyKey::Ctrl => mods.ctrl = true,
                HotkeyKey::Alt => mods.alt = true,
                HotkeyKey::Shift => mods.shift = true,
                HotkeyKey::Super => mods.super_key = true,
                other => {
                    if non_mod.is_some() {
                        return None;
                    }
                    non_mod = Some(other);
                }
            }
        }
        let key_tok = non_mod?.to_xdg_token()?;
        let mut parts: Vec<String> = Vec::with_capacity(5);
        if mods.ctrl {
            parts.push("CTRL".to_owned());
        }
        if mods.alt {
            parts.push("ALT".to_owned());
        }
        if mods.shift {
            parts.push("SHIFT".to_owned());
        }
        if mods.super_key {
            parts.push("LOGO".to_owned());
        }
        parts.push(key_tok);
        Some(parts.join("+"))
    }
}

/// Splits a `+`-separated chord string while preserving literal `Num+` / `KP+` tokens anywhere
/// in the string (e.g. `"Ctrl+Num+"`, `"Num++F1"`, `"Num+"`).
fn tokenize_chord_string(raw: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        // Check for literal `Num+` or `KP+` token followed by `+`, whitespace, or end of string.
        let rest = &raw[i..];
        let mut matched_num_plus: Option<usize> = None;
        for prefix in ["num+", "kp+"] {
            if rest.len() >= prefix.len()
                && rest
                    .as_bytes()
                    .get(..prefix.len())
                    .is_some_and(|b| b.eq_ignore_ascii_case(prefix.as_bytes()))
                && rest
                    .as_bytes()
                    .get(prefix.len())
                    .is_none_or(|b| *b == b'+' || b.is_ascii_whitespace())
            {
                matched_num_plus = Some(prefix.len());
                break;
            }
        }
        if let Some(len) = matched_num_plus {
            tokens.push("Num+".to_owned());
            i += len;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() {
                if bytes[i] == b'+' {
                    i += 1;
                } else {
                    return None;
                }
            }
            continue;
        }

        // Standard token up to next `+`.
        let start = i;
        while i < bytes.len() && bytes[i] != b'+' {
            i += 1;
        }
        let tok = raw[start..i].trim();
        if tok.is_empty() {
            return None;
        }
        tokens.push(tok.to_owned());
        if i < bytes.len() && bytes[i] == b'+' {
            i += 1;
            // Trailing dangling `+` (not `Num+`) is invalid syntax.
            if raw[i..].trim().is_empty() {
                return None;
            }
        }
    }

    if tokens.is_empty() {
        None
    } else {
        Some(tokens)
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
    /// Directly activates the 1-based HUD preset slot (`1..=9`) in workspace order.
    SwitchHudProfileSlot {
        #[serde(default = "default_profile_slot")]
        slot: u8,
    },
    CycleHudProfileNext,
    CycleHudProfilePrev,
    ToggleAutoSwitchProfiles,
    /// Cycles manual game-mode override (`Auto -> SRE -> Ground RB -> Air RB -> Naval RB -> Auto`).
    CycleGameModeOverride,
    /// Clears any manual game-mode override and returns to automatic detection.
    SetGameModeAuto,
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

const fn default_profile_slot() -> u8 {
    1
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
            | Self::SwitchHudProfileSlot { .. }
            | Self::CycleHudProfileNext
            | Self::CycleHudProfilePrev
            | Self::ToggleAutoSwitchProfiles
            | Self::CycleGameModeOverride
            | Self::SetGameModeAuto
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
            Self::SwitchHudProfileSlot { .. } => "switch_hud_profile_slot",
            Self::CycleHudProfileNext => "cycle_hud_profile_next",
            Self::CycleHudProfilePrev => "cycle_hud_profile_prev",
            Self::ToggleAutoSwitchProfiles => "toggle_auto_switch_profiles",
            Self::CycleGameModeOverride => "cycle_game_mode_override",
            Self::SetGameModeAuto => "set_game_mode_auto",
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
            "switch_hud_profile_slot" => Self::SwitchHudProfileSlot { slot: 1 },
            "cycle_hud_profile_next" => Self::CycleHudProfileNext,
            "cycle_hud_profile_prev" => Self::CycleHudProfilePrev,
            "toggle_auto_switch_profiles" => Self::ToggleAutoSwitchProfiles,
            "cycle_game_mode_override" => Self::CycleGameModeOverride,
            "set_game_mode_auto" => Self::SetGameModeAuto,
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
        "switch_hud_profile_slot",
        "cycle_hud_profile_next",
        "cycle_hud_profile_prev",
        "toggle_auto_switch_profiles",
        "cycle_game_mode_override",
        "set_game_mode_auto",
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
                | Self::SwitchHudProfileSlot { .. }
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
        match self {
            Self::AdjustHudOpacity { delta_pct } => {
                *delta_pct = (*delta_pct).clamp(-50, 50);
                if *delta_pct == 0 {
                    *delta_pct = 10;
                }
            }
            Self::SwitchHudProfile { profile_id } => {
                *profile_id = sanitize_identifier(profile_id, 64);
            }
            Self::SwitchHudProfileSlot { slot } => {
                *slot = (*slot).clamp(1, 9);
            }
            Self::ToggleAtomicNode { node_id } => {
                *node_id = sanitize_identifier(node_id, 64);
            }
            Self::CommanderPing { sector, note, .. } => {
                *sector = sanitize_single_line(sector, 16);
                *note = sanitize_single_line(note, 160);
            }
            _ => {}
        }
    }

    /// Returns `true` when this action is destructive, session-altering, or emits squad-wide pings.
    pub const fn is_privileged_for_import(&self) -> bool {
        matches!(
            self,
            Self::QuitOverlay
                | Self::QuitOverlayAndWatcher
                | Self::ResetRoom
                | Self::ReconnectServer
                | Self::CommanderPing { .. }
        )
    }
}

/// One user-configurable keybinding entry supporting any number of alternative trigger chords.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyBinding {
    pub id: String,
    pub enabled: bool,
    /// Primary canonical chord string (e.g. `"Alt+O"`, `"J+K"`, `"Ctrl+Shift+F9"`, `"Mouse4"`).
    /// Empty = unbound when `extra_chords` is also empty.
    pub chord: String,
    /// Additional alternative chords that invoke this same binding (unlimited count).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_chords: Vec<String>,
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
            extra_chords: Vec::new(),
            trigger: HotkeyTrigger::OnPress,
            scope: HotkeyScope::Global,
            action: HotkeyAction::ToggleVisibility,
            label: String::new(),
        }
    }
}

impl HotkeyBinding {
    /// Returns every raw chord slot configured on this binding (empty when unbound).
    pub fn all_chords_raw(&self) -> Vec<String> {
        if self.chord.is_empty() && self.extra_chords.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(1 + self.extra_chords.len());
        out.push(self.chord.clone());
        out.extend(self.extra_chords.iter().cloned());
        out
    }

    /// Number of configured chord slots (`0` when unbound).
    pub fn chord_count(&self) -> usize {
        if self.chord.is_empty() && self.extra_chords.is_empty() {
            0
        } else {
            1 + self.extra_chords.len()
        }
    }

    /// Returns the raw string of slot `slot` (`0` = `self.chord`, `1+` = `self.extra_chords[slot-1]`).
    pub fn chord_at(&self, slot: usize) -> Option<&str> {
        if self.chord.is_empty() && self.extra_chords.is_empty() {
            return None;
        }
        if slot == 0 {
            Some(self.chord.as_str())
        } else {
            self.extra_chords.get(slot - 1).map(String::as_str)
        }
    }

    /// Updates chord slot `slot` (creating slot `0` if currently unbound).
    pub fn set_chord_at(&mut self, slot: usize, value: &str) {
        let canonical = HotkeyChord::parse(value)
            .map_or_else(|| value.trim().to_owned(), |c| c.format_canonical());
        if slot == 0 {
            self.chord = canonical;
        } else {
            let idx = slot - 1;
            if idx < self.extra_chords.len() {
                self.extra_chords[idx] = canonical;
            } else if idx == self.extra_chords.len() {
                self.extra_chords.push(canonical);
            }
        }
    }

    /// Appends a new chord slot and returns its slot index.
    pub fn add_chord(&mut self, value: &str) -> usize {
        let canonical = HotkeyChord::parse(value)
            .map_or_else(|| value.trim().to_owned(), |c| c.format_canonical());
        if self.chord.is_empty() && self.extra_chords.is_empty() {
            self.chord = canonical;
            0
        } else {
            self.extra_chords.push(canonical);
            self.extra_chords.len()
        }
    }

    /// Removes chord slot `slot`, promoting the next extra chord into `self.chord` when slot 0 is removed.
    pub fn remove_chord_at(&mut self, slot: usize) {
        if slot == 0 {
            if self.extra_chords.is_empty() {
                self.chord.clear();
            } else {
                self.chord = self.extra_chords.remove(0);
            }
        } else {
            let idx = slot - 1;
            if idx < self.extra_chords.len() {
                self.extra_chords.remove(idx);
            }
        }
    }

    /// Clears every chord on this binding.
    pub fn clear_all_chords(&mut self) {
        self.chord.clear();
        self.extra_chords.clear();
    }

    /// Returns all valid parsed chords bound to this entry.
    pub fn parsed_chords(&self) -> Vec<HotkeyChord> {
        let mut out = Vec::with_capacity(1 + self.extra_chords.len());
        if let Some(c) = HotkeyChord::parse(&self.chord) {
            out.push(c);
        }
        for raw in &self.extra_chords {
            if let Some(c) = HotkeyChord::parse(raw)
                && !out.contains(&c)
            {
                out.push(c);
            }
        }
        out
    }

    /// Returns the primary valid parsed chord (if any).
    pub fn parsed_chord(&self) -> Option<HotkeyChord> {
        if let Some(c) = HotkeyChord::parse(&self.chord) {
            return Some(c);
        }
        self.extra_chords
            .iter()
            .find_map(|raw| HotkeyChord::parse(raw))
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
            STD_ID_OPEN_HUD_STUDIO => Some(DEFAULT_CHORD_OPEN_HUD_STUDIO),
            STD_ID_CYCLE_PROFILE_PREV => Some(DEFAULT_CHORD_CYCLE_PROFILE_PREV),
            STD_ID_CYCLE_PROFILE_NEXT => Some(DEFAULT_CHORD_CYCLE_PROFILE_NEXT),
            STD_ID_PROFILE_SLOT_1 => Some(DEFAULT_CHORD_PROFILE_SLOT_1),
            STD_ID_PROFILE_SLOT_2 => Some(DEFAULT_CHORD_PROFILE_SLOT_2),
            STD_ID_PROFILE_SLOT_3 => Some(DEFAULT_CHORD_PROFILE_SLOT_3),
            STD_ID_TOGGLE_AUTO_SWITCH => Some(DEFAULT_CHORD_TOGGLE_AUTO_SWITCH),
            STD_ID_TOGGLE_AUDIO_MUTE => Some(DEFAULT_CHORD_TOGGLE_AUDIO_MUTE),
            STD_ID_OPACITY_DOWN => Some(DEFAULT_CHORD_OPACITY_DOWN),
            STD_ID_OPACITY_UP => Some(DEFAULT_CHORD_OPACITY_UP),
            _ => None,
        }
    }

    pub fn default_action_for_core(&self) -> Option<HotkeyAction> {
        match self.id.as_str() {
            CORE_ID_EDIT_MODE => Some(HotkeyAction::ToggleEditMode),
            CORE_ID_TOGGLE_VISIBILITY => Some(HotkeyAction::ToggleVisibility),
            CORE_ID_CAPTURE_SCOREBOARD => Some(HotkeyAction::CaptureScoreboard {
                force_refresh: false,
            }),
            CORE_ID_QUIT_OVERLAY => Some(HotkeyAction::QuitOverlay),
            STD_ID_OPEN_HUD_STUDIO => Some(HotkeyAction::OpenHudStudio),
            STD_ID_CYCLE_PROFILE_PREV => Some(HotkeyAction::CycleHudProfilePrev),
            STD_ID_CYCLE_PROFILE_NEXT => Some(HotkeyAction::CycleHudProfileNext),
            STD_ID_PROFILE_SLOT_1 => Some(HotkeyAction::SwitchHudProfileSlot { slot: 1 }),
            STD_ID_PROFILE_SLOT_2 => Some(HotkeyAction::SwitchHudProfileSlot { slot: 2 }),
            STD_ID_PROFILE_SLOT_3 => Some(HotkeyAction::SwitchHudProfileSlot { slot: 3 }),
            STD_ID_TOGGLE_AUTO_SWITCH => Some(HotkeyAction::ToggleAutoSwitchProfiles),
            STD_ID_TOGGLE_AUDIO_MUTE => Some(HotkeyAction::ToggleAudioMute),
            STD_ID_OPACITY_DOWN => Some(HotkeyAction::AdjustHudOpacity { delta_pct: -10 }),
            STD_ID_OPACITY_UP => Some(HotkeyAction::AdjustHudOpacity { delta_pct: 10 }),
            _ => None,
        }
    }

    pub fn clamp(&mut self) {
        self.id = sanitize_identifier(&self.id, 64);
        self.label = sanitize_single_line(&self.label, 96);
        self.trigger = self.trigger.clamp();
        self.action.clamp();
        if matches!(self.trigger, HotkeyTrigger::WhileHeld) && !self.action.supports_while_held() {
            self.trigger = HotkeyTrigger::OnPress;
        }

        let mut normalized: Vec<String> =
            Vec::with_capacity((1 + self.extra_chords.len()).min(1 + MAX_EXTRA_CHORDS));
        let mut seen_parsed: HashSet<HotkeyChord> = HashSet::new();
        for raw in std::iter::once(self.chord.as_str())
            .chain(self.extra_chords.iter().map(String::as_str))
            .take(1 + MAX_EXTRA_CHORDS)
        {
            let trimmed = sanitize_single_line(raw, 64);
            if trimmed.is_empty() {
                continue;
            }
            if let Some(parsed) = HotkeyChord::parse(&trimmed) {
                if seen_parsed.insert(parsed.clone()) {
                    normalized.push(parsed.format_canonical());
                }
            } else {
                normalized.push(trimmed);
            }
        }
        if let Some(first) = normalized.first() {
            self.chord.clone_from(first);
            self.extra_chords = normalized
                .into_iter()
                .skip(1)
                .take(MAX_EXTRA_CHORDS)
                .collect();
        } else {
            self.chord.clear();
            self.extra_chords.clear();
        }
    }

    /// Evaluates whether this imported hotkey binding carries griefing or lockout risk.
    ///
    /// Built-in default core quit (`Alt+Shift+Q`) is not flagged unless rebound to a bare key.
    pub fn import_risk(&self) -> Option<HotkeyRiskReason> {
        if !self.enabled {
            return None;
        }
        for chord in self.parsed_chords() {
            let has_mod = chord.keys().iter().any(|k| k.is_modifier());
            if !has_mod && chord.keys().iter().any(|k| k.is_common_gameplay_key()) {
                return Some(HotkeyRiskReason::BareGameplayKey);
            }
        }
        if self.action.is_privileged_for_import() {
            // Allow stock `core_quit_overlay` with its standard Alt+Shift+Q chord unmodified.
            let is_stock_quit = self.id == CORE_ID_QUIT_OVERLAY
                && matches!(self.action, HotkeyAction::QuitOverlay)
                && self.chord.eq_ignore_ascii_case(DEFAULT_CHORD_QUIT_OVERLAY)
                && self.extra_chords.is_empty();
            if !is_stock_quit {
                return Some(HotkeyRiskReason::PrivilegedAction);
            }
        }
        None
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
                .map_or_else(|| fallback.to_owned(), |c| c.format_canonical())
        }
    };

    vec![
        HotkeyBinding {
            id: CORE_ID_EDIT_MODE.to_owned(),
            enabled: true,
            chord: normalize(edit_mode, DEFAULT_CHORD_EDIT_MODE),
            extra_chords: Vec::new(),
            trigger: HotkeyTrigger::OnPress,
            scope: HotkeyScope::Global,
            action: HotkeyAction::ToggleEditMode,
            label: String::new(),
        },
        HotkeyBinding {
            id: CORE_ID_TOGGLE_VISIBILITY.to_owned(),
            enabled: true,
            chord: normalize(toggle_visibility, DEFAULT_CHORD_TOGGLE_VISIBILITY),
            extra_chords: Vec::new(),
            trigger: HotkeyTrigger::OnPress,
            scope: HotkeyScope::Global,
            action: HotkeyAction::ToggleVisibility,
            label: String::new(),
        },
        HotkeyBinding {
            id: CORE_ID_CAPTURE_SCOREBOARD.to_owned(),
            enabled: true,
            chord: normalize(manual_scout_capture, DEFAULT_CHORD_CAPTURE_SCOREBOARD),
            extra_chords: Vec::new(),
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
            extra_chords: Vec::new(),
            trigger: HotkeyTrigger::OnPress,
            scope: HotkeyScope::Global,
            action: HotkeyAction::QuitOverlay,
            label: String::new(),
        },
    ]
}

/// Builds the full standard hotkey set: the 4 core bindings plus convenient defaults for
/// HUD Studio editing, preset cycling & direct slot selection, auto-switch, mute, and opacity.
pub fn default_standard_bindings(
    edit_mode: &str,
    toggle_visibility: &str,
    manual_scout_capture: &str,
    quit_overlay: &str,
) -> Vec<HotkeyBinding> {
    let mut list = default_core_bindings(
        edit_mode,
        toggle_visibility,
        manual_scout_capture,
        quit_overlay,
    );
    let extras = [
        (
            STD_ID_OPEN_HUD_STUDIO,
            DEFAULT_CHORD_OPEN_HUD_STUDIO,
            HotkeyAction::OpenHudStudio,
        ),
        (
            STD_ID_CYCLE_PROFILE_PREV,
            DEFAULT_CHORD_CYCLE_PROFILE_PREV,
            HotkeyAction::CycleHudProfilePrev,
        ),
        (
            STD_ID_CYCLE_PROFILE_NEXT,
            DEFAULT_CHORD_CYCLE_PROFILE_NEXT,
            HotkeyAction::CycleHudProfileNext,
        ),
        (
            STD_ID_PROFILE_SLOT_1,
            DEFAULT_CHORD_PROFILE_SLOT_1,
            HotkeyAction::SwitchHudProfileSlot { slot: 1 },
        ),
        (
            STD_ID_PROFILE_SLOT_2,
            DEFAULT_CHORD_PROFILE_SLOT_2,
            HotkeyAction::SwitchHudProfileSlot { slot: 2 },
        ),
        (
            STD_ID_PROFILE_SLOT_3,
            DEFAULT_CHORD_PROFILE_SLOT_3,
            HotkeyAction::SwitchHudProfileSlot { slot: 3 },
        ),
        (
            STD_ID_TOGGLE_AUTO_SWITCH,
            DEFAULT_CHORD_TOGGLE_AUTO_SWITCH,
            HotkeyAction::ToggleAutoSwitchProfiles,
        ),
        (
            STD_ID_TOGGLE_AUDIO_MUTE,
            DEFAULT_CHORD_TOGGLE_AUDIO_MUTE,
            HotkeyAction::ToggleAudioMute,
        ),
        (
            STD_ID_OPACITY_DOWN,
            DEFAULT_CHORD_OPACITY_DOWN,
            HotkeyAction::AdjustHudOpacity { delta_pct: -10 },
        ),
        (
            STD_ID_OPACITY_UP,
            DEFAULT_CHORD_OPACITY_UP,
            HotkeyAction::AdjustHudOpacity { delta_pct: 10 },
        ),
    ];
    for (id, chord, action) in extras {
        list.push(HotkeyBinding {
            id: id.to_owned(),
            enabled: true,
            chord: chord.to_owned(),
            extra_chords: Vec::new(),
            trigger: HotkeyTrigger::OnPress,
            scope: HotkeyScope::Global,
            action,
            label: String::new(),
        });
    }
    list
}

/// Counts how many standard overlay/preset bindings are missing from `bindings`.
pub fn missing_standard_bindings_count(bindings: &[HotkeyBinding]) -> usize {
    let standards = default_standard_bindings(
        DEFAULT_CHORD_EDIT_MODE,
        DEFAULT_CHORD_TOGGLE_VISIBILITY,
        DEFAULT_CHORD_CAPTURE_SCOREBOARD,
        DEFAULT_CHORD_QUIT_OVERLAY,
    );
    standards
        .into_iter()
        .filter(|std_b| {
            !bindings
                .iter()
                .any(|cur| cur.id == std_b.id || cur.action == std_b.action)
        })
        .count()
}

/// Appends any missing standard overlay/preset bindings into `bindings` without overwriting
/// existing user entries. If a standard default chord is already occupied by a user binding,
/// the added binding is created unbound so it never causes a surprise conflict.
pub fn merge_missing_standard_bindings(
    bindings: &mut Vec<HotkeyBinding>,
    max_bindings: usize,
) -> usize {
    let standards = default_standard_bindings(
        DEFAULT_CHORD_EDIT_MODE,
        DEFAULT_CHORD_TOGGLE_VISIBILITY,
        DEFAULT_CHORD_CAPTURE_SCOREBOARD,
        DEFAULT_CHORD_QUIT_OVERLAY,
    );
    let mut existing_chords: HashSet<HotkeyChord> = bindings
        .iter()
        .flat_map(HotkeyBinding::parsed_chords)
        .collect();
    let mut added = 0;
    for mut std_b in standards {
        if bindings.len() >= max_bindings {
            break;
        }
        let already_has = bindings
            .iter()
            .any(|cur| cur.id == std_b.id || cur.action == std_b.action);
        if already_has {
            continue;
        }
        if let Some(parsed) = std_b.parsed_chord() {
            if existing_chords.contains(&parsed) {
                std_b.chord.clear();
            } else {
                existing_chords.insert(parsed);
            }
        }
        bindings.push(std_b);
        added += 1;
    }
    added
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

/// Finds indices of enabled bindings that share any chord, overlapping scope, and
/// conflicting trigger mode (non-blocking: used for visual conflict badges in Settings).
pub fn find_conflicts(bindings: &[HotkeyBinding]) -> Vec<(usize, usize)> {
    let parsed_all: Vec<Vec<HotkeyChord>> = bindings
        .iter()
        .map(|b| {
            if b.enabled {
                b.parsed_chords()
            } else {
                Vec::new()
            }
        })
        .collect();
    let mut out = Vec::new();
    for i in 0..bindings.len() {
        if parsed_all[i].is_empty() {
            continue;
        }
        let a = &bindings[i];
        for (j, b) in bindings.iter().enumerate().skip(i + 1) {
            if parsed_all[j].is_empty() {
                continue;
            }
            if a.scope.overlaps(b.scope)
                && triggers_conflict(a.trigger, b.trigger)
                && parsed_all[i].iter().any(|ca| parsed_all[j].contains(ca))
            {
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

/// Returns `true` if any enabled binding uses a mouse button (`Mouse1`..`Mouse5`) in any chord.
pub fn has_mouse_binding(bindings: &[HotkeyBinding]) -> bool {
    bindings
        .iter()
        .any(|b| b.enabled && b.parsed_chords().iter().any(HotkeyChord::has_mouse))
}

/// Output emitted by [`HotkeyRecorder::update`] on each input snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecorderStep {
    /// Not recording, or live preview has not changed since the previous poll.
    NoChange,
    /// Live preview of accumulated keys changed while recording (`None` = waiting for keys).
    PreviewChanged(Option<HotkeyChord>),
    /// User pressed `Escape` to cancel recording.
    Cancelled,
    /// User released all keys after pressing 1 or more keys -> finalized arbitrary-size chord.
    Committed(HotkeyChord),
}

/// Stateful multi-key chord recorder supporting arbitrary combinations of ANY number of keys
/// (single keys, modifiers alone, multiple letters/digits/F-keys, mouse + keyboard, etc.).
///
/// Accumulates the peak union of keys held during a gesture and finalizes the chord once all
/// keys are released. Pressing `Escape` cancels cleanly.
#[derive(Debug, Default, Clone)]
pub struct HotkeyRecorder {
    active: bool,
    waiting_initial_release: bool,
    accumulated: BTreeSet<HotkeyKey>,
    last_preview: Option<HotkeyChord>,
}

impl HotkeyRecorder {
    pub fn new() -> Self {
        Self::default()
    }

    pub const fn is_active(&self) -> bool {
        self.active
    }

    pub fn reset(&mut self) {
        self.active = false;
        self.waiting_initial_release = false;
        self.accumulated.clear();
        self.last_preview = None;
    }

    /// Feeds the current recording flag, currently held recordable keys, and `Escape` state.
    pub fn update(
        &mut self,
        recording: bool,
        down_keys: &[HotkeyKey],
        esc_down: bool,
    ) -> RecorderStep {
        if !recording {
            self.reset();
            return RecorderStep::NoChange;
        }

        let live: Vec<HotkeyKey> = down_keys
            .iter()
            .copied()
            .filter(|k| k.is_recordable_live())
            .collect();

        if !self.active {
            self.active = true;
            self.accumulated.clear();
            self.last_preview = None;
            self.waiting_initial_release = !live.is_empty() || esc_down;
            return RecorderStep::NoChange;
        }

        if self.waiting_initial_release {
            if live.is_empty() && !esc_down {
                self.waiting_initial_release = false;
            }
            return RecorderStep::NoChange;
        }

        if esc_down {
            self.reset();
            return RecorderStep::Cancelled;
        }

        if !live.is_empty() {
            for k in live {
                self.accumulated.insert(k);
            }
            let preview = HotkeyChord::from_keys(self.accumulated.iter().copied());
            if preview != self.last_preview {
                self.last_preview.clone_from(&preview);
                return RecorderStep::PreviewChanged(preview);
            }
            return RecorderStep::NoChange;
        }

        // All keys released: finalize accumulated chord if non-empty.
        if let Some(chord) = HotkeyChord::from_keys(self.accumulated.iter().copied()) {
            self.reset();
            return RecorderStep::Committed(chord);
        }

        RecorderStep::NoChange
    }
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

        let key_down = |k: HotkeyKey| -> bool {
            match k {
                HotkeyKey::Ctrl => mods.ctrl || is_key_down(HotkeyKey::Ctrl),
                HotkeyKey::Alt => mods.alt || is_key_down(HotkeyKey::Alt),
                HotkeyKey::Shift => mods.shift || is_key_down(HotkeyKey::Shift),
                HotkeyKey::Super => mods.super_key || is_key_down(HotkeyKey::Super),
                other => is_key_down(other),
            }
        };

        if self.wait_for_release_after_recording {
            let any_bound_down = mods.any()
                || bindings
                    .iter()
                    .filter(|b| b.enabled)
                    .flat_map(HotkeyBinding::parsed_chords)
                    .any(|c| c.keys().iter().any(|&k| key_down(k)));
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
            let chords = binding.parsed_chords();
            if chords.is_empty() {
                continue;
            }
            let chord_down = chords.iter().any(|c| c.is_down(key_down));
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
    fn parses_and_formats_all_key_families_modifiers_and_multi_key_chords() {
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
                "Num++F1",
                HotkeyChord::from_keys([HotkeyKey::Fn(1), HotkeyKey::NumAdd]).expect("chord"),
                "F1+Num+",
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
                "Alt+Mouse2",
                HotkeyChord::from_keys([HotkeyKey::Alt, HotkeyKey::MouseRight]).expect("chord"),
                "Alt+Mouse2",
            ),
            (
                "Win+PageUp",
                HotkeyChord::new(false, false, false, true, HotkeyKey::PageUp),
                "Super+PageUp",
            ),
            // Arbitrary multi-key combinations (modifiers alone, multiple non-modifiers, mouse+key)
            (
                "Ctrl+Alt",
                HotkeyChord::from_keys([HotkeyKey::Ctrl, HotkeyKey::Alt]).expect("chord"),
                "Ctrl+Alt",
            ),
            ("Shift", HotkeyChord::single(HotkeyKey::Shift), "Shift"),
            (
                "K+J",
                HotkeyChord::from_keys([HotkeyKey::Letter(b'J'), HotkeyKey::Letter(b'K')])
                    .expect("chord"),
                "J+K",
            ),
            (
                "Ctrl+Shift+S+A+D+Mouse4",
                HotkeyChord::from_keys([
                    HotkeyKey::Ctrl,
                    HotkeyKey::Shift,
                    HotkeyKey::Letter(b'A'),
                    HotkeyKey::Letter(b'D'),
                    HotkeyKey::Letter(b'S'),
                    HotkeyKey::MouseBack,
                ])
                .expect("chord"),
                "Ctrl+Shift+A+D+S+Mouse4",
            ),
            (
                "NumLock+Menu",
                HotkeyChord::from_keys([HotkeyKey::NumLock, HotkeyKey::Menu]).expect("chord"),
                "NumLock+Menu",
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
        assert_eq!(HotkeyChord::parse("Ctrl+"), None);
        assert_eq!(HotkeyChord::parse("Ctrl+NonExistentKey"), None);
    }

    #[test]
    fn xdg_trigger_converts_standard_keyboard_and_skips_mouse_or_multi_key() {
        let kb = HotkeyChord::parse("Ctrl+Super+F12").expect("kb");
        assert_eq!(kb.to_xdg_trigger().as_deref(), Some("CTRL+LOGO+F12"));
        let mouse = HotkeyChord::parse("Mouse4").expect("mouse");
        assert_eq!(mouse.to_xdg_trigger(), None);
        let multi = HotkeyChord::parse("J+K").expect("multi");
        assert_eq!(multi.to_xdg_trigger(), None);
        let mods_only = HotkeyChord::parse("Ctrl+Alt").expect("mods_only");
        assert_eq!(mods_only.to_xdg_trigger(), None);
    }

    #[test]
    fn binding_supports_unlimited_trigger_chords_and_normalizes_on_clamp() {
        let mut b = HotkeyBinding {
            id: "multi".to_owned(),
            chord: "alt+o".to_owned(),
            extra_chords: vec!["k+j".to_owned(), "Alt+O".to_owned(), "Mouse4+Q".to_owned()],
            ..HotkeyBinding::default()
        };
        b.clamp();
        assert_eq!(b.chord, "Alt+O");
        assert_eq!(
            b.extra_chords,
            vec!["J+K".to_owned(), "Q+Mouse4".to_owned()]
        );
        assert_eq!(b.chord_count(), 3);

        let slot = b.add_chord("F12");
        assert_eq!(slot, 3);
        assert_eq!(b.chord_count(), 4);

        b.remove_chord_at(0);
        assert_eq!(b.chord, "J+K");
        assert_eq!(
            b.extra_chords,
            vec!["Q+Mouse4".to_owned(), "F12".to_owned()]
        );
    }

    #[test]
    fn engine_handles_press_release_hold_double_tap_and_while_held() {
        let bindings = vec![
            HotkeyBinding {
                id: "b_press".to_owned(),
                enabled: true,
                chord: "F1".to_owned(),
                extra_chords: vec!["J+K".to_owned()],
                trigger: HotkeyTrigger::OnPress,
                scope: HotkeyScope::Global,
                action: HotkeyAction::ToggleVisibility,
                label: String::new(),
            },
            HotkeyBinding {
                id: "b_rel".to_owned(),
                enabled: true,
                chord: "F2".to_owned(),
                extra_chords: Vec::new(),
                trigger: HotkeyTrigger::OnRelease,
                scope: HotkeyScope::Global,
                action: HotkeyAction::ToggleAudioMute,
                label: String::new(),
            },
            HotkeyBinding {
                id: "b_hold".to_owned(),
                enabled: true,
                chord: "F3".to_owned(),
                extra_chords: Vec::new(),
                trigger: HotkeyTrigger::Hold { hold_ms: 300 },
                scope: HotkeyScope::Global,
                action: HotkeyAction::QuitOverlay,
                label: String::new(),
            },
            HotkeyBinding {
                id: "b_dt".to_owned(),
                enabled: true,
                chord: "F4".to_owned(),
                extra_chords: Vec::new(),
                trigger: HotkeyTrigger::DoubleTap { window_ms: 300 },
                scope: HotkeyScope::Global,
                action: HotkeyAction::CycleHudProfileNext,
                label: String::new(),
            },
            HotkeyBinding {
                id: "b_wh".to_owned(),
                enabled: true,
                chord: "Mouse4".to_owned(),
                extra_chords: Vec::new(),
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
        let _ = engine.poll(&bindings, battle_ctx, mods, |_| false, 150);

        // Alternative multi-key chord J+K on the same binding fires even while W is held,
        // but NOT when an extra modifier Ctrl is held.
        let ctrl = HotkeyModifiers {
            ctrl: true,
            ..HotkeyModifiers::NONE
        };
        assert_eq!(
            engine.poll(
                &bindings,
                battle_ctx,
                ctrl,
                |k| matches!(k, HotkeyKey::Letter(b'J' | b'K')),
                160
            ),
            []
        );
        let ev_jk = engine.poll(
            &bindings,
            battle_ctx,
            mods,
            |k| matches!(k, HotkeyKey::Letter(b'W' | b'J' | b'K')),
            170,
        );
        assert_eq!(ev_jk.len(), 1);
        assert!(matches!(
            &ev_jk[0],
            HotkeyDispatch::Trigger { binding_id, .. } if binding_id == "b_press"
        ));
        let _ = engine.poll(&bindings, battle_ctx, mods, |_| false, 180);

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
    fn engine_matches_modifier_only_chords() {
        let bindings = vec![HotkeyBinding {
            id: "mod_only".to_owned(),
            enabled: true,
            chord: "Ctrl+Alt".to_owned(),
            extra_chords: Vec::new(),
            trigger: HotkeyTrigger::OnPress,
            scope: HotkeyScope::Global,
            action: HotkeyAction::ToggleAudioMute,
            label: String::new(),
        }];
        let mut engine = HotkeyEngine::new();
        let ctx = HotkeyContext::default();
        let ctrl_alt = HotkeyModifiers {
            ctrl: true,
            alt: true,
            ..HotkeyModifiers::NONE
        };
        let ctrl_alt_shift = HotkeyModifiers {
            shift: true,
            ..ctrl_alt
        };
        assert_eq!(
            engine.poll(&bindings, ctx, ctrl_alt_shift, |_| false, 100),
            []
        );
        let ev = engine.poll(&bindings, ctx, ctrl_alt, |_| false, 150);
        assert_eq!(ev.len(), 1);
    }

    #[test]
    fn recorder_captures_arbitrary_multi_key_chords_and_cancels_on_escape() {
        let mut rec = HotkeyRecorder::new();
        // Start recording with nothing held.
        assert_eq!(rec.update(true, &[], false), RecorderStep::NoChange);
        // Hold Ctrl, then J, then K, then Mouse4.
        assert_eq!(
            rec.update(true, &[HotkeyKey::Ctrl], false),
            RecorderStep::PreviewChanged(Some(HotkeyChord::single(HotkeyKey::Ctrl)))
        );
        assert_eq!(
            rec.update(true, &[HotkeyKey::Ctrl, HotkeyKey::Letter(b'J')], false),
            RecorderStep::PreviewChanged(HotkeyChord::parse("Ctrl+J"))
        );
        assert_eq!(
            rec.update(
                true,
                &[
                    HotkeyKey::Ctrl,
                    HotkeyKey::Letter(b'J'),
                    HotkeyKey::Letter(b'K'),
                    HotkeyKey::MouseBack,
                ],
                false
            ),
            RecorderStep::PreviewChanged(HotkeyChord::parse("Ctrl+J+K+Mouse4"))
        );
        // Partial release keeps peak union intact.
        assert_eq!(
            rec.update(true, &[HotkeyKey::Ctrl], false),
            RecorderStep::NoChange
        );
        // Full release commits the full 4-key chord!
        assert_eq!(
            rec.update(true, &[], false),
            RecorderStep::Committed(HotkeyChord::parse("Ctrl+J+K+Mouse4").expect("chord"))
        );

        // Escape cancels recording cleanly.
        assert_eq!(rec.update(true, &[], false), RecorderStep::NoChange);
        assert_eq!(
            rec.update(true, &[HotkeyKey::Alt], false),
            RecorderStep::PreviewChanged(Some(HotkeyChord::single(HotkeyKey::Alt)))
        );
        assert_eq!(
            rec.update(true, &[HotkeyKey::Alt], true),
            RecorderStep::Cancelled
        );

        // MouseLeft is ignored during live recording so clicking UI buttons never pollutes.
        assert_eq!(
            rec.update(true, &[HotkeyKey::MouseLeft], false),
            RecorderStep::NoChange
        );
        assert_eq!(
            rec.update(true, &[HotkeyKey::Shift], false),
            RecorderStep::PreviewChanged(Some(HotkeyChord::single(HotkeyKey::Shift)))
        );
        assert_eq!(
            rec.update(true, &[], false),
            RecorderStep::Committed(HotkeyChord::single(HotkeyKey::Shift))
        );
    }

    #[test]
    fn engine_suspends_during_recording_and_waits_for_release() {
        let bindings = vec![HotkeyBinding {
            id: "b1".to_owned(),
            enabled: true,
            chord: "Alt+O".to_owned(),
            extra_chords: Vec::new(),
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
    fn conflict_detector_distinguishes_scopes_triggers_and_extra_chords() {
        let bindings = vec![
            HotkeyBinding {
                id: "a".to_owned(),
                enabled: true,
                chord: "F5".to_owned(),
                extra_chords: vec!["J+K".to_owned()],
                trigger: HotkeyTrigger::OnPress,
                scope: HotkeyScope::InBattle,
                action: HotkeyAction::ToggleMinimap,
                label: String::new(),
            },
            HotkeyBinding {
                id: "b".to_owned(),
                enabled: true,
                chord: "F5".to_owned(),
                extra_chords: Vec::new(),
                trigger: HotkeyTrigger::OnPress,
                scope: HotkeyScope::InHangar,
                action: HotkeyAction::ToggleHangarPanel,
                label: String::new(),
            },
            HotkeyBinding {
                id: "c".to_owned(),
                enabled: true,
                chord: "F5".to_owned(),
                extra_chords: Vec::new(),
                trigger: HotkeyTrigger::OnPress,
                scope: HotkeyScope::Global,
                action: HotkeyAction::ToggleAudioMute,
                label: String::new(),
            },
            HotkeyBinding {
                id: "d".to_owned(),
                enabled: true,
                chord: "J+K".to_owned(),
                extra_chords: Vec::new(),
                trigger: HotkeyTrigger::OnPress,
                scope: HotkeyScope::Global,
                action: HotkeyAction::ToggleScoutPanel,
                label: String::new(),
            },
        ];
        // a vs b: InBattle vs InHangar -> NO conflict!
        // a vs c, b vs c: F5 overlaps with Global -> conflicts!
        // a vs d: extra chord J+K overlaps with Global J+K -> conflict!
        assert_eq!(find_conflicts(&bindings), vec![(0, 2), (0, 3), (1, 2)]);
    }

    #[test]
    fn default_standard_bindings_have_zero_conflicts_and_merge_safely() {
        let std_list = default_standard_bindings(
            DEFAULT_CHORD_EDIT_MODE,
            DEFAULT_CHORD_TOGGLE_VISIBILITY,
            DEFAULT_CHORD_CAPTURE_SCOREBOARD,
            DEFAULT_CHORD_QUIT_OVERLAY,
        );
        assert_eq!(std_list.len(), 14);
        for b in &std_list {
            assert!(
                b.parsed_chord().is_some(),
                "standard binding {} has invalid chord '{}'",
                b.id,
                b.chord
            );
        }
        assert!(
            find_conflicts(&std_list).is_empty(),
            "standard default hotkeys must have zero conflicts"
        );
        assert_eq!(missing_standard_bindings_count(&std_list), 0);

        // Start from legacy 4 core bindings plus a custom user binding occupying Alt+E:
        let mut legacy = default_core_bindings(
            DEFAULT_CHORD_EDIT_MODE,
            DEFAULT_CHORD_TOGGLE_VISIBILITY,
            DEFAULT_CHORD_CAPTURE_SCOREBOARD,
            DEFAULT_CHORD_QUIT_OVERLAY,
        );
        legacy.push(HotkeyBinding {
            id: "custom_1".to_owned(),
            enabled: true,
            chord: "Alt+E".to_owned(),
            extra_chords: Vec::new(),
            trigger: HotkeyTrigger::OnPress,
            scope: HotkeyScope::Global,
            action: HotkeyAction::ToggleMinimap,
            label: "My Minimap".to_owned(),
        });
        assert_eq!(missing_standard_bindings_count(&legacy), 10);
        let added = merge_missing_standard_bindings(&mut legacy, 128);
        assert_eq!(added, 10);
        assert_eq!(missing_standard_bindings_count(&legacy), 0);
        // Existing Alt+E user binding must stay intact; newly added OpenHudStudio is left unbound
        // so merging standard bindings never introduces a surprise key conflict!
        assert_eq!(find_conflicts(&legacy).len(), 0);
        let studio = legacy
            .iter()
            .find(|b| b.id == STD_ID_OPEN_HUD_STUDIO)
            .expect("studio binding added");
        assert_eq!(studio.chord, "");
    }
}
