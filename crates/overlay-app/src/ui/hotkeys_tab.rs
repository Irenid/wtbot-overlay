//! Interactive Hotkeys configuration tab inside the Settings modal.
//!
//! Features:
//! - Unlimited trigger chords per binding (`+` to add any number of alternative keys/combos,
//!   `×` to remove any individual trigger chord);
//! - Arbitrary multi-key combinations of ANY number of ANY keys (1, 2, 3, 4+ keys — modifiers
//!   alone, multiple letters/digits/F1-F24/Numpad/navigation/symbols, and mouse buttons
//!   `Mouse1`..`Mouse5` in any combination), strictly keeping key names in English;
//! - Live press-to-record (hold any combination of keys, release to save, `Esc` cancels) AND an
//!   interactive Key Combination Picker + manual text composer popover;
//! - Single-line binding rows with all trigger chords in one place (no duplicate key rows) and
//!   inline double-click renaming right on the binding title;
//! - Full trigger modes (`Press`, `Release`, `Hold`, `2x Tap`, `While Held`), context scopes
//!   (`Global`, `WT Focus`, `In Battle`, `In Hangar`), non-blocking conflict detection, search,
//!   and category filtering.

use std::collections::{HashMap, HashSet};

use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};
use overlay_core::config::{ClientConfig, DisplayMode};
use overlay_core::hotkeys::{
    HotkeyAction, HotkeyBinding, HotkeyCategory, HotkeyChord, HotkeyKey, HotkeyRecorder,
    HotkeyScope, HotkeyTrigger, RecorderStep, find_conflicts, next_custom_binding_id,
};
use overlay_core::hud_schema::{HudWorkspace, NodeContent};
use overlay_core::i18n::UiLanguage;
use overlay_core::protocol::CommanderActionKind;
use overlay_core::state::AppSnapshot;

use super::edit_mode::UiAction;
use super::theme::{
    BG_BADGE_SUBTLE, BG_CHIP_ACTIVE, BG_DANGER_HOVER_SOFT, BG_ROW_HOVER, BG_SETTINGS_CARD, BG_WELL,
    BORDER_CARD, BORDER_RULE, BORDER_WELL_SUBTLE, BTN_BORDER_HOVER, BTN_BORDER_REST, BTN_FILL,
    BTN_FILL_HOVER, COLOR_DANGER, COLOR_DIM, COLOR_GOLD, COLOR_LABEL, COLOR_MUTED, COLOR_OK,
    COLOR_SHADOW, COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_UI_ACCENT, COLOR_UI_ACCENT_BRIGHT,
    COLOR_WARN, font_mono, font_ui, rt_mono, rt_ui, with_alpha,
};
use super::wt_widgets::{
    WtButtonTone, wt_close_button, wt_dropdown, wt_flat_row, wt_segmented_control, wt_slider_f32,
    wt_small_button, wt_text_input, wt_toggle_chip, wt_toggle_switch,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum CategoryFilter {
    #[default]
    All,
    Core,
    Hud,
    Widgets,
    AudioSession,
    Commander,
}

impl CategoryFilter {
    const fn matches(self, cat: HotkeyCategory) -> bool {
        match self {
            Self::All => true,
            Self::Core => matches!(cat, HotkeyCategory::Core),
            Self::Hud => matches!(cat, HotkeyCategory::Hud),
            Self::Widgets => matches!(cat, HotkeyCategory::Widgets),
            Self::AudioSession => matches!(cat, HotkeyCategory::AudioSession),
            Self::Commander => matches!(cat, HotkeyCategory::Commander),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PickerKeyTab {
    #[default]
    Letters,
    DigitsSym,
    FnKeys,
    Numpad,
    NavSpec,
    Mouse,
}

#[derive(Debug, Clone)]
pub(crate) struct KeyPickerState {
    pub(crate) binding_id: String,
    pub(crate) slot: usize,
    pub(crate) manual_draft: String,
    pub(crate) tab: PickerKeyTab,
    pub(crate) anchor_pos: Pos2,
    pub(crate) just_opened: bool,
}

/// Persistent transient UI state for the Hotkeys tab.
#[derive(Debug, Default)]
pub(crate) struct HotkeysTabState {
    pub(crate) search: String,
    pub(crate) filter: CategoryFilter,
    pub(crate) recording_binding_id: Option<String>,
    pub(crate) recording_slot: usize,
    pub(crate) recording_slot_added: bool,
    pub(crate) expanded_binding_id: Option<String>,
    /// Inline double-click rename state `(binding_id, draft_text, needs_focus_select)`.
    pub(crate) renaming: Option<(String, String, bool)>,
    /// Floating interactive Key Combination Picker / Composer popover.
    pub(crate) picker: Option<KeyPickerState>,
    /// Fallback egui-level recorder for headless tests / hosts without raw OS capture.
    pub(crate) fallback_recorder: HotkeyRecorder,
    pub(crate) fallback_down: HashSet<HotkeyKey>,
    pub(crate) fallback_preview: Option<HotkeyChord>,
}

impl HotkeysTabState {
    /// Cancels active recording, inline rename, and key picker popover cleanly.
    pub(crate) fn cancel_transient_modes(&mut self) {
        self.recording_binding_id = None;
        self.recording_slot = 0;
        self.recording_slot_added = false;
        self.renaming = None;
        self.picker = None;
        self.fallback_recorder.reset();
        self.fallback_down.clear();
        self.fallback_preview = None;
    }

    fn start_recording(&mut self, binding_id: String, slot: usize, added_new_slot: bool) {
        self.recording_binding_id = Some(binding_id);
        self.recording_slot = slot;
        self.recording_slot_added = added_new_slot;
        self.renaming = None;
        self.fallback_recorder.reset();
        self.fallback_down.clear();
        self.fallback_preview = None;
    }

    fn stop_recording(&mut self, config: &mut ClientConfig, cancelled: bool) {
        if cancelled
            && self.recording_slot_added
            && let Some(id) = &self.recording_binding_id
            && let Some(b) = config.hotkeys.bindings.iter_mut().find(|b| b.id == *id)
            && b.chord_at(self.recording_slot)
                .is_some_and(|s| s.trim().is_empty())
        {
            b.remove_chord_at(self.recording_slot);
        }
        self.recording_binding_id = None;
        self.recording_slot = 0;
        self.recording_slot_added = false;
        self.fallback_recorder.reset();
        self.fallback_down.clear();
        self.fallback_preview = None;
    }
}

/// Maps `egui::Key` fallback events into [`HotkeyKey`] when no OS-level raw key event
/// populated `snap.recorded_hotkey_chord` (e.g. headless tests or generic backends).
fn egui_key_to_hotkey_key(key: egui::Key) -> Option<HotkeyKey> {
    use egui::Key;
    Some(match key {
        Key::A => HotkeyKey::Letter(b'A'),
        Key::B => HotkeyKey::Letter(b'B'),
        Key::C => HotkeyKey::Letter(b'C'),
        Key::D => HotkeyKey::Letter(b'D'),
        Key::E => HotkeyKey::Letter(b'E'),
        Key::F => HotkeyKey::Letter(b'F'),
        Key::G => HotkeyKey::Letter(b'G'),
        Key::H => HotkeyKey::Letter(b'H'),
        Key::I => HotkeyKey::Letter(b'I'),
        Key::J => HotkeyKey::Letter(b'J'),
        Key::K => HotkeyKey::Letter(b'K'),
        Key::L => HotkeyKey::Letter(b'L'),
        Key::M => HotkeyKey::Letter(b'M'),
        Key::N => HotkeyKey::Letter(b'N'),
        Key::O => HotkeyKey::Letter(b'O'),
        Key::P => HotkeyKey::Letter(b'P'),
        Key::Q => HotkeyKey::Letter(b'Q'),
        Key::R => HotkeyKey::Letter(b'R'),
        Key::S => HotkeyKey::Letter(b'S'),
        Key::T => HotkeyKey::Letter(b'T'),
        Key::U => HotkeyKey::Letter(b'U'),
        Key::V => HotkeyKey::Letter(b'V'),
        Key::W => HotkeyKey::Letter(b'W'),
        Key::X => HotkeyKey::Letter(b'X'),
        Key::Y => HotkeyKey::Letter(b'Y'),
        Key::Z => HotkeyKey::Letter(b'Z'),
        Key::Num0 => HotkeyKey::Digit(b'0'),
        Key::Num1 => HotkeyKey::Digit(b'1'),
        Key::Num2 => HotkeyKey::Digit(b'2'),
        Key::Num3 => HotkeyKey::Digit(b'3'),
        Key::Num4 => HotkeyKey::Digit(b'4'),
        Key::Num5 => HotkeyKey::Digit(b'5'),
        Key::Num6 => HotkeyKey::Digit(b'6'),
        Key::Num7 => HotkeyKey::Digit(b'7'),
        Key::Num8 => HotkeyKey::Digit(b'8'),
        Key::Num9 => HotkeyKey::Digit(b'9'),
        Key::F1 => HotkeyKey::Fn(1),
        Key::F2 => HotkeyKey::Fn(2),
        Key::F3 => HotkeyKey::Fn(3),
        Key::F4 => HotkeyKey::Fn(4),
        Key::F5 => HotkeyKey::Fn(5),
        Key::F6 => HotkeyKey::Fn(6),
        Key::F7 => HotkeyKey::Fn(7),
        Key::F8 => HotkeyKey::Fn(8),
        Key::F9 => HotkeyKey::Fn(9),
        Key::F10 => HotkeyKey::Fn(10),
        Key::F11 => HotkeyKey::Fn(11),
        Key::F12 => HotkeyKey::Fn(12),
        Key::F13 => HotkeyKey::Fn(13),
        Key::F14 => HotkeyKey::Fn(14),
        Key::F15 => HotkeyKey::Fn(15),
        Key::F16 => HotkeyKey::Fn(16),
        Key::F17 => HotkeyKey::Fn(17),
        Key::F18 => HotkeyKey::Fn(18),
        Key::F19 => HotkeyKey::Fn(19),
        Key::F20 => HotkeyKey::Fn(20),
        Key::F21 => HotkeyKey::Fn(21),
        Key::F22 => HotkeyKey::Fn(22),
        Key::F23 => HotkeyKey::Fn(23),
        Key::F24 => HotkeyKey::Fn(24),
        Key::Insert => HotkeyKey::Insert,
        Key::Delete => HotkeyKey::Delete,
        Key::Home => HotkeyKey::Home,
        Key::End => HotkeyKey::End,
        Key::PageUp => HotkeyKey::PageUp,
        Key::PageDown => HotkeyKey::PageDown,
        Key::ArrowUp => HotkeyKey::Up,
        Key::ArrowDown => HotkeyKey::Down,
        Key::ArrowLeft => HotkeyKey::Left,
        Key::ArrowRight => HotkeyKey::Right,
        Key::Space => HotkeyKey::Space,
        Key::Tab => HotkeyKey::Tab,
        Key::Enter => HotkeyKey::Enter,
        Key::Backspace => HotkeyKey::Backspace,
        Key::Backtick => HotkeyKey::Backquote,
        Key::Minus => HotkeyKey::Minus,
        Key::Equals => HotkeyKey::Equal,
        Key::OpenBracket => HotkeyKey::BracketLeft,
        Key::CloseBracket => HotkeyKey::BracketRight,
        Key::Backslash => HotkeyKey::Backslash,
        Key::Semicolon => HotkeyKey::Semicolon,
        Key::Quote => HotkeyKey::Quote,
        Key::Comma => HotkeyKey::Comma,
        Key::Period => HotkeyKey::Period,
        Key::Slash => HotkeyKey::Slash,
        _ => return None,
    })
}

fn format_default_action_name(
    action: &HotkeyAction,
    workspace: &HudWorkspace,
    lang: UiLanguage,
) -> String {
    let base = lang.hotkey_action_label(action.kind_id());
    match action {
        HotkeyAction::SwitchHudProfile { profile_id } if !profile_id.is_empty() => {
            let pname = workspace
                .profiles
                .iter()
                .find(|p| p.id == *profile_id)
                .map_or(profile_id.as_str(), |p| {
                    lang.template_meta(&p.id)
                        .map_or(p.name.as_str(), |(n, _)| n)
                });
            format!("{base} · {pname}")
        }
        HotkeyAction::ToggleAtomicNode { node_id } if !node_id.is_empty() => {
            let nname = workspace
                .active_profile()
                .nodes
                .iter()
                .find(|n| n.id == *node_id)
                .map_or(node_id.as_str(), |n| n.name.as_str());
            format!("{base} · {nname}")
        }
        HotkeyAction::AdjustHudOpacity { delta_pct } => {
            if *delta_pct > 0 {
                format!("{base} (+{delta_pct}%)")
            } else {
                format!("{base} ({delta_pct}%)")
            }
        }
        HotkeyAction::CaptureScoreboard {
            force_refresh: true,
        } => {
            format!("{base} (Force)")
        }
        HotkeyAction::CommanderPing { action, sector, .. } => {
            let cmd_t = &lang.text().commander;
            let act_lbl = commander_kind_label(*action, cmd_t);
            if sector.trim().is_empty() {
                format!("{base} · {act_lbl}")
            } else {
                format!("{base} · {act_lbl} {}", sector.trim())
            }
        }
        _ => base.to_owned(),
    }
}

fn format_binding_display_name(
    binding: &HotkeyBinding,
    workspace: &HudWorkspace,
    lang: UiLanguage,
) -> String {
    if !binding.label.trim().is_empty() {
        return binding.label.trim().to_owned();
    }
    format_default_action_name(&binding.action, workspace, lang)
}

const fn commander_kind_label(
    kind: CommanderActionKind,
    cmd_t: &overlay_core::i18n::CommanderText,
) -> &'static str {
    match kind {
        CommanderActionKind::AcceptPlan => cmd_t.accept_plan,
        CommanderActionKind::OwnPlan => cmd_t.own_plan,
        CommanderActionKind::RefreshScout => cmd_t.refresh_scout,
        CommanderActionKind::Ping => cmd_t.ping,
        CommanderActionKind::ResetMatch => cmd_t.reset_match,
    }
}

fn trigger_short_badge(trigger: HotkeyTrigger, lang: UiLanguage) -> Option<String> {
    let ht = &lang.text().hotkeys;
    match trigger {
        HotkeyTrigger::OnPress => None,
        HotkeyTrigger::OnRelease => Some(ht.trigger_rel_short.to_owned()),
        HotkeyTrigger::Hold { hold_ms } => Some(format!("{} {hold_ms}ms", ht.trigger_hold_short)),
        HotkeyTrigger::DoubleTap { .. } => Some(ht.trigger_dt_short.to_owned()),
        HotkeyTrigger::WhileHeld => Some(ht.trigger_wh_short.to_owned()),
    }
}

const fn scope_short_badge(scope: HotkeyScope, lang: UiLanguage) -> Option<&'static str> {
    let ht = &lang.text().hotkeys;
    match scope {
        HotkeyScope::Global => None,
        HotkeyScope::WarThunderFocused => Some(ht.scope_wt_short),
        HotkeyScope::InBattle => Some(ht.scope_battle_short),
        HotkeyScope::InHangar => Some(ht.scope_hangar_short),
    }
}

fn paint_micro_pill(ui: &mut egui::Ui, text: &str, text_color: Color32, fill: Color32) {
    let font = font_mono(9.5);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, text_color);
    let w = (galley.size().x + 8.0).max(20.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 16.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, CornerRadius::same(2), fill);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, with_alpha(text_color, 0.35)),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(
            Pos2::new(
                rect.center().x - galley.size().x * 0.5,
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            text_color,
        );
    }
}

/// Interactive response from a single chord keycap pill.
#[derive(Debug, Clone, Copy)]
struct ChordPillAction {
    clicked_body: bool,
    right_clicked_body: bool,
    clicked_remove: bool,
    rect: Rect,
}

/// Auto-sized tactile keycap pill showing a chord (with optional inline `×` remove button).
#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
fn chord_keycap_pill(
    ui: &mut egui::Ui,
    id_salt: (&str, usize),
    text: &str,
    is_recording: bool,
    is_bound: bool,
    has_conflict: bool,
    show_remove: bool,
    body_tip: &str,
    remove_tip: &str,
) -> ChordPillAction {
    let fg = if is_recording || has_conflict || is_bound {
        COLOR_TEXT_BRIGHT
    } else {
        COLOR_DIM
    };
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font_mono(10.5), fg);
    let body_w = (galley.size().x + 14.0).clamp(36.0, 210.0);
    let remove_w = if show_remove { 16.0_f32 } else { 0.0 };
    let total_w = body_w + remove_w;
    let h = 21.0_f32;

    let (full_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, h), Sense::hover());
    let body_rect = Rect::from_min_size(full_rect.min, Vec2::new(body_w, h));
    let remove_rect = Rect::from_min_size(
        Pos2::new(full_rect.min.x + body_w, full_rect.min.y),
        Vec2::new(remove_w, h),
    );

    let body_id = ui.make_persistent_id(("hk_pill_body", id_salt.0, id_salt.1));
    let body_resp = ui
        .interact(body_rect, body_id, Sense::click())
        .on_hover_text(body_tip);
    if body_resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let remove_resp = if show_remove {
        let rem_id = ui.make_persistent_id(("hk_pill_rem", id_salt.0, id_salt.1));
        let r = ui
            .interact(remove_rect, rem_id, Sense::click())
            .on_hover_text(remove_tip);
        if r.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        Some(r)
    } else {
        None
    };

    if ui.is_rect_visible(full_rect) {
        let body_hov = body_resp.hovered();
        let rem_hov = remove_resp.as_ref().is_some_and(egui::Response::hovered);
        let (fill, border, text_col) = if is_recording {
            (with_alpha(COLOR_GOLD, 0.18), COLOR_GOLD, COLOR_TEXT_BRIGHT)
        } else if has_conflict {
            (with_alpha(COLOR_WARN, 0.14), COLOR_WARN, COLOR_TEXT_BRIGHT)
        } else if body_hov {
            (BTN_FILL_HOVER, BTN_BORDER_HOVER, COLOR_TEXT_BRIGHT)
        } else if is_bound {
            (BTN_FILL, BTN_BORDER_REST, COLOR_TEXT_BRIGHT)
        } else {
            (BG_WELL, BORDER_WELL_SUBTLE, COLOR_DIM)
        };

        ui.painter()
            .rect_filled(full_rect, CornerRadius::same(2), fill);

        if show_remove {
            if rem_hov {
                ui.painter().rect_filled(
                    remove_rect.shrink(1.0),
                    CornerRadius {
                        nw: 0,
                        sw: 0,
                        ne: 2,
                        se: 2,
                    },
                    BG_DANGER_HOVER_SOFT,
                );
            }
            ui.painter().line_segment(
                [
                    Pos2::new(remove_rect.min.x, full_rect.min.y + 3.0),
                    Pos2::new(remove_rect.min.x, full_rect.max.y - 3.0),
                ],
                Stroke::new(1.0_f32, with_alpha(border, 0.45)),
            );
            let x_col = if rem_hov { COLOR_DANGER } else { COLOR_MUTED };
            let c = remove_rect.center();
            let d = 2.8_f32;
            ui.painter().line_segment(
                [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                Stroke::new(1.2_f32, x_col),
            );
            ui.painter().line_segment(
                [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                Stroke::new(1.2_f32, x_col),
            );
        }

        ui.painter().rect_stroke(
            full_rect,
            CornerRadius::same(2),
            Stroke::new(if is_recording { 1.4_f32 } else { 1.0_f32 }, border),
            egui::StrokeKind::Inside,
        );

        let clip = body_rect.shrink2(Vec2::new(4.0, 0.0));
        let text_galley = ui
            .painter()
            .layout_no_wrap(text.to_owned(), font_mono(10.5), text_col);
        ui.painter().with_clip_rect(clip).galley(
            Pos2::new(
                (body_rect.center().x - text_galley.size().x * 0.5).max(clip.min.x),
                body_rect.center().y - text_galley.size().y * 0.5,
            ),
            text_galley,
            text_col,
        );
    }

    ChordPillAction {
        clicked_body: body_resp.clicked(),
        right_clicked_body: body_resp.secondary_clicked(),
        clicked_remove: remove_resp.is_some_and(|r| r.clicked()),
        rect: full_rect,
    }
}

/// Crisp vector mini-keyboard button (never relies on missing Unicode icon glyphs).
fn keyboard_picker_icon_button(ui: &mut egui::Ui, active: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(22.0, 21.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let (fill, border, fg) = if active {
            (BG_CHIP_ACTIVE, COLOR_UI_ACCENT, COLOR_TEXT_BRIGHT)
        } else if resp.hovered() {
            (BTN_FILL_HOVER, BTN_BORDER_HOVER, COLOR_TEXT_BRIGHT)
        } else {
            (BTN_FILL, BTN_BORDER_REST, COLOR_LABEL)
        };
        ui.painter().rect_filled(rect, CornerRadius::same(2), fill);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
        // Paint tiny geometric keyboard silhouette (frame + 2 rows of keys + spacebar).
        let kb = Rect::from_center_size(rect.center(), Vec2::new(13.0, 9.0));
        ui.painter().rect_stroke(
            kb,
            CornerRadius::same(1),
            Stroke::new(1.0_f32, fg),
            egui::StrokeKind::Inside,
        );
        for row in 0_u8..2 {
            let y = kb.min.y + 2.5 + f32::from(row) * 2.2;
            for col in 0_u8..4 {
                let x = kb.min.x + 2.2 + f32::from(col) * 2.5;
                ui.painter().rect_filled(
                    Rect::from_min_size(Pos2::new(x, y), Vec2::new(1.4, 1.2)),
                    CornerRadius::ZERO,
                    fg,
                );
            }
        }
        ui.painter().line_segment(
            [
                Pos2::new(kb.min.x + 3.0, kb.max.y - 2.0),
                Pos2::new(kb.max.x - 3.0, kb.max.y - 2.0),
            ],
            Stroke::new(1.1_f32, fg),
        );
    }
    resp
}

/// Captures a live multi-key chord either from the OS host (`snap.recorded_hotkey_chord`) or via
/// `egui` fallback keyboard/pointer events while `state.recording_binding_id` is active.
fn poll_live_recorder(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    state: &mut HotkeysTabState,
    actions: &mut Vec<UiAction>,
) {
    let Some(target_id) = state.recording_binding_id.clone() else {
        if snap.hotkey_recording {
            actions.push(UiAction::SetHotkeyRecording(false));
        }
        return;
    };

    if !snap.hotkey_recording {
        actions.push(UiAction::SetHotkeyRecording(true));
    }

    // 1. Prefer raw physical multi-key capture from the active OS host.
    if snap.recorded_hotkey_cancelled {
        state.stop_recording(config, true);
        actions.push(UiAction::SetHotkeyRecording(false));
        actions.push(UiAction::ClearRecordedHotkey);
        return;
    }
    if let Some(chord) = snap.recorded_hotkey_chord.clone() {
        let slot = state.recording_slot;
        apply_recorded_chord(config, state, &target_id, slot, &chord);
        state.stop_recording(config, false);
        actions.push(UiAction::SetHotkeyRecording(false));
        actions.push(UiAction::ClearRecordedHotkey);
        return;
    }

    // 2. Fallback: capture multi-key chords directly from `egui` events (headless tests / generic hosts).
    let mut esc_down = false;
    let mut live_mods = egui::Modifiers::NONE;
    ctx.input(|input| {
        live_mods = input.modifiers;
        esc_down = input.key_down(egui::Key::Escape);
        for ev in &input.events {
            match ev {
                egui::Event::Key {
                    key: egui::Key::Escape,
                    pressed: true,
                    ..
                } => {
                    esc_down = true;
                }
                egui::Event::Key {
                    key,
                    physical_key,
                    pressed,
                    ..
                } => {
                    let chosen = physical_key.unwrap_or(*key);
                    if let Some(hk) = egui_key_to_hotkey_key(chosen) {
                        if *pressed {
                            state.fallback_down.insert(hk);
                        } else {
                            state.fallback_down.remove(&hk);
                        }
                    }
                }
                egui::Event::PointerButton {
                    button, pressed, ..
                } => {
                    let hk = match button {
                        egui::PointerButton::Middle => Some(HotkeyKey::MouseMiddle),
                        egui::PointerButton::Extra1 => Some(HotkeyKey::MouseBack),
                        egui::PointerButton::Extra2 => Some(HotkeyKey::MouseForward),
                        _ => None,
                    };
                    if let Some(hk) = hk {
                        if *pressed {
                            state.fallback_down.insert(hk);
                        } else {
                            state.fallback_down.remove(&hk);
                        }
                    }
                }
                _ => {}
            }
        }
    });

    let mut down_keys: Vec<HotkeyKey> = state.fallback_down.iter().copied().collect();
    if live_mods.ctrl {
        down_keys.push(HotkeyKey::Ctrl);
    }
    if live_mods.alt {
        down_keys.push(HotkeyKey::Alt);
    }
    if live_mods.shift {
        down_keys.push(HotkeyKey::Shift);
    }
    if live_mods.mac_cmd {
        down_keys.push(HotkeyKey::Super);
    }

    match state.fallback_recorder.update(true, &down_keys, esc_down) {
        RecorderStep::NoChange => {}
        RecorderStep::PreviewChanged(p) => {
            state.fallback_preview = p;
        }
        RecorderStep::Cancelled => {
            state.stop_recording(config, true);
            actions.push(UiAction::SetHotkeyRecording(false));
            actions.push(UiAction::ClearRecordedHotkey);
        }
        RecorderStep::Committed(chord) => {
            let slot = state.recording_slot;
            apply_recorded_chord(config, state, &target_id, slot, &chord);
            state.stop_recording(config, false);
            actions.push(UiAction::SetHotkeyRecording(false));
            actions.push(UiAction::ClearRecordedHotkey);
        }
    }
}

fn apply_recorded_chord(
    config: &mut ClientConfig,
    state: &mut HotkeysTabState,
    binding_id: &str,
    slot: usize,
    chord: &HotkeyChord,
) {
    let canonical = chord.format_canonical();
    config.hotkeys.custom_bindings_configured = true;
    if let Some(b) = config
        .hotkeys
        .bindings
        .iter_mut()
        .find(|b| b.id == binding_id)
    {
        if b.chord_count() == 0 {
            b.add_chord(&canonical);
        } else {
            b.set_chord_at(slot, &canonical);
        }
        b.enabled = true;
        b.clamp();
    }
    if let Some(picker) = state.picker.as_mut()
        && picker.binding_id == binding_id
    {
        picker.manual_draft = canonical;
    }
    config.hotkeys.sync_legacy_mirrors();
}

/// Renders the dedicated **Hotkeys** tab inside the Settings modal.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_hotkeys_tab(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    workspace: &HudWorkspace,
    lang: UiLanguage,
    state: &mut HotkeysTabState,
    actions: &mut Vec<UiAction>,
    interactive_rects: &mut Vec<Rect>,
) {
    let ht = &lang.text().hotkeys;

    poll_live_recorder(ui.ctx(), snap, config, state, actions);

    // ── Top Toolbar: Search + Add Binding + Reset Defaults ──
    let full_w = ui.available_width().max(260.0);
    ui.horizontal(|ui| {
        ui.set_min_width(full_w);
        ui.spacing_mut().item_spacing.x = 6.0;
        let search_w = (full_w - 208.0).clamp(110.0, 240.0);
        wt_text_input(ui, &mut state.search, ht.search_placeholder, search_w);

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            if wt_small_button(ui, ht.reset_defaults_btn, WtButtonTone::GhostDanger)
                .on_hover_text(ht.reset_defaults_tip)
                .clicked()
            {
                config.hotkeys.reset_to_defaults();
                state.cancel_transient_modes();
                actions.push(UiAction::SetHotkeyRecording(false));
            }
            if wt_small_button(ui, ht.add_binding_btn, WtButtonTone::PrimaryBlue)
                .on_hover_text(ht.add_binding_tip)
                .clicked()
            {
                let new_id = next_custom_binding_id(&config.hotkeys.bindings);
                let default_action = match state.filter {
                    CategoryFilter::Hud => HotkeyAction::CycleHudProfileNext,
                    CategoryFilter::Widgets => HotkeyAction::ToggleMinimap,
                    CategoryFilter::AudioSession => HotkeyAction::ToggleAudioMute,
                    CategoryFilter::Commander => HotkeyAction::CommanderPing {
                        action: CommanderActionKind::Ping,
                        sector: String::new(),
                        note: String::new(),
                    },
                    CategoryFilter::All | CategoryFilter::Core => HotkeyAction::OpenHudStudio,
                };
                config.hotkeys.custom_bindings_configured = true;
                config.hotkeys.bindings.push(HotkeyBinding {
                    id: new_id.clone(),
                    enabled: true,
                    chord: String::new(),
                    extra_chords: Vec::new(),
                    trigger: HotkeyTrigger::OnPress,
                    scope: HotkeyScope::Global,
                    action: default_action,
                    label: String::new(),
                });
                state.expanded_binding_id = Some(new_id.clone());
                state.start_recording(new_id, 0, false);
                state.search.clear();
                actions.push(UiAction::SetHotkeyRecording(true));
            }
        });
    });

    ui.add_space(6.0);

    // ── Category Filter Chips + Active Input Engine Pill ──
    ui.horizontal(|ui| {
        ui.set_min_width(full_w);
        ui.spacing_mut().item_spacing.x = 4.0;
        let filters = [
            (CategoryFilter::All, ht.cat_all),
            (CategoryFilter::Core, ht.cat_core),
            (CategoryFilter::Hud, ht.cat_hud),
            (CategoryFilter::Widgets, ht.cat_widgets),
            (CategoryFilter::AudioSession, ht.cat_audio_session),
            (CategoryFilter::Commander, ht.cat_commander),
        ];
        for (cat, lbl) in filters {
            let mut active = state.filter == cat;
            if wt_toggle_chip(ui, &mut active, lbl) {
                state.filter = cat;
            }
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (eng_lbl, eng_tip, eng_col) = engine_badge_info(snap, config, lang);
            let font = font_mono(9.5);
            let galley = ui
                .painter()
                .layout_no_wrap(eng_lbl.to_owned(), font, eng_col);
            let (rect, resp) =
                ui.allocate_exact_size(Vec2::new(galley.size().x + 8.0, 18.0), Sense::hover());
            if ui.is_rect_visible(rect) {
                ui.painter()
                    .rect_filled(rect, CornerRadius::same(2), BG_BADGE_SUBTLE);
                ui.painter().rect_stroke(
                    rect,
                    CornerRadius::same(2),
                    Stroke::new(1.0_f32, with_alpha(eng_col, 0.35)),
                    egui::StrokeKind::Inside,
                );
                ui.painter().galley(
                    Pos2::new(
                        rect.center().x - galley.size().x * 0.5,
                        rect.center().y - galley.size().y * 0.5,
                    ),
                    galley,
                    eng_col,
                );
            }
            resp.on_hover_text(eng_tip);
        });
    });

    ui.add_space(6.0);
    let rule_rect = ui
        .allocate_exact_size(Vec2::new(full_w, 1.0), Sense::hover())
        .0;
    ui.painter().line_segment(
        [
            Pos2::new(rule_rect.min.x, rule_rect.min.y),
            Pos2::new(rule_rect.max.x, rule_rect.min.y),
        ],
        Stroke::new(1.0_f32, BORDER_RULE),
    );
    ui.add_space(2.0);

    // ── Precompute Conflicts & Display Names ──
    let conflicts = find_conflicts(&config.hotkeys.bindings);
    let mut conflict_map: HashMap<usize, Vec<usize>> = HashMap::new();
    for (a, b) in conflicts {
        conflict_map.entry(a).or_default().push(b);
        conflict_map.entry(b).or_default().push(a);
    }

    let names: Vec<String> = config
        .hotkeys
        .bindings
        .iter()
        .map(|b| format_binding_display_name(b, workspace, lang))
        .collect();

    let query = state.search.trim().to_ascii_lowercase();
    let visible_indices: Vec<usize> = config
        .hotkeys
        .bindings
        .iter()
        .enumerate()
        .filter(|(idx, b)| {
            if !state.filter.matches(b.action.category()) {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            names[*idx].to_ascii_lowercase().contains(&query)
                || b.chord.to_ascii_lowercase().contains(&query)
                || b.extra_chords
                    .iter()
                    .any(|c| c.to_ascii_lowercase().contains(&query))
                || b.id.to_ascii_lowercase().contains(&query)
        })
        .map(|(idx, _)| idx)
        .collect();

    if visible_indices.is_empty() {
        ui.add_space(16.0);
        ui.label(rt_ui(ht.empty_list_hint, 12.0, COLOR_MUTED));
        return;
    }

    let live_preview_text = snap
        .recording_hotkey_preview
        .as_ref()
        .or(state.fallback_preview.as_ref())
        .map_or_else(
            || ht.press_keys_prompt.to_owned(),
            HotkeyChord::format_canonical,
        );

    let mut delete_id: Option<String> = None;
    let mut duplicate_idx: Option<usize> = None;
    let mut mut_dirty = false;

    for idx in visible_indices {
        let binding_id = config.hotkeys.bindings[idx].id.clone();
        let is_recording_binding =
            state.recording_binding_id.as_deref() == Some(binding_id.as_str());
        let is_expanded = state.expanded_binding_id.as_deref() == Some(binding_id.as_str());
        let is_picker_open = state
            .picker
            .as_ref()
            .is_some_and(|p| p.binding_id == binding_id);
        let peer_conflicts = conflict_map.get(&idx);
        let has_conflict = peer_conflicts.is_some();

        let conflict_tooltip = peer_conflicts.map(|peers| {
            let list: Vec<&str> = peers
                .iter()
                .filter_map(|&p| names.get(p).map(String::as_str))
                .collect();
            format!("{}: {}", ht.conflict_tip_prefix, list.join(", "))
        });

        let parsed_chords = config.hotkeys.bindings[idx].parsed_chords();
        let show_gameplay_warn = config.hotkeys.bindings[idx].enabled
            && config.hotkeys.bindings[idx].scope == HotkeyScope::Global
            && matches!(
                config.hotkeys.bindings[idx].trigger,
                HotkeyTrigger::OnPress | HotkeyTrigger::OnRelease
            )
            && parsed_chords
                .iter()
                .any(HotkeyChord::is_single_common_gameplay_key);

        // ── Unified Single-Line Binding Row (Toggle + Name + All Trigger Chords + Add + Picker + Expand) ──
        let bg_slot = ui.painter().add(egui::Shape::Noop);
        let inner_w = (full_w - 8.0).max(240.0);
        let row_resp = egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .inner_margin(egui::Margin::symmetric(4, 4))
            .show(ui, |ui| {
                ui.set_min_width(inner_w);
                ui.set_max_width(inner_w);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    // Enable toggle
                    ui.add_space(0.0);
                    let enabled_changed =
                        wt_toggle_switch(ui, &mut config.hotkeys.bindings[idx].enabled)
                            .on_hover_text(ht.enable_tip)
                            .changed();
                    if enabled_changed {
                        mut_dirty = true;
                    }

                    // Split row: Left (Title + micro badges) | Right (ALL trigger chords + actions)
                    let left_w = (inner_w * 0.39).clamp(136.0, 206.0);
                    let right_w = (inner_w - left_w - 44.0).max(150.0);

                    // Left: Name (double-click to rename inline) + trigger/scope/conflict pills
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_w, 21.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_max_width(left_w);
                            ui.spacing_mut().item_spacing.x = 4.0;

                            let is_renaming = state
                                .renaming
                                .as_ref()
                                .is_some_and(|(id, _, _)| *id == binding_id);

                            if is_renaming {
                                if let Some((_, draft, needs_focus)) = state.renaming.as_mut() {
                                    let te_id = ui.make_persistent_id(("hk_rename", &binding_id));
                                    let te_resp = ui.add(
                                        egui::TextEdit::singleline(draft)
                                            .id(te_id)
                                            .desired_width((left_w - 4.0).max(90.0))
                                            .font(font_ui(12.0))
                                            .text_color(COLOR_TEXT_BRIGHT)
                                            .hint_text(format_default_action_name(
                                                &config.hotkeys.bindings[idx].action,
                                                workspace,
                                                lang,
                                            )),
                                    );
                                    if *needs_focus {
                                        te_resp.request_focus();
                                        if let Some(mut te_state) =
                                            egui::TextEdit::load_state(ui.ctx(), te_id)
                                        {
                                            let len = draft.chars().count();
                                            te_state.cursor.set_char_range(Some(
                                                egui::text::CCursorRange::two(
                                                    egui::text::CCursor::new(0),
                                                    egui::text::CCursor::new(len),
                                                ),
                                            ));
                                            te_state.store(ui.ctx(), te_id);
                                        }
                                        *needs_focus = false;
                                    }
                                    let esc_pressed =
                                        ui.input(|i| i.key_pressed(egui::Key::Escape));
                                    let enter_pressed =
                                        ui.input(|i| i.key_pressed(egui::Key::Enter));
                                    if esc_pressed {
                                        state.renaming = None;
                                    } else if enter_pressed || te_resp.lost_focus() {
                                        let trimmed = draft.trim().to_owned();
                                        let auto_name = format_default_action_name(
                                            &config.hotkeys.bindings[idx].action,
                                            workspace,
                                            lang,
                                        );
                                        if trimmed.is_empty() || trimmed == auto_name {
                                            config.hotkeys.bindings[idx].label.clear();
                                        } else {
                                            config.hotkeys.bindings[idx].label = trimmed;
                                        }
                                        mut_dirty = true;
                                        state.renaming = None;
                                    }
                                }
                            } else {
                                let name_col = if config.hotkeys.bindings[idx].enabled {
                                    COLOR_TEXT
                                } else {
                                    COLOR_DIM
                                };
                                let lbl_resp = ui
                                    .add(
                                        egui::Label::new(rt_ui(&names[idx], 12.0, name_col))
                                            .truncate()
                                            .sense(Sense::click()),
                                    )
                                    .on_hover_text(ht.rename_double_click_tip);
                                if lbl_resp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
                                }
                                if lbl_resp.double_clicked() {
                                    let initial =
                                        if config.hotkeys.bindings[idx].label.trim().is_empty() {
                                            names[idx].clone()
                                        } else {
                                            config.hotkeys.bindings[idx].label.clone()
                                        };
                                    state.renaming = Some((binding_id.clone(), initial, true));
                                    if is_recording_binding {
                                        state.stop_recording(config, true);
                                        actions.push(UiAction::SetHotkeyRecording(false));
                                    }
                                }

                                if let Some(tb) =
                                    trigger_short_badge(config.hotkeys.bindings[idx].trigger, lang)
                                {
                                    paint_micro_pill(
                                        ui,
                                        &tb,
                                        COLOR_UI_ACCENT_BRIGHT,
                                        with_alpha(COLOR_UI_ACCENT, 0.14),
                                    );
                                }
                                if let Some(sb) =
                                    scope_short_badge(config.hotkeys.bindings[idx].scope, lang)
                                {
                                    paint_micro_pill(ui, sb, COLOR_LABEL, BG_BADGE_SUBTLE);
                                }
                                if let Some(tip) = &conflict_tooltip {
                                    let badge_resp = ui
                                        .scope(|ui| {
                                            paint_micro_pill(
                                                ui,
                                                ht.conflict_badge,
                                                COLOR_WARN,
                                                with_alpha(COLOR_WARN, 0.16),
                                            );
                                        })
                                        .response;
                                    badge_resp.on_hover_text(tip);
                                } else if show_gameplay_warn {
                                    let (w_rect, w_resp) = ui
                                        .allocate_exact_size(Vec2::new(14.0, 16.0), Sense::hover());
                                    if ui.is_rect_visible(w_rect) {
                                        ui.painter().text(
                                            w_rect.center(),
                                            Align2::CENTER_CENTER,
                                            "!",
                                            font_mono(11.0),
                                            COLOR_WARN,
                                        );
                                    }
                                    w_resp.on_hover_text(ht.gameplay_key_warn_tip);
                                }
                            }
                        },
                    );

                    // Right: ONE unified area holding ALL trigger chords + Add (+) + Key Picker + Expand (>)
                    ui.allocate_ui_with_layout(
                        Vec2::new(right_w, 21.0),
                        egui::Layout::right_to_left(egui::Align::Min),
                        |ui| {
                            ui.set_max_width(right_w);
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);

                            // Fixed right-edge controls: [>] [⌨] [+]
                            let expand_lbl = if is_expanded { "v" } else { ">" };
                            let expand_tone = if is_expanded {
                                WtButtonTone::PrimaryBlue
                            } else {
                                WtButtonTone::Standard
                            };
                            if wt_small_button(ui, expand_lbl, expand_tone)
                                .on_hover_text(ht.configure_tip)
                                .clicked()
                            {
                                state.expanded_binding_id = if is_expanded {
                                    None
                                } else {
                                    Some(binding_id.clone())
                                };
                            }

                            let picker_btn_resp = keyboard_picker_icon_button(ui, is_picker_open)
                                .on_hover_text(ht.key_picker_tip);
                            if picker_btn_resp.clicked() {
                                if is_picker_open {
                                    state.picker = None;
                                } else {
                                    if state.recording_binding_id.is_some() {
                                        state.stop_recording(config, true);
                                        actions.push(UiAction::SetHotkeyRecording(false));
                                    }
                                    let initial_draft = config.hotkeys.bindings[idx]
                                        .chord_at(0)
                                        .unwrap_or("")
                                        .to_owned();
                                    state.picker = Some(KeyPickerState {
                                        binding_id: binding_id.clone(),
                                        slot: 0,
                                        manual_draft: initial_draft,
                                        tab: PickerKeyTab::Letters,
                                        anchor_pos: picker_btn_resp.rect.left_bottom(),
                                        just_opened: true,
                                    });
                                }
                            }

                            if wt_small_button(ui, "+", WtButtonTone::Standard)
                                .on_hover_text(ht.add_chord_tip)
                                .clicked()
                            {
                                let new_slot = config.hotkeys.bindings[idx].add_chord("");
                                state.start_recording(binding_id.clone(), new_slot, true);
                                actions.push(UiAction::SetHotkeyRecording(true));
                                mut_dirty = true;
                            }

                            // Inline wrapping cluster of ALL trigger chord pills for this binding
                            let pills_w = (right_w - 82.0).max(80.0);
                            let raw_slots = config.hotkeys.bindings[idx].all_chords_raw();
                            let mut remove_slot: Option<usize> = None;

                            ui.allocate_ui_with_layout(
                                Vec2::new(pills_w, 21.0),
                                egui::Layout::right_to_left(egui::Align::Center)
                                    .with_main_wrap(true),
                                |ui| {
                                    ui.set_max_width(pills_w);
                                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);

                                    if raw_slots.is_empty() {
                                        let rec_here =
                                            is_recording_binding && state.recording_slot == 0;
                                        let text = if rec_here {
                                            live_preview_text.clone()
                                        } else {
                                            ht.unbound.to_owned()
                                        };
                                        let act = chord_keycap_pill(
                                            ui,
                                            (&binding_id, 0),
                                            &text,
                                            rec_here,
                                            false,
                                            false,
                                            false,
                                            ht.press_keys_tip,
                                            ht.remove_chord_tip,
                                        );
                                        if act.clicked_body {
                                            if rec_here {
                                                state.stop_recording(config, true);
                                                actions.push(UiAction::SetHotkeyRecording(false));
                                            } else {
                                                state.start_recording(binding_id.clone(), 0, false);
                                                actions.push(UiAction::SetHotkeyRecording(true));
                                            }
                                        } else if act.right_clicked_body {
                                            state.picker = Some(KeyPickerState {
                                                binding_id: binding_id.clone(),
                                                slot: 0,
                                                manual_draft: String::new(),
                                                tab: PickerKeyTab::Letters,
                                                anchor_pos: act.rect.left_bottom(),
                                                just_opened: true,
                                            });
                                        }
                                    } else {
                                        // Render in reverse inside right_to_left so visual order is slot 0, 1, 2...
                                        for (slot, raw) in raw_slots.iter().enumerate().rev() {
                                            let rec_here = is_recording_binding
                                                && state.recording_slot == slot;
                                            let parsed = HotkeyChord::parse(raw);
                                            let is_bound = parsed.is_some();
                                            let text = if rec_here {
                                                live_preview_text.clone()
                                            } else if let Some(c) = parsed {
                                                c.format_canonical()
                                            } else if raw.trim().is_empty() {
                                                ht.unbound.to_owned()
                                            } else {
                                                raw.clone()
                                            };
                                            let act = chord_keycap_pill(
                                                ui,
                                                (&binding_id, slot),
                                                &text,
                                                rec_here,
                                                is_bound,
                                                has_conflict && is_bound,
                                                is_bound || raw_slots.len() > 1,
                                                ht.press_keys_tip,
                                                ht.remove_chord_tip,
                                            );
                                            if act.clicked_remove {
                                                remove_slot = Some(slot);
                                            } else if act.clicked_body {
                                                if rec_here {
                                                    state.stop_recording(config, true);
                                                    actions
                                                        .push(UiAction::SetHotkeyRecording(false));
                                                } else {
                                                    state.start_recording(
                                                        binding_id.clone(),
                                                        slot,
                                                        false,
                                                    );
                                                    actions
                                                        .push(UiAction::SetHotkeyRecording(true));
                                                }
                                            } else if act.right_clicked_body {
                                                state.picker = Some(KeyPickerState {
                                                    binding_id: binding_id.clone(),
                                                    slot,
                                                    manual_draft: raw.clone(),
                                                    tab: PickerKeyTab::Letters,
                                                    anchor_pos: act.rect.left_bottom(),
                                                    just_opened: true,
                                                });
                                            }
                                        }
                                    }
                                },
                            );

                            if let Some(slot) = remove_slot {
                                if is_recording_binding && state.recording_slot == slot {
                                    state.stop_recording(config, false);
                                    actions.push(UiAction::SetHotkeyRecording(false));
                                }
                                config.hotkeys.bindings[idx].remove_chord_at(slot);
                                if let Some(picker) = state.picker.as_mut()
                                    && picker.binding_id == binding_id
                                {
                                    let count = config.hotkeys.bindings[idx].chord_count();
                                    picker.slot = picker.slot.min(count.saturating_sub(1));
                                    config.hotkeys.bindings[idx]
                                        .chord_at(picker.slot)
                                        .unwrap_or("")
                                        .clone_into(&mut picker.manual_draft);
                                }
                                mut_dirty = true;
                            }
                        },
                    );
                });
            });

        let r = row_resp.response.rect;
        if ui.rect_contains_pointer(r) || is_expanded || is_recording_binding || is_picker_open {
            ui.painter().set(
                bg_slot,
                egui::Shape::rect_filled(r, CornerRadius::ZERO, BG_ROW_HOVER),
            );
        }
        ui.painter().line_segment(
            [Pos2::new(r.min.x, r.max.y), Pos2::new(r.max.x, r.max.y)],
            Stroke::new(1.0_f32, with_alpha(BORDER_RULE, 0.45)),
        );

        // ── Inline Expanded Customization Drawer (Action, Trigger, Scope — NO duplicate key rows!) ──
        if is_expanded {
            let drawer_changed = render_binding_drawer(
                ui,
                &mut config.hotkeys.bindings[idx],
                workspace,
                lang,
                interactive_rects,
                &mut delete_id,
                &mut duplicate_idx,
                idx,
            );
            if drawer_changed {
                mut_dirty = true;
            }
        }
    }

    if let Some(src_idx) = duplicate_idx
        && let Some(src) = config.hotkeys.bindings.get(src_idx).cloned()
    {
        let new_id = next_custom_binding_id(&config.hotkeys.bindings);
        let mut copy = src;
        copy.id.clone_from(&new_id);
        copy.clear_all_chords();
        config.hotkeys.bindings.insert(src_idx + 1, copy);
        state.expanded_binding_id = Some(new_id.clone());
        state.start_recording(new_id, 0, false);
        actions.push(UiAction::SetHotkeyRecording(true));
        mut_dirty = true;
    }

    if let Some(del_id) = delete_id {
        if state.recording_binding_id.as_deref() == Some(del_id.as_str()) {
            state.stop_recording(config, false);
            actions.push(UiAction::SetHotkeyRecording(false));
        }
        if state.expanded_binding_id.as_deref() == Some(del_id.as_str()) {
            state.expanded_binding_id = None;
        }
        if state
            .renaming
            .as_ref()
            .is_some_and(|(id, _, _)| *id == del_id)
        {
            state.renaming = None;
        }
        if state
            .picker
            .as_ref()
            .is_some_and(|p| p.binding_id == del_id)
        {
            state.picker = None;
        }
        config.hotkeys.bindings.retain(|b| b.id != del_id);
        mut_dirty = true;
    }

    // ── Floating Interactive Key Combination Picker / Composer Popover ──
    if render_key_picker_popover(
        ui.ctx(),
        config,
        workspace,
        lang,
        state,
        &live_preview_text,
        actions,
        interactive_rects,
    ) {
        mut_dirty = true;
    }

    if mut_dirty {
        config.hotkeys.custom_bindings_configured = true;
        config.hotkeys.sync_legacy_mirrors();
    }

    // Keep transient state tidy.
    let rec_invalid = state
        .recording_binding_id
        .as_deref()
        .is_some_and(|rec_id| !config.hotkeys.bindings.iter().any(|b| b.id == rec_id));
    if rec_invalid {
        state.stop_recording(config, false);
        actions.push(UiAction::SetHotkeyRecording(false));
    }
    let picker_invalid = state.picker.as_ref().is_some_and(|picker| {
        !config
            .hotkeys
            .bindings
            .iter()
            .any(|b| b.id == picker.binding_id)
    });
    if picker_invalid {
        state.picker = None;
    }
}

/// Renders the floating Key Combination Picker popover where users can toggle ANY number of ANY
/// keys into a chord, type chord syntax directly, or manage multiple trigger chords for a binding.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn render_key_picker_popover(
    ctx: &egui::Context,
    config: &mut ClientConfig,
    workspace: &HudWorkspace,
    lang: UiLanguage,
    state: &mut HotkeysTabState,
    live_preview_text: &str,
    actions: &mut Vec<UiAction>,
    interactive_rects: &mut Vec<Rect>,
) -> bool {
    let Some(mut picker) = state.picker.clone() else {
        return false;
    };
    let Some(binding_idx) = config
        .hotkeys
        .bindings
        .iter()
        .position(|b| b.id == picker.binding_id)
    else {
        state.picker = None;
        return false;
    };

    let ht = &lang.text().hotkeys;
    let cmn = &lang.text().common;
    let mut dirty = false;
    let mut close_picker = false;

    let screen = ctx.screen_rect();
    let pop_w = 418.0_f32.min((screen.width() - 24.0).max(300.0));
    let desired_x = (picker.anchor_pos.x - pop_w + 26.0)
        .clamp(screen.min.x + 12.0, (screen.max.x - pop_w - 12.0).max(12.0));
    let desired_y = (picker.anchor_pos.y + 4.0).clamp(
        screen.min.y + 12.0,
        (screen.max.y - 310.0).max(screen.min.y + 12.0),
    );

    let binding_title =
        format_binding_display_name(&config.hotkeys.bindings[binding_idx], workspace, lang);
    let is_recording_this = state.recording_binding_id.as_deref()
        == Some(picker.binding_id.as_str())
        && state.recording_slot == picker.slot;

    let area_resp = egui::Area::new(egui::Id::new("hk_key_picker_popover"))
        .fixed_pos(Pos2::new(desired_x, desired_y))
        .order(egui::Order::Tooltip)
        .constrain(true)
        .show(ctx, |ui| {
            let shadow_slot = ui.painter().add(egui::Shape::Noop);
            let frame_resp = egui::Frame::new()
                .fill(BG_SETTINGS_CARD)
                .stroke(Stroke::new(1.0_f32, BORDER_CARD))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_min_width(pop_w - 20.0);
                    ui.set_max_width(pop_w - 20.0);
                    ui.spacing_mut().item_spacing = Vec2::new(5.0, 6.0);

                    // 1. Header: Title + binding name + close button
                    ui.horizontal(|ui| {
                        ui.label(rt_ui(ht.picker_title, 12.0, COLOR_TEXT_BRIGHT));
                        ui.label(rt_ui("·", 11.0, COLOR_DIM));
                        ui.add(
                            egui::Label::new(rt_ui(&binding_title, 11.0, COLOR_LABEL)).truncate(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if wt_close_button(ui).clicked() {
                                close_picker = true;
                            }
                        });
                    });

                    // 2. Trigger Chord Slot Strip (select between / add / remove trigger chords)
                    let raw_slots = config.hotkeys.bindings[binding_idx].all_chords_raw();
                    let mut remove_slot: Option<usize> = None;
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        if raw_slots.is_empty() {
                            let mut active = true;
                            let _ = wt_toggle_chip(ui, &mut active, "#1");
                        } else {
                            for (slot, raw) in raw_slots.iter().enumerate() {
                                let mut selected = picker.slot == slot;
                                let display = HotkeyChord::parse(raw).map_or_else(
                                    || {
                                        if raw.trim().is_empty() {
                                            format!("#{} {}", slot + 1, ht.unbound)
                                        } else {
                                            format!("#{} {}", slot + 1, raw.trim())
                                        }
                                    },
                                    |c| format!("#{} {}", slot + 1, c.format_canonical()),
                                );
                                if wt_toggle_chip(ui, &mut selected, &display) {
                                    picker.slot = slot;
                                    picker.manual_draft.clone_from(raw);
                                }
                                if raw_slots.len() > 1
                                    && picker.slot == slot
                                    && wt_small_button(ui, "×", WtButtonTone::GhostDanger)
                                        .on_hover_text(ht.remove_chord_tip)
                                        .clicked()
                                {
                                    remove_slot = Some(slot);
                                }
                            }
                        }
                        if wt_small_button(ui, ht.picker_add_chord_btn, WtButtonTone::Standard)
                            .on_hover_text(ht.add_chord_tip)
                            .clicked()
                        {
                            let new_slot = config.hotkeys.bindings[binding_idx].add_chord("");
                            picker.slot = new_slot;
                            picker.manual_draft.clear();
                            dirty = true;
                        }
                    });
                    if let Some(slot) = remove_slot {
                        config.hotkeys.bindings[binding_idx].remove_chord_at(slot);
                        let count = config.hotkeys.bindings[binding_idx].chord_count();
                        picker.slot = picker.slot.min(count.saturating_sub(1));
                        config.hotkeys.bindings[binding_idx]
                            .chord_at(picker.slot)
                            .unwrap_or("")
                            .clone_into(&mut picker.manual_draft);
                        dirty = true;
                    }

                    // 3. Direct Text Input + Apply + Record + Clear
                    let draft_valid = picker.manual_draft.trim().is_empty()
                        || HotkeyChord::parse(&picker.manual_draft).is_some();
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let input_w = (pop_w - 208.0).max(120.0);
                        let te_resp = wt_text_input(
                            ui,
                            &mut picker.manual_draft,
                            ht.manual_chord_placeholder,
                            input_w,
                        );
                        let apply_now = (te_resp.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                            || wt_small_button(ui, cmn.apply, WtButtonTone::Standard).clicked();
                        if apply_now && draft_valid {
                            if let Some(parsed) = HotkeyChord::parse(&picker.manual_draft) {
                                let canonical = parsed.format_canonical();
                                if config.hotkeys.bindings[binding_idx].chord_count() == 0 {
                                    config.hotkeys.bindings[binding_idx].add_chord(&canonical);
                                    picker.slot = 0;
                                } else {
                                    config.hotkeys.bindings[binding_idx]
                                        .set_chord_at(picker.slot, &canonical);
                                }
                                picker.manual_draft = canonical;
                            } else {
                                config.hotkeys.bindings[binding_idx].remove_chord_at(picker.slot);
                                let count = config.hotkeys.bindings[binding_idx].chord_count();
                                picker.slot = picker.slot.min(count.saturating_sub(1));
                                config.hotkeys.bindings[binding_idx]
                                    .chord_at(picker.slot)
                                    .unwrap_or("")
                                    .clone_into(&mut picker.manual_draft);
                            }
                            dirty = true;
                        }
                        let rec_tone = if is_recording_this {
                            WtButtonTone::PrimaryBlue
                        } else {
                            WtButtonTone::Standard
                        };
                        if wt_small_button(ui, ht.picker_record_btn, rec_tone)
                            .on_hover_text(ht.press_keys_tip)
                            .clicked()
                        {
                            if is_recording_this {
                                state.stop_recording(config, true);
                                actions.push(UiAction::SetHotkeyRecording(false));
                            } else {
                                state.start_recording(
                                    picker.binding_id.clone(),
                                    picker.slot,
                                    false,
                                );
                                actions.push(UiAction::SetHotkeyRecording(true));
                            }
                        }
                        if wt_small_button(ui, ht.picker_clear_btn, WtButtonTone::GhostDanger)
                            .clicked()
                        {
                            config.hotkeys.bindings[binding_idx].remove_chord_at(picker.slot);
                            let count = config.hotkeys.bindings[binding_idx].chord_count();
                            picker.slot = picker.slot.min(count.saturating_sub(1));
                            config.hotkeys.bindings[binding_idx]
                                .chord_at(picker.slot)
                                .unwrap_or("")
                                .clone_into(&mut picker.manual_draft);
                            dirty = true;
                        }
                    });
                    if !draft_valid {
                        ui.label(rt_mono("Invalid key syntax", 10.0, COLOR_DANGER));
                    }
                    if is_recording_this {
                        ui.label(rt_mono(live_preview_text, 11.0, COLOR_GOLD));
                    }

                    // 4. Active keys in current chord as clickable removable tags
                    let current_chord = config.hotkeys.bindings[binding_idx]
                        .chord_at(picker.slot)
                        .and_then(HotkeyChord::parse);
                    let mut toggle_key_req: Option<HotkeyKey> = None;

                    if let Some(ref chord) = current_chord {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
                            for (i, &k) in chord.keys().iter().enumerate() {
                                if i > 0 {
                                    ui.label(rt_mono("+", 10.0, COLOR_DIM));
                                }
                                let lbl = format!("{} ×", k.canonical_name());
                                if wt_small_button(ui, &lbl, WtButtonTone::PrimaryBlue).clicked() {
                                    toggle_key_req = Some(k);
                                }
                            }
                        });
                    }

                    // 5. Pinned Modifier Toggle Row (Ctrl / Alt / Shift / Super)
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for m in HotkeyKey::ALL_MODIFIERS {
                            let mut active = current_chord.as_ref().is_some_and(|c| c.contains(m));
                            let name = m.canonical_name();
                            if wt_toggle_chip(ui, &mut active, &name) {
                                toggle_key_req = Some(m);
                            }
                        }
                    });

                    // 6. Category Palette Tabs for EVERY other key family
                    let tabs = [
                        (PickerKeyTab::Letters, ht.picker_tab_letters, false),
                        (PickerKeyTab::DigitsSym, ht.picker_tab_digits_sym, false),
                        (PickerKeyTab::FnKeys, ht.picker_tab_fn, false),
                        (PickerKeyTab::Numpad, ht.picker_tab_numpad, false),
                        (PickerKeyTab::NavSpec, ht.picker_tab_nav, false),
                        (PickerKeyTab::Mouse, ht.picker_tab_mouse, false),
                    ];
                    let _ = wt_segmented_control(ui, &mut picker.tab, &tabs);

                    // 7. Click-to-Toggle Key Grid for selected category (ANY number of keys!)
                    let palette_keys = keys_for_picker_tab(picker.tab);
                    egui::Frame::new()
                        .fill(BG_WELL)
                        .stroke(Stroke::new(1.0_f32, BORDER_WELL_SUBTLE))
                        .corner_radius(CornerRadius::same(2))
                        .inner_margin(egui::Margin::same(6))
                        .show(ui, |ui| {
                            ui.set_min_width(pop_w - 34.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                                for &k in palette_keys {
                                    let active =
                                        current_chord.as_ref().is_some_and(|c| c.contains(k));
                                    let name = k.canonical_name();
                                    let mut on = active;
                                    if wt_toggle_chip(ui, &mut on, &name) {
                                        toggle_key_req = Some(k);
                                    }
                                }
                            });
                        });

                    if let Some(k) = toggle_key_req {
                        let next_chord = match current_chord {
                            Some(c) => c.toggle_key(k),
                            None => Some(HotkeyChord::single(k)),
                        };
                        if let Some(next) = next_chord {
                            let canonical = next.format_canonical();
                            if config.hotkeys.bindings[binding_idx].chord_count() == 0 {
                                config.hotkeys.bindings[binding_idx].add_chord(&canonical);
                                picker.slot = 0;
                            } else {
                                config.hotkeys.bindings[binding_idx]
                                    .set_chord_at(picker.slot, &canonical);
                            }
                            config.hotkeys.bindings[binding_idx].enabled = true;
                            picker.manual_draft = canonical;
                        } else {
                            config.hotkeys.bindings[binding_idx].remove_chord_at(picker.slot);
                            let count = config.hotkeys.bindings[binding_idx].chord_count();
                            picker.slot = picker.slot.min(count.saturating_sub(1));
                            config.hotkeys.bindings[binding_idx]
                                .chord_at(picker.slot)
                                .unwrap_or("")
                                .clone_into(&mut picker.manual_draft);
                        }
                        dirty = true;
                    }

                    // 8. Hint footer
                    ui.label(rt_ui(ht.picker_hint, 10.0, COLOR_MUTED));
                });

            let r = frame_resp.response.rect;
            ui.painter().set(
                shadow_slot,
                egui::Shape::rect_filled(
                    r.translate(Vec2::new(2.0, 4.0)),
                    CornerRadius::same(4),
                    COLOR_SHADOW,
                ),
            );
        });

    let pop_rect = area_resp.response.rect;
    interactive_rects.push(pop_rect);

    if !picker.just_opened && !is_recording_this {
        let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let outside_click = ctx.input(|i| {
            i.pointer.primary_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| !pop_rect.contains(p))
        });
        if esc || outside_click {
            close_picker = true;
        }
    }
    picker.just_opened = false;

    if close_picker {
        state.picker = None;
    } else {
        state.picker = Some(picker);
    }

    dirty
}

fn keys_for_picker_tab(tab: PickerKeyTab) -> &'static [HotkeyKey] {
    match tab {
        PickerKeyTab::Letters => &[
            HotkeyKey::Letter(b'A'),
            HotkeyKey::Letter(b'B'),
            HotkeyKey::Letter(b'C'),
            HotkeyKey::Letter(b'D'),
            HotkeyKey::Letter(b'E'),
            HotkeyKey::Letter(b'F'),
            HotkeyKey::Letter(b'G'),
            HotkeyKey::Letter(b'H'),
            HotkeyKey::Letter(b'I'),
            HotkeyKey::Letter(b'J'),
            HotkeyKey::Letter(b'K'),
            HotkeyKey::Letter(b'L'),
            HotkeyKey::Letter(b'M'),
            HotkeyKey::Letter(b'N'),
            HotkeyKey::Letter(b'O'),
            HotkeyKey::Letter(b'P'),
            HotkeyKey::Letter(b'Q'),
            HotkeyKey::Letter(b'R'),
            HotkeyKey::Letter(b'S'),
            HotkeyKey::Letter(b'T'),
            HotkeyKey::Letter(b'U'),
            HotkeyKey::Letter(b'V'),
            HotkeyKey::Letter(b'W'),
            HotkeyKey::Letter(b'X'),
            HotkeyKey::Letter(b'Y'),
            HotkeyKey::Letter(b'Z'),
        ],
        PickerKeyTab::DigitsSym => &[
            HotkeyKey::Digit(b'1'),
            HotkeyKey::Digit(b'2'),
            HotkeyKey::Digit(b'3'),
            HotkeyKey::Digit(b'4'),
            HotkeyKey::Digit(b'5'),
            HotkeyKey::Digit(b'6'),
            HotkeyKey::Digit(b'7'),
            HotkeyKey::Digit(b'8'),
            HotkeyKey::Digit(b'9'),
            HotkeyKey::Digit(b'0'),
            HotkeyKey::Backquote,
            HotkeyKey::Minus,
            HotkeyKey::Equal,
            HotkeyKey::BracketLeft,
            HotkeyKey::BracketRight,
            HotkeyKey::Backslash,
            HotkeyKey::Semicolon,
            HotkeyKey::Quote,
            HotkeyKey::Comma,
            HotkeyKey::Period,
            HotkeyKey::Slash,
        ],
        PickerKeyTab::FnKeys => &[
            HotkeyKey::Fn(1),
            HotkeyKey::Fn(2),
            HotkeyKey::Fn(3),
            HotkeyKey::Fn(4),
            HotkeyKey::Fn(5),
            HotkeyKey::Fn(6),
            HotkeyKey::Fn(7),
            HotkeyKey::Fn(8),
            HotkeyKey::Fn(9),
            HotkeyKey::Fn(10),
            HotkeyKey::Fn(11),
            HotkeyKey::Fn(12),
            HotkeyKey::Fn(13),
            HotkeyKey::Fn(14),
            HotkeyKey::Fn(15),
            HotkeyKey::Fn(16),
            HotkeyKey::Fn(17),
            HotkeyKey::Fn(18),
            HotkeyKey::Fn(19),
            HotkeyKey::Fn(20),
            HotkeyKey::Fn(21),
            HotkeyKey::Fn(22),
            HotkeyKey::Fn(23),
            HotkeyKey::Fn(24),
        ],
        PickerKeyTab::Numpad => &[
            HotkeyKey::Numpad(0),
            HotkeyKey::Numpad(1),
            HotkeyKey::Numpad(2),
            HotkeyKey::Numpad(3),
            HotkeyKey::Numpad(4),
            HotkeyKey::Numpad(5),
            HotkeyKey::Numpad(6),
            HotkeyKey::Numpad(7),
            HotkeyKey::Numpad(8),
            HotkeyKey::Numpad(9),
            HotkeyKey::NumAdd,
            HotkeyKey::NumSubtract,
            HotkeyKey::NumMultiply,
            HotkeyKey::NumDivide,
            HotkeyKey::NumDecimal,
            HotkeyKey::NumEnter,
            HotkeyKey::NumLock,
        ],
        PickerKeyTab::NavSpec => &[
            HotkeyKey::Space,
            HotkeyKey::Tab,
            HotkeyKey::Enter,
            HotkeyKey::Backspace,
            HotkeyKey::Insert,
            HotkeyKey::Delete,
            HotkeyKey::Home,
            HotkeyKey::End,
            HotkeyKey::PageUp,
            HotkeyKey::PageDown,
            HotkeyKey::Up,
            HotkeyKey::Down,
            HotkeyKey::Left,
            HotkeyKey::Right,
            HotkeyKey::CapsLock,
            HotkeyKey::ScrollLock,
            HotkeyKey::Pause,
            HotkeyKey::PrintScreen,
            HotkeyKey::Menu,
        ],
        PickerKeyTab::Mouse => &[
            HotkeyKey::MouseLeft,
            HotkeyKey::MouseRight,
            HotkeyKey::MouseMiddle,
            HotkeyKey::MouseBack,
            HotkeyKey::MouseForward,
        ],
    }
}

#[allow(clippy::too_many_arguments)]
fn render_binding_drawer(
    ui: &mut egui::Ui,
    binding: &mut HotkeyBinding,
    workspace: &HudWorkspace,
    lang: UiLanguage,
    interactive_rects: &mut Vec<Rect>,
    delete_id: &mut Option<String>,
    duplicate_idx: &mut Option<usize>,
    binding_idx: usize,
) -> bool {
    let ht = &lang.text().hotkeys;
    let cmn = &lang.text().common;
    let cmd_t = &lang.text().commander;
    let mut changed = false;

    egui::Frame::new()
        .fill(BG_WELL)
        .stroke(Stroke::new(1.0_f32, BORDER_WELL_SUBTLE))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 2.0);

            // 1. Action Picker
            let mut kind_id = binding.action.kind_id().to_owned();
            let current_action_lbl = lang.hotkey_action_label(&kind_id).to_owned();
            let action_options: Vec<(String, String)> = HotkeyAction::ALL_KIND_IDS
                .iter()
                .map(|&id| (id.to_owned(), lang.hotkey_action_label(id).to_owned()))
                .collect();
            wt_flat_row(ui, ht.action_label, None, 240.0, |ui| {
                let (ch, pr) = wt_dropdown(
                    ui,
                    format!("hk_action_{}", binding.id),
                    &current_action_lbl,
                    240.0,
                    &mut kind_id,
                    &action_options,
                );
                if let Some(r) = pr {
                    interactive_rects.push(r);
                }
                if ch {
                    let mut next = HotkeyAction::default_for_kind(&kind_id);
                    if let HotkeyAction::SwitchHudProfile { profile_id } = &mut next
                        && let Some(first) = workspace.profiles.first()
                    {
                        profile_id.clone_from(&first.id);
                    } else if let HotkeyAction::ToggleAtomicNode { node_id } = &mut next
                        && let Some(first) = workspace.active_profile().nodes.first()
                    {
                        node_id.clone_from(&first.id);
                    }
                    binding.action = next;
                    changed = true;
                }
            });

            // 2. Action-Specific Parameter Controls
            match &mut binding.action {
                HotkeyAction::SwitchHudProfile { profile_id } => {
                    let prof_opts: Vec<(String, String)> = workspace
                        .profiles
                        .iter()
                        .map(|p| {
                            let name = lang
                                .template_meta(&p.id)
                                .map_or_else(|| p.name.clone(), |(n, _)| n.to_owned());
                            (p.id.clone(), name)
                        })
                        .collect();
                    let cur_lbl = workspace
                        .profiles
                        .iter()
                        .find(|p| p.id == *profile_id)
                        .map_or_else(
                            || ht.profile_select_placeholder.to_owned(),
                            |p| {
                                lang.template_meta(&p.id)
                                    .map_or_else(|| p.name.clone(), |(n, _)| n.to_owned())
                            },
                        );
                    wt_flat_row(ui, ht.profile_target_label, None, 240.0, |ui| {
                        let (ch, pr) = wt_dropdown(
                            ui,
                            format!("hk_prof_{}", binding.id),
                            &cur_lbl,
                            240.0,
                            profile_id,
                            &prof_opts,
                        );
                        if let Some(r) = pr {
                            interactive_rects.push(r);
                        }
                        if ch {
                            changed = true;
                        }
                    });
                }
                HotkeyAction::ToggleAtomicNode { node_id } => {
                    let active_nodes = &workspace.active_profile().nodes;
                    let node_opts: Vec<(String, String)> = active_nodes
                        .iter()
                        .map(|n| {
                            let prefix = match &n.content {
                                NodeContent::Group(_) => "[Group] ",
                                NodeContent::Widget(_) => "",
                            };
                            (n.id.clone(), format!("{prefix}{}", n.name))
                        })
                        .collect();
                    let cur_lbl = active_nodes
                        .iter()
                        .find(|n| n.id == *node_id)
                        .map_or_else(|| ht.node_select_placeholder.to_owned(), |n| n.name.clone());
                    wt_flat_row(ui, ht.node_target_label, None, 240.0, |ui| {
                        let (ch, pr) = wt_dropdown(
                            ui,
                            format!("hk_node_{}", binding.id),
                            &cur_lbl,
                            240.0,
                            node_id,
                            &node_opts,
                        );
                        if let Some(r) = pr {
                            interactive_rects.push(r);
                        }
                        if ch {
                            changed = true;
                        }
                    });
                }
                HotkeyAction::CaptureScoreboard { force_refresh } => {
                    wt_flat_row(ui, ht.force_rescout_label, None, 50.0, |ui| {
                        if wt_toggle_switch(ui, force_refresh).changed() {
                            changed = true;
                        }
                    });
                }
                HotkeyAction::AdjustHudOpacity { delta_pct } => {
                    wt_flat_row(ui, ht.opacity_delta_label, None, 210.0, |ui| {
                        let mut val = f32::from(*delta_pct);
                        let lbl = if *delta_pct > 0 {
                            format!("+{delta_pct}%")
                        } else {
                            format!("{delta_pct}%")
                        };
                        if wt_slider_f32(ui, &mut val, -50.0..=50.0, Some(5.0), &lbl, 210.0)
                            .changed()
                        {
                            #[allow(clippy::cast_possible_truncation)]
                            let mut next = val.round() as i8;
                            if next == 0 {
                                next = if *delta_pct >= 0 { -5 } else { 5 };
                            }
                            *delta_pct = next.clamp(-50, 50);
                            changed = true;
                        }
                    });
                }
                HotkeyAction::CommanderPing {
                    action,
                    sector,
                    note,
                } => {
                    let cmd_opts = vec![
                        (CommanderActionKind::Ping, cmd_t.ping.to_owned()),
                        (
                            CommanderActionKind::AcceptPlan,
                            cmd_t.accept_plan.to_owned(),
                        ),
                        (CommanderActionKind::OwnPlan, cmd_t.own_plan.to_owned()),
                        (
                            CommanderActionKind::RefreshScout,
                            cmd_t.refresh_scout.to_owned(),
                        ),
                        (
                            CommanderActionKind::ResetMatch,
                            cmd_t.reset_match.to_owned(),
                        ),
                    ];
                    let cur_cmd = commander_kind_label(*action, cmd_t).to_owned();
                    wt_flat_row(ui, ht.commander_action_label, None, 220.0, |ui| {
                        let (ch, pr) = wt_dropdown(
                            ui,
                            format!("hk_cmd_{}", binding.id),
                            &cur_cmd,
                            220.0,
                            action,
                            &cmd_opts,
                        );
                        if let Some(r) = pr {
                            interactive_rects.push(r);
                        }
                        if ch {
                            changed = true;
                        }
                    });
                    wt_flat_row(ui, ht.sector_label, None, 220.0, |ui| {
                        if wt_text_input(ui, sector, cmd_t.sector_placeholder, 220.0).changed() {
                            changed = true;
                        }
                    });
                    wt_flat_row(ui, ht.note_label, None, 220.0, |ui| {
                        if wt_text_input(ui, note, cmd_t.note_placeholder, 220.0).changed() {
                            changed = true;
                        }
                    });
                }
                _ => {}
            }

            // 3. Trigger Mode Selector
            let mut trig_idx = binding.trigger.discriminant_index();
            let trig_opts = [
                (0_u8, ht.trigger_press, false),
                (1, ht.trigger_release, false),
                (2, ht.trigger_hold, false),
                (3, ht.trigger_double_tap, false),
                (
                    4,
                    ht.trigger_while_held,
                    !binding.action.supports_while_held(),
                ),
            ];
            wt_flat_row(ui, ht.trigger_label, None, 286.0, |ui| {
                if wt_segmented_control(ui, &mut trig_idx, &trig_opts) {
                    binding.trigger = match trig_idx {
                        1 => HotkeyTrigger::OnRelease,
                        2 => HotkeyTrigger::Hold { hold_ms: 350 },
                        3 => HotkeyTrigger::DoubleTap { window_ms: 300 },
                        4 => HotkeyTrigger::WhileHeld,
                        _ => HotkeyTrigger::OnPress,
                    };
                    changed = true;
                }
            });

            match &mut binding.trigger {
                HotkeyTrigger::Hold { hold_ms } => {
                    wt_flat_row(ui, ht.hold_duration_label, None, 210.0, |ui| {
                        #[allow(clippy::cast_precision_loss)]
                        let mut ms_f = *hold_ms as f32;
                        let lbl = format!("{hold_ms} ms");
                        if wt_slider_f32(ui, &mut ms_f, 100.0..=3_000.0, Some(50.0), &lbl, 210.0)
                            .changed()
                        {
                            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                            {
                                *hold_ms = ms_f.round() as u32;
                            }
                            changed = true;
                        }
                    });
                }
                HotkeyTrigger::DoubleTap { window_ms } => {
                    wt_flat_row(ui, ht.double_tap_window_label, None, 210.0, |ui| {
                        #[allow(clippy::cast_precision_loss)]
                        let mut ms_f = *window_ms as f32;
                        let lbl = format!("{window_ms} ms");
                        if wt_slider_f32(ui, &mut ms_f, 150.0..=800.0, Some(25.0), &lbl, 210.0)
                            .changed()
                        {
                            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                            {
                                *window_ms = ms_f.round() as u32;
                            }
                            changed = true;
                        }
                    });
                }
                HotkeyTrigger::WhileHeld => {
                    ui.label(rt_ui(ht.while_held_note, 10.5, COLOR_MUTED));
                }
                _ => {}
            }

            // 4. Scope Selector
            let scope_opts = [
                (HotkeyScope::Global, ht.scope_global, false),
                (HotkeyScope::WarThunderFocused, ht.scope_wt_focused, false),
                (HotkeyScope::InBattle, ht.scope_in_battle, false),
                (HotkeyScope::InHangar, ht.scope_in_hangar, false),
            ];
            wt_flat_row(ui, ht.scope_label, None, 276.0, |ui| {
                if wt_segmented_control(ui, &mut binding.scope, &scope_opts) {
                    changed = true;
                }
            });

            // 5. Drawer Action Strip: Duplicate / Reset / Delete
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if wt_small_button(ui, ht.duplicate_btn, WtButtonTone::Standard)
                    .on_hover_text(ht.duplicate_tip)
                    .clicked()
                {
                    *duplicate_idx = Some(binding_idx);
                }
                if let Some(def_chord) = binding.default_chord_for_core()
                    && wt_small_button(ui, cmn.reset, WtButtonTone::Standard)
                        .on_hover_text(ht.reset_core_tip)
                        .clicked()
                {
                    def_chord.clone_into(&mut binding.chord);
                    binding.extra_chords.clear();
                    binding.trigger = HotkeyTrigger::OnPress;
                    binding.scope = HotkeyScope::Global;
                    binding.enabled = true;
                    changed = true;
                }
                if !binding.is_builtin_core()
                    && wt_small_button(ui, cmn.delete, WtButtonTone::GhostDanger)
                        .on_hover_text(ht.delete_tip)
                        .clicked()
                {
                    *delete_id = Some(binding.id.clone());
                }
            });
        });

    ui.add_space(4.0);
    changed
}

fn engine_badge_info(
    snap: &AppSnapshot,
    config: &ClientConfig,
    lang: UiLanguage,
) -> (&'static str, &'static str, Color32) {
    let ht = &lang.text().hotkeys;
    if config.overlay.display_mode == DisplayMode::Windowed {
        return (ht.engine_windowed, ht.engine_windowed_tip, COLOR_LABEL);
    }
    #[cfg(target_os = "linux")]
    {
        if snap.evdev_active {
            return (ht.engine_global_evdev, ht.engine_global_evdev_tip, COLOR_OK);
        }
        let is_wayland = std::env::var("WAYLAND_DISPLAY").is_ok_and(|v| !v.is_empty());
        if is_wayland {
            return (
                ht.engine_wayland_portal,
                ht.engine_wayland_portal_tip,
                COLOR_WARN,
            );
        }
    }
    let _ = snap;
    (
        ht.engine_global_native,
        ht.engine_global_native_tip,
        COLOR_OK,
    )
}
