//! Interactive Hotkeys configuration tab inside the Settings modal.
//!
//! Features:
//! - Live press-to-record capture for any physical keyboard key (`A-Z`, `0-9`, `F1-F24`,
//!   Numpad, arrows, symbols, `Space`/`Tab`/`Enter`/`Pause`/`PrintScreen`) and extra mouse
//!   buttons (`Mouse3` / `Mouse4` / `Mouse5`) with any modifier combination (`Ctrl`, `Alt`,
//!   `Shift`, `Super`), strictly keeping key names in English regardless of UI language;
//! - Unlimited custom bindings for every overlay action (HUD profiles, atomic widgets/groups,
//!   opacity, audio, visibility, capture, commander pings, quit);
//! - Full trigger modes (`Press`, `Release`, `Hold`, `2x Tap`, `While Held`) & context scopes
//!   (`Global`, `WT Focus`, `In Battle`, `In Hangar`);
//! - Non-blocking conflict detection, search/category filtering, manual chord editing,
//!   modifier chips, and 1-click duplicate / clear / reset.

use std::collections::{HashMap, HashSet};

use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};
use overlay_core::config::{ClientConfig, DisplayMode};
use overlay_core::hotkeys::{
    HotkeyAction, HotkeyBinding, HotkeyCategory, HotkeyChord, HotkeyKey, HotkeyScope,
    HotkeyTrigger, find_conflicts, next_custom_binding_id,
};
use overlay_core::hud_schema::{HudWorkspace, NodeContent};
use overlay_core::i18n::UiLanguage;
use overlay_core::protocol::CommanderActionKind;
use overlay_core::state::AppSnapshot;

use super::edit_mode::UiAction;
use super::theme::{
    BG_BADGE_SUBTLE, BG_ROW_HOVER, BG_WELL, BORDER_RULE, BORDER_WELL_SUBTLE, BTN_BORDER_HOVER,
    BTN_BORDER_REST, BTN_FILL, BTN_FILL_HOVER, COLOR_DANGER, COLOR_DIM, COLOR_GOLD, COLOR_LABEL,
    COLOR_MUTED, COLOR_OK, COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_UI_ACCENT, COLOR_UI_ACCENT_BRIGHT,
    COLOR_WARN, font_mono, rt_mono, rt_ui, with_alpha,
};
use super::wt_widgets::{
    WtButtonTone, wt_dropdown, wt_flat_row, wt_segmented_control, wt_slider_f32, wt_small_button,
    wt_text_input, wt_toggle_chip, wt_toggle_switch,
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

/// Persistent transient UI state for the Hotkeys tab.
#[derive(Debug, Default)]
pub(crate) struct HotkeysTabState {
    pub(crate) search: String,
    pub(crate) filter: CategoryFilter,
    pub(crate) recording_binding_id: Option<String>,
    pub(crate) expanded_binding_id: Option<String>,
    pub(crate) manual_chord_drafts: HashMap<String, String>,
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

fn format_binding_display_name(
    binding: &HotkeyBinding,
    workspace: &HudWorkspace,
    lang: UiLanguage,
) -> String {
    if !binding.label.trim().is_empty() {
        return binding.label.trim().to_owned();
    }
    let base = lang.hotkey_action_label(binding.action.kind_id());
    match &binding.action {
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

/// Interactive keycap button used to display or record a shortcut chord (English key names).
fn keycap_record_button(
    ui: &mut egui::Ui,
    text: &str,
    is_recording: bool,
    is_bound: bool,
    has_conflict: bool,
    width: f32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let (fill, border, fg) = if is_recording {
            (with_alpha(COLOR_GOLD, 0.16), COLOR_GOLD, COLOR_TEXT_BRIGHT)
        } else if has_conflict {
            (with_alpha(COLOR_WARN, 0.14), COLOR_WARN, COLOR_TEXT_BRIGHT)
        } else if resp.hovered() {
            (BTN_FILL_HOVER, BTN_BORDER_HOVER, COLOR_TEXT_BRIGHT)
        } else if is_bound {
            (BTN_FILL, BTN_BORDER_REST, COLOR_TEXT_BRIGHT)
        } else {
            (BG_WELL, BORDER_WELL_SUBTLE, COLOR_DIM)
        };
        ui.painter().rect_filled(rect, CornerRadius::same(2), fill);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(2),
            Stroke::new(if is_recording { 1.4_f32 } else { 1.0_f32 }, border),
            egui::StrokeKind::Inside,
        );
        let galley = ui
            .painter()
            .layout_no_wrap(text.to_owned(), font_mono(11.0), fg);
        let clip = rect.shrink2(Vec2::new(4.0, 0.0));
        ui.painter().with_clip_rect(clip).galley(
            Pos2::new(
                (rect.center().x - galley.size().x * 0.5).max(clip.min.x),
                rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            fg,
        );
    }
    resp
}

/// Captures a live chord either from the OS host (`snap.recorded_hotkey_chord`) or via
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

    // 1. Prefer raw physical key/mouse capture from the active OS host.
    if snap.recorded_hotkey_cancelled {
        state.recording_binding_id = None;
        actions.push(UiAction::SetHotkeyRecording(false));
        actions.push(UiAction::ClearRecordedHotkey);
        return;
    }
    if let Some(chord) = snap.recorded_hotkey_chord {
        apply_recorded_chord(config, state, &target_id, chord);
        state.recording_binding_id = None;
        actions.push(UiAction::SetHotkeyRecording(false));
        actions.push(UiAction::ClearRecordedHotkey);
        return;
    }

    // 2. Fallback: capture directly from `egui` events (headless tests or generic hosts).
    let mut cancelled = false;
    let mut captured: Option<HotkeyChord> = None;
    ctx.input(|input| {
        for ev in &input.events {
            match ev {
                egui::Event::Key {
                    key: egui::Key::Escape,
                    pressed: true,
                    repeat: false,
                    ..
                } => {
                    cancelled = true;
                    break;
                }
                egui::Event::Key {
                    key,
                    physical_key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                } => {
                    let chosen = physical_key.unwrap_or(*key);
                    if let Some(hk) = egui_key_to_hotkey_key(chosen) {
                        captured = Some(HotkeyChord::new(
                            modifiers.ctrl,
                            modifiers.alt,
                            modifiers.shift,
                            modifiers.mac_cmd,
                            hk,
                        ));
                        break;
                    }
                }
                egui::Event::PointerButton {
                    button,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    let hk = match button {
                        egui::PointerButton::Middle => Some(HotkeyKey::MouseMiddle),
                        egui::PointerButton::Extra1 => Some(HotkeyKey::MouseBack),
                        egui::PointerButton::Extra2 => Some(HotkeyKey::MouseForward),
                        _ => None,
                    };
                    if let Some(hk) = hk {
                        captured = Some(HotkeyChord::new(
                            modifiers.ctrl,
                            modifiers.alt,
                            modifiers.shift,
                            modifiers.mac_cmd,
                            hk,
                        ));
                        break;
                    }
                }
                _ => {}
            }
        }
    });

    if cancelled {
        state.recording_binding_id = None;
        actions.push(UiAction::SetHotkeyRecording(false));
        actions.push(UiAction::ClearRecordedHotkey);
    } else if let Some(chord) = captured {
        apply_recorded_chord(config, state, &target_id, chord);
        state.recording_binding_id = None;
        actions.push(UiAction::SetHotkeyRecording(false));
        actions.push(UiAction::ClearRecordedHotkey);
    }
}

fn apply_recorded_chord(
    config: &mut ClientConfig,
    state: &mut HotkeysTabState,
    binding_id: &str,
    chord: HotkeyChord,
) {
    let canonical = chord.format_canonical();
    config.hotkeys.custom_bindings_configured = true;
    if let Some(b) = config
        .hotkeys
        .bindings
        .iter_mut()
        .find(|b| b.id == binding_id)
    {
        b.chord.clone_from(&canonical);
        b.enabled = true;
    }
    state
        .manual_chord_drafts
        .insert(binding_id.to_owned(), canonical);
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
    let cmn = &lang.text().common;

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
                state.recording_binding_id = None;
                state.manual_chord_drafts.clear();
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
                    trigger: HotkeyTrigger::OnPress,
                    scope: HotkeyScope::Global,
                    action: default_action,
                    label: String::new(),
                });
                state.expanded_binding_id = Some(new_id.clone());
                state.recording_binding_id = Some(new_id);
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
                || b.id.to_ascii_lowercase().contains(&query)
        })
        .map(|(idx, _)| idx)
        .collect();

    if visible_indices.is_empty() {
        ui.add_space(16.0);
        ui.label(rt_ui(ht.empty_list_hint, 12.0, COLOR_MUTED));
        return;
    }

    let live_mods_preview = ui.ctx().input(|i| {
        let mut parts: Vec<&'static str> = Vec::new();
        if i.modifiers.ctrl {
            parts.push("Ctrl");
        }
        if i.modifiers.alt {
            parts.push("Alt");
        }
        if i.modifiers.shift {
            parts.push("Shift");
        }
        if i.modifiers.mac_cmd {
            parts.push("Super");
        }
        if parts.is_empty() {
            ht.press_keys_prompt.to_owned()
        } else {
            format!("{}+...", parts.join("+"))
        }
    });

    let mut delete_id: Option<String> = None;
    let mut duplicate_idx: Option<usize> = None;
    let mut mut_dirty = false;

    for idx in visible_indices {
        let binding_id = config.hotkeys.bindings[idx].id.clone();
        let is_recording = state.recording_binding_id.as_deref() == Some(binding_id.as_str());
        let is_expanded = state.expanded_binding_id.as_deref() == Some(binding_id.as_str());
        let peer_conflicts = conflict_map.get(&idx);
        let has_conflict = peer_conflicts.is_some();

        let conflict_tooltip = peer_conflicts.map(|peers| {
            let list: Vec<&str> = peers
                .iter()
                .filter_map(|&p| names.get(p).map(String::as_str))
                .collect();
            format!("{}: {}", ht.conflict_tip_prefix, list.join(", "))
        });

        let parsed_chord = config.hotkeys.bindings[idx].parsed_chord();
        let is_bound = parsed_chord.is_some();
        let show_gameplay_warn = config.hotkeys.bindings[idx].enabled
            && config.hotkeys.bindings[idx].scope == HotkeyScope::Global
            && matches!(
                config.hotkeys.bindings[idx].trigger,
                HotkeyTrigger::OnPress | HotkeyTrigger::OnRelease
            )
            && parsed_chord.is_some_and(|c| !c.modifiers().any() && c.key.is_common_gameplay_key());

        // ── Compact Single-Line Binding Row ──
        let bg_slot = ui.painter().add(egui::Shape::Noop);
        let inner_w = (full_w - 8.0).max(240.0);
        let row_resp = egui::Frame::new()
            .fill(Color32::TRANSPARENT)
            .inner_margin(egui::Margin::symmetric(4, 4))
            .show(ui, |ui| {
                ui.set_min_width(inner_w);
                ui.set_max_width(inner_w);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    // Enable toggle
                    let enabled_changed =
                        wt_toggle_switch(ui, &mut config.hotkeys.bindings[idx].enabled)
                            .on_hover_text(ht.enable_tip)
                            .changed();
                    if enabled_changed {
                        mut_dirty = true;
                    }

                    // Right controls reserve: keycap (108) + clear (20) + expand (24) + spacing
                    let right_controls_w = 166.0_f32;
                    let left_w = (inner_w - right_controls_w - 42.0).max(110.0);

                    // Left: Name + trigger/scope/conflict pills
                    ui.allocate_ui_with_layout(
                        Vec2::new(left_w, 22.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_max_width(left_w);
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let name_col = if config.hotkeys.bindings[idx].enabled {
                                COLOR_TEXT
                            } else {
                                COLOR_DIM
                            };
                            let lbl_resp = ui.add(
                                egui::Label::new(rt_ui(&names[idx], 12.0, name_col))
                                    .truncate()
                                    .sense(Sense::click()),
                            );
                            if lbl_resp.clicked() {
                                state.expanded_binding_id = if is_expanded {
                                    None
                                } else {
                                    Some(binding_id.clone())
                                };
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
                                let (w_rect, w_resp) =
                                    ui.allocate_exact_size(Vec2::new(14.0, 16.0), Sense::hover());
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
                        },
                    );

                    // Right: Keycap Record Button + Clear + Expand
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;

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

                        if is_bound {
                            if wt_small_button(ui, "×", WtButtonTone::GhostDanger)
                                .on_hover_text(ht.clear_tip)
                                .clicked()
                            {
                                config.hotkeys.bindings[idx].chord.clear();
                                state
                                    .manual_chord_drafts
                                    .insert(binding_id.clone(), String::new());
                                mut_dirty = true;
                            }
                        } else {
                            ui.add_space(20.0);
                        }

                        let cap_text = if is_recording {
                            live_mods_preview.clone()
                        } else if let Some(c) = parsed_chord {
                            c.format_canonical()
                        } else {
                            ht.unbound.to_owned()
                        };
                        let cap_resp = keycap_record_button(
                            ui,
                            &cap_text,
                            is_recording,
                            is_bound,
                            has_conflict,
                            112.0,
                        )
                        .on_hover_text(ht.press_keys_tip);
                        if cap_resp.clicked() {
                            if is_recording {
                                state.recording_binding_id = None;
                                actions.push(UiAction::SetHotkeyRecording(false));
                            } else {
                                state.recording_binding_id = Some(binding_id.clone());
                                actions.push(UiAction::SetHotkeyRecording(true));
                            }
                        }
                    });
                });
            });

        let r = row_resp.response.rect;
        if ui.rect_contains_pointer(r) || is_expanded || is_recording {
            ui.painter().set(
                bg_slot,
                egui::Shape::rect_filled(r, CornerRadius::ZERO, BG_ROW_HOVER),
            );
        }
        ui.painter().line_segment(
            [Pos2::new(r.min.x, r.max.y), Pos2::new(r.max.x, r.max.y)],
            Stroke::new(1.0_f32, with_alpha(BORDER_RULE, 0.45)),
        );

        // ── Inline Expanded Customization Drawer ──
        if is_expanded {
            let drawer_changed = render_binding_drawer(
                ui,
                &mut config.hotkeys.bindings[idx],
                workspace,
                lang,
                state,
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
        copy.chord.clear();
        config.hotkeys.bindings.insert(src_idx + 1, copy);
        state.expanded_binding_id = Some(new_id.clone());
        state.recording_binding_id = Some(new_id);
        actions.push(UiAction::SetHotkeyRecording(true));
        mut_dirty = true;
    }

    if let Some(del_id) = delete_id {
        if state.recording_binding_id.as_deref() == Some(del_id.as_str()) {
            state.recording_binding_id = None;
            actions.push(UiAction::SetHotkeyRecording(false));
        }
        if state.expanded_binding_id.as_deref() == Some(del_id.as_str()) {
            state.expanded_binding_id = None;
        }
        state.manual_chord_drafts.remove(&del_id);
        config.hotkeys.bindings.retain(|b| b.id != del_id);
        mut_dirty = true;
    }

    if mut_dirty {
        config.hotkeys.custom_bindings_configured = true;
        config.hotkeys.sync_legacy_mirrors();
    }

    // Keep state maps tidy.
    let valid_ids: HashSet<&str> = config
        .hotkeys
        .bindings
        .iter()
        .map(|b| b.id.as_str())
        .collect();
    state
        .manual_chord_drafts
        .retain(|k, _| valid_ids.contains(k.as_str()));
    if let Some(rec_id) = &state.recording_binding_id
        && !valid_ids.contains(rec_id.as_str())
    {
        state.recording_binding_id = None;
        actions.push(UiAction::SetHotkeyRecording(false));
    }
    let _ = cmn;
}

#[allow(clippy::too_many_arguments)]
fn render_binding_drawer(
    ui: &mut egui::Ui,
    binding: &mut HotkeyBinding,
    workspace: &HudWorkspace,
    lang: UiLanguage,
    state: &mut HotkeysTabState,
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
                    // Pre-populate default profile/node target so it works immediately.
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

            // 5. Modifier Chips (Strictly English: Ctrl / Alt / Shift / Super)
            if let Some(mut chord) = binding.parsed_chord() {
                wt_flat_row(ui, ht.modifiers_label, None, 240.0, |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let c1 = wt_toggle_chip(ui, &mut chord.super_key, "Super");
                    let c2 = wt_toggle_chip(ui, &mut chord.shift, "Shift");
                    let c3 = wt_toggle_chip(ui, &mut chord.alt, "Alt");
                    let c4 = wt_toggle_chip(ui, &mut chord.ctrl, "Ctrl");
                    if c1 || c2 || c3 || c4 {
                        let canonical = chord.format_canonical();
                        binding.chord.clone_from(&canonical);
                        state
                            .manual_chord_drafts
                            .insert(binding.id.clone(), canonical);
                        changed = true;
                    }
                });
            }

            // 6. Direct Manual Chord Input (English key syntax)
            let draft = state
                .manual_chord_drafts
                .entry(binding.id.clone())
                .or_insert_with(|| binding.chord.clone());
            wt_flat_row(ui, ht.manual_chord_label, None, 240.0, |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let draft_valid = draft.trim().is_empty() || HotkeyChord::parse(draft).is_some();
                if wt_small_button(ui, cmn.apply, WtButtonTone::Standard).clicked() && draft_valid {
                    if let Some(parsed) = HotkeyChord::parse(draft) {
                        let canonical = parsed.format_canonical();
                        binding.chord.clone_from(&canonical);
                        *draft = canonical;
                    } else {
                        binding.chord.clear();
                        draft.clear();
                    }
                    changed = true;
                }
                let te_resp = wt_text_input(ui, draft, ht.manual_chord_placeholder, 178.0);
                if te_resp.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    && draft_valid
                {
                    if let Some(parsed) = HotkeyChord::parse(draft) {
                        let canonical = parsed.format_canonical();
                        binding.chord.clone_from(&canonical);
                        *draft = canonical;
                    } else {
                        binding.chord.clear();
                        draft.clear();
                    }
                    changed = true;
                }
            });

            // 7. Optional Custom Display Label
            wt_flat_row(ui, ht.custom_label_field, None, 240.0, |ui| {
                if wt_text_input(ui, &mut binding.label, ht.custom_label_placeholder, 240.0)
                    .changed()
                {
                    changed = true;
                }
            });

            // 8. Drawer Action Strip: Duplicate / Reset / Delete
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
                    binding.trigger = HotkeyTrigger::OnPress;
                    binding.scope = HotkeyScope::Global;
                    binding.enabled = true;
                    state
                        .manual_chord_drafts
                        .insert(binding.id.clone(), binding.chord.clone());
                    changed = true;
                }
                if !binding.is_builtin_core()
                    && wt_small_button(ui, cmn.delete, WtButtonTone::GhostDanger)
                        .on_hover_text(ht.delete_tip)
                        .clicked()
                {
                    *delete_id = Some(binding.id.clone());
                }
                if !binding.chord.is_empty() && binding.parsed_chord().is_none() {
                    ui.label(rt_mono("Invalid key syntax", 10.5, COLOR_DANGER));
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
