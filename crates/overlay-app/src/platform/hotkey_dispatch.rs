//! Unified cross-platform hotkey execution and `WhileHeld` revert tracking.
//!
//! All OS backends (`win32`, `linux_x11`, `linux_evdev`, `linux_wayland`, `windowed`) feed
//! [`HotkeyDispatch`] events from [`overlay_core::hotkeys::HotkeyEngine`] into
//! [`dispatch_hotkey_events`] so every action behaves identically on every platform.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use overlay_core::config::ConfigStore;
use overlay_core::game_mode::GameModeCategory;
use overlay_core::hotkeys::{HotkeyAction, HotkeyContext, HotkeyDispatch, RecorderStep};
use overlay_core::hud_schema::{
    HudProfile, HudResolutionContext, HudWorkspace, NodeContent, WidgetKind,
};
use overlay_core::i18n::UiLanguage;
use overlay_core::permissions::Capability;
use overlay_core::protocol::ScoutState;
use overlay_core::state::{AppSnapshot, StateStore};
use tokio::sync::mpsc;

use crate::ui::edit_mode::UiAction;

const HOTKEY_OSD_TTL_MS: u64 = 1_800;

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn active_lang(config_store: &ConfigStore, store: &StateStore) -> UiLanguage {
    config_store
        .load()
        .effective_language(store.load().system_language)
}

fn show_hotkey_osd(store: &StateStore, message: String) {
    let expires = now_unix_ms().saturating_add(HOTKEY_OSD_TTL_MS);
    store.update(|s| {
        s.hotkey_osd = Some((message, expires));
    });
}

/// Remembers prior state for active `WhileHeld` bindings so releasing the chord restores
/// the exact previous overlay/profile/widget state cleanly.
#[derive(Debug, Default)]
pub(crate) struct HoldRevertMap {
    visibility: HashMap<String, bool>,
    /// Stores `(prev_active_profile_id, prev_bindings_enabled)` so `WhileHeld` profile switches
    /// temporarily bypass vehicle auto-switch and restore both fields cleanly on release.
    profile_id: HashMap<String, (String, bool)>,
    /// Stores `(prev_edit_mode, prev_overlay_visible)` so `WhileHeld` edit-mode toggles restore both.
    edit_mode: HashMap<String, (bool, bool)>,
    audio_muted: HashMap<String, bool>,
    auto_switch: HashMap<String, bool>,
    hide_when_unfocused: HashMap<String, bool>,
    audio_enabled: HashMap<String, bool>,
    /// Stores exact previous legacy module visibility bool before a `WhileHeld` module toggle.
    legacy_module_flag: HashMap<String, bool>,
    /// Stores `(profile_id, node_id, prev_enabled)` so `HoldEnd` restores the exact profile mutated.
    node_states: HashMap<String, Vec<(String, String, bool)>>,
}

fn live_vehicle_preset(snap: &AppSnapshot) -> Option<overlay_core::wt8111::HudVehiclePreset> {
    if snap.in_battle && snap.telemetry.valid {
        Some(snap.telemetry.hud_preset())
    } else {
        None
    }
}

fn resolution_context_from_snap(snap: &AppSnapshot) -> HudResolutionContext {
    HudResolutionContext {
        in_battle: snap.in_battle,
        vehicle: live_vehicle_preset(snap),
        mode: snap.effective_mode(),
        difficulty: snap.resolved_mode.difficulty,
        in_squad: snap.is_in_squad(),
    }
}

fn resolve_base_profile_mut<'a>(
    ws: &'a mut HudWorkspace,
    snap: &AppSnapshot,
) -> &'a mut HudProfile {
    let ctx = resolution_context_from_snap(snap);
    let base_id = ws.resolve_stack(&ctx).base_profile_id;
    let idx = ws
        .profiles
        .iter()
        .position(|p| p.id == base_id)
        .unwrap_or(0);
    &mut ws.profiles[idx]
}

fn clear_hotkey_recording_fields(s: &mut AppSnapshot) {
    s.hotkey_recording = false;
    s.recording_hotkey_preview = None;
    s.recorded_hotkey_chord = None;
    s.recorded_hotkey_cancelled = false;
}

/// Builds a [`HotkeyContext`] from the current [`AppSnapshot`].
pub(crate) const fn hotkey_context_from_snap(snap: &AppSnapshot) -> HotkeyContext {
    HotkeyContext {
        wt_focused: snap.wt_focused,
        in_battle: snap.in_battle,
        edit_mode: snap.edit_mode,
        recording_hotkey: snap.hotkey_recording,
    }
}

/// Publishes a live multi-key [`RecorderStep`] emitted by [`overlay_core::hotkeys::HotkeyRecorder`]
/// while `snap.hotkey_recording == true`.
pub(crate) fn publish_recorder_step(
    store: &StateStore,
    on_repaint: &(dyn Fn() + Send + Sync),
    step: RecorderStep,
) {
    match step {
        RecorderStep::NoChange => {}
        RecorderStep::PreviewChanged(preview) => {
            store.update(|s| {
                if s.hotkey_recording {
                    s.recording_hotkey_preview = preview;
                }
            });
            on_repaint();
        }
        RecorderStep::Cancelled => {
            store.update(|s| {
                if s.hotkey_recording {
                    s.recording_hotkey_preview = None;
                    s.recorded_hotkey_chord = None;
                    s.recorded_hotkey_cancelled = true;
                }
            });
            on_repaint();
        }
        RecorderStep::Committed(chord) => {
            store.update(|s| {
                if s.hotkey_recording {
                    s.recording_hotkey_preview = None;
                    s.recorded_hotkey_chord = Some(chord);
                    s.recorded_hotkey_cancelled = false;
                }
            });
            on_repaint();
        }
    }
}

/// Executes a batch of [`HotkeyDispatch`] events emitted by [`overlay_core::hotkeys::HotkeyEngine`].
pub(crate) fn dispatch_hotkey_events(
    events: Vec<HotkeyDispatch>,
    config_store: &ConfigStore,
    store: &StateStore,
    action_tx: &mpsc::Sender<UiAction>,
    on_repaint: &(dyn Fn() + Send + Sync),
    hold_memory: &mut HoldRevertMap,
) {
    for ev in events {
        match ev {
            HotkeyDispatch::Trigger { action, .. } => {
                execute_one_shot(&action, config_store, store, action_tx, on_repaint);
            }
            HotkeyDispatch::HoldStart { binding_id, action } => {
                execute_hold_start(
                    &binding_id,
                    &action,
                    config_store,
                    store,
                    action_tx,
                    on_repaint,
                    hold_memory,
                );
            }
            HotkeyDispatch::HoldEnd { binding_id, action } => {
                execute_hold_end(
                    &binding_id,
                    &action,
                    config_store,
                    store,
                    action_tx,
                    on_repaint,
                    hold_memory,
                );
            }
        }
    }
}

fn execute_one_shot(
    action: &HotkeyAction,
    config_store: &ConfigStore,
    store: &StateStore,
    action_tx: &mpsc::Sender<UiAction>,
    on_repaint: &(dyn Fn() + Send + Sync),
) {
    match action {
        HotkeyAction::ToggleEditMode => {
            let opening = !store.load().edit_mode;
            store.update(|s| {
                s.edit_mode = opening;
                if opening {
                    s.overlay_visible = true;
                }
            });
            if !opening {
                let _ = action_tx.try_send(UiAction::CloseEditMode);
            }
            on_repaint();
        }
        HotkeyAction::OpenHudStudio => {
            store.update(|s| {
                s.edit_mode = true;
                s.overlay_visible = true;
                s.hud_studio_toggle_seq = s.hud_studio_toggle_seq.wrapping_add(1);
            });
            on_repaint();
        }
        HotkeyAction::ToggleVisibility => {
            store.update(|s| {
                s.overlay_visible = !s.overlay_visible;
                if !s.overlay_visible {
                    clear_hotkey_recording_fields(s);
                }
            });
            on_repaint();
        }
        HotkeyAction::ShowOverlay => {
            store.update(|s| s.overlay_visible = true);
            on_repaint();
        }
        HotkeyAction::HideOverlay => {
            store.update(|s| {
                s.overlay_visible = false;
                clear_hotkey_recording_fields(s);
            });
            on_repaint();
        }
        HotkeyAction::CaptureScoreboard { force_refresh } => {
            let snap = store.load();
            let force = *force_refresh
                || (snap.scout_state != ScoutState::Needed
                    && snap.permissions().contains(Capability::ForceRescout));
            let _ = action_tx.try_send(UiAction::ManualTabCapture {
                force_refresh: force,
            });
        }
        HotkeyAction::QuitOverlay => {
            let _ = action_tx.try_send(UiAction::ExitOverlay);
        }
        HotkeyAction::QuitOverlayAndWatcher => {
            let _ = action_tx.try_send(UiAction::ExitOverlayAndWatcher);
        }
        HotkeyAction::SwitchHudProfile { profile_id } => {
            if !profile_id.is_empty() {
                let snap = store.load();
                let res_ctx = resolution_context_from_snap(&snap);
                let lang = active_lang(config_store, store);
                let mut switched: Option<(String, usize, usize)> = None;
                config_store.hud_workspace().update(|ws| {
                    if let Some(pos) = ws.profiles.iter().position(|p| p.id == *profile_id) {
                        if (ws.bindings.enabled || ws.routing.enabled)
                            && ws.resolve_stack(&res_ctx).base_profile_id != *profile_id
                        {
                            ws.bindings.enabled = false;
                            ws.routing.enabled = false;
                        }
                        ws.active_profile_id.clone_from(profile_id);
                        let p = &ws.profiles[pos];
                        let name = lang
                            .template_meta(&p.id)
                            .map_or_else(|| p.name.clone(), |(n, _)| n.to_owned());
                        switched = Some((name, pos + 1, ws.profiles.len()));
                    }
                });
                if let Some((name, idx, total)) = switched {
                    show_hotkey_osd(
                        store,
                        format!(
                            "{}: {name} ({idx}/{total})",
                            lang.text().hotkeys.osd_preset_prefix
                        ),
                    );
                    let _ = action_tx.try_send(UiAction::SaveHudWorkspaceQuiet);
                    on_repaint();
                }
            }
        }
        HotkeyAction::SwitchHudProfileSlot { slot } => {
            let zero_idx = usize::from((*slot).saturating_sub(1));
            let snap = store.load();
            let res_ctx = resolution_context_from_snap(&snap);
            let lang = active_lang(config_store, store);
            let mut switched: Option<(String, usize, usize)> = None;
            config_store.hud_workspace().update(|ws| {
                if let Some(target) = ws.profiles.get(zero_idx) {
                    let target_id = target.id.clone();
                    let name = lang
                        .template_meta(&target.id)
                        .map_or_else(|| target.name.clone(), |(n, _)| n.to_owned());
                    if (ws.bindings.enabled || ws.routing.enabled)
                        && ws.resolve_stack(&res_ctx).base_profile_id != target_id
                    {
                        ws.bindings.enabled = false;
                        ws.routing.enabled = false;
                    }
                    ws.active_profile_id = target_id;
                    switched = Some((name, zero_idx + 1, ws.profiles.len()));
                }
            });
            if let Some((name, idx, total)) = switched {
                show_hotkey_osd(
                    store,
                    format!(
                        "{}: {name} ({idx}/{total})",
                        lang.text().hotkeys.osd_preset_prefix
                    ),
                );
                let _ = action_tx.try_send(UiAction::SaveHudWorkspaceQuiet);
                on_repaint();
            }
        }
        HotkeyAction::CycleHudProfileNext => {
            let lang = active_lang(config_store, store);
            if let Some((name, idx, total)) = cycle_hud_profile(config_store, store, 1, lang) {
                show_hotkey_osd(
                    store,
                    format!(
                        "{}: {name} ({idx}/{total})",
                        lang.text().hotkeys.osd_preset_prefix
                    ),
                );
            }
            let _ = action_tx.try_send(UiAction::SaveHudWorkspaceQuiet);
            on_repaint();
        }
        HotkeyAction::CycleHudProfilePrev => {
            let lang = active_lang(config_store, store);
            if let Some((name, idx, total)) = cycle_hud_profile(config_store, store, -1, lang) {
                show_hotkey_osd(
                    store,
                    format!(
                        "{}: {name} ({idx}/{total})",
                        lang.text().hotkeys.osd_preset_prefix
                    ),
                );
            }
            let _ = action_tx.try_send(UiAction::SaveHudWorkspaceQuiet);
            on_repaint();
        }
        HotkeyAction::ToggleAutoSwitchProfiles => {
            let mut now_enabled = false;
            config_store.hud_workspace().update(|ws| {
                let any_on = ws.bindings.enabled || ws.routing.enabled;
                if any_on {
                    ws.bindings.enabled = false;
                    ws.routing.enabled = false;
                    now_enabled = false;
                } else {
                    ws.bindings.enabled = true;
                    if !ws.routing.rules.is_empty() {
                        ws.routing.enabled = true;
                    }
                    now_enabled = true;
                }
            });
            let ht = &active_lang(config_store, store).text().hotkeys;
            show_hotkey_osd(
                store,
                if now_enabled {
                    ht.osd_auto_switch_on
                } else {
                    ht.osd_auto_switch_off
                }
                .to_owned(),
            );
            let _ = action_tx.try_send(UiAction::SaveHudWorkspaceQuiet);
            on_repaint();
        }
        HotkeyAction::CycleGameModeOverride => {
            const CYCLE: &[Option<GameModeCategory>] = &[
                None,
                Some(GameModeCategory::SquadronRealistic),
                Some(GameModeCategory::GroundRealistic),
                Some(GameModeCategory::AirRealistic),
                Some(GameModeCategory::NavalRealistic),
            ];
            let current = store.load().manual_mode_override;
            let pos = CYCLE.iter().position(|&m| m == current).unwrap_or(0);
            let next = CYCLE[(pos + 1) % CYCLE.len()];
            let lang = active_lang(config_store, store);
            store.update(|s| {
                s.manual_mode_override = next;
                s.recompute_resolved_mode();
            });
            let ht = &lang.text().hotkeys;
            let lbl = match next {
                None => format!(
                    "{}: {} ({})",
                    ht.osd_game_mode_prefix,
                    ht.osd_game_mode_auto,
                    lang.game_mode_label(store.load().effective_mode())
                ),
                Some(m) => format!("{}: {}", ht.osd_game_mode_prefix, lang.game_mode_label(m)),
            };
            show_hotkey_osd(store, lbl);
            let _ = action_tx.try_send(UiAction::SetManualGameMode(next));
            on_repaint();
        }
        HotkeyAction::SetGameModeAuto => {
            let lang = active_lang(config_store, store);
            store.update(|s| {
                s.manual_mode_override = None;
                s.recompute_resolved_mode();
            });
            let ht = &lang.text().hotkeys;
            show_hotkey_osd(
                store,
                format!(
                    "{}: {} ({})",
                    ht.osd_game_mode_prefix,
                    ht.osd_game_mode_auto,
                    lang.game_mode_label(store.load().effective_mode())
                ),
            );
            let _ = action_tx.try_send(UiAction::SetManualGameMode(None));
            on_repaint();
        }
        HotkeyAction::AdjustHudOpacity { delta_pct } => {
            let delta = f32::from(*delta_pct) / 100.0;
            let snap = store.load();
            let mut new_opacity = 1.0_f32;
            config_store.hud_workspace().update(|ws| {
                let ctx = resolution_context_from_snap(&snap);
                let base_id = ws.resolve_stack(&ctx).base_profile_id;
                let edit_id = ws.ensure_profile_editable(&base_id, None);
                if let Some(prof) = ws.profiles.iter_mut().find(|p| p.id == edit_id) {
                    prof.master_opacity = (prof.master_opacity + delta).clamp(0.10, 1.0);
                    new_opacity = prof.master_opacity;
                }
            });
            config_store.update(|c| {
                c.overlay.opacity = (c.overlay.opacity + delta).clamp(0.0, 0.95);
            });
            let ht = &active_lang(config_store, store).text().hotkeys;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let pct = (new_opacity * 100.0).round() as u32;
            show_hotkey_osd(store, format!("{}: {pct}%", ht.osd_opacity_prefix));
            let _ = action_tx.try_send(UiAction::SaveHudWorkspaceQuiet);
            let _ = action_tx.try_send(UiAction::SaveConfigQuiet);
            on_repaint();
        }
        HotkeyAction::ToggleHideWhenUnfocused => {
            config_store.update(|c| {
                c.overlay.hide_when_unfocused = !c.overlay.hide_when_unfocused;
            });
            let _ = action_tx.try_send(UiAction::SaveConfigQuiet);
            on_repaint();
        }
        HotkeyAction::ToggleAtomicNode { node_id } => {
            if !node_id.is_empty() {
                let snap = store.load();
                let mut changed = false;
                config_store.hud_workspace().update(|ws| {
                    let ctx = resolution_context_from_snap(&snap);
                    let base_id = ws.resolve_stack(&ctx).base_profile_id;
                    let has_node = ws
                        .profiles
                        .iter()
                        .find(|p| p.id == base_id)
                        .is_some_and(|p| p.nodes.iter().any(|n| n.id == *node_id));
                    if !has_node {
                        return;
                    }
                    let edit_id = ws.ensure_profile_editable(&base_id, None);
                    if let Some(prof) = ws.profiles.iter_mut().find(|p| p.id == edit_id)
                        && let Some(node) = prof.nodes.iter_mut().find(|n| n.id == *node_id)
                    {
                        node.enabled = !node.enabled;
                        changed = true;
                    }
                });
                if changed {
                    let _ = action_tx.try_send(UiAction::SaveHudWorkspaceQuiet);
                    on_repaint();
                }
            }
        }
        HotkeyAction::ToggleLocalTelemetryHud => {
            toggle_module_group(
                config_store,
                store,
                ModuleGroup::Telemetry,
                true,
                action_tx,
                on_repaint,
            );
        }
        HotkeyAction::ToggleMinimap => {
            toggle_module_group(
                config_store,
                store,
                ModuleGroup::Minimap,
                true,
                action_tx,
                on_repaint,
            );
        }
        HotkeyAction::ToggleScoutPanel => {
            toggle_module_group(
                config_store,
                store,
                ModuleGroup::Scout,
                true,
                action_tx,
                on_repaint,
            );
        }
        HotkeyAction::ToggleForceBar => {
            toggle_module_group(
                config_store,
                store,
                ModuleGroup::ForceBar,
                true,
                action_tx,
                on_repaint,
            );
        }
        HotkeyAction::ToggleAllyBar => {
            toggle_module_group(
                config_store,
                store,
                ModuleGroup::AllyBar,
                true,
                action_tx,
                on_repaint,
            );
        }
        HotkeyAction::ToggleTacticalToasts => {
            toggle_module_group(
                config_store,
                store,
                ModuleGroup::Toasts,
                true,
                action_tx,
                on_repaint,
            );
        }
        HotkeyAction::ToggleHangarPanel => {
            toggle_module_group(
                config_store,
                store,
                ModuleGroup::Hangar,
                true,
                action_tx,
                on_repaint,
            );
        }
        HotkeyAction::ToggleAudioMute => {
            let mut muted_now = false;
            store.update(|s| {
                s.audio_muted = !s.audio_muted;
                muted_now = s.audio_muted;
            });
            let ht = &active_lang(config_store, store).text().hotkeys;
            show_hotkey_osd(
                store,
                if muted_now {
                    ht.osd_audio_muted
                } else {
                    ht.osd_audio_unmuted
                }
                .to_owned(),
            );
            on_repaint();
        }
        HotkeyAction::ToggleAudioEnabled => {
            config_store.update(|c| c.audio.enabled = !c.audio.enabled);
            let _ = action_tx.try_send(UiAction::SaveConfigQuiet);
            on_repaint();
        }
        HotkeyAction::ReconnectServer => {
            let _ = action_tx.try_send(UiAction::ReconnectServer);
        }
        HotkeyAction::ResetRoom => {
            let _ = action_tx.try_send(UiAction::ResetRoom);
        }
        HotkeyAction::CommanderPing {
            action,
            sector,
            note,
        } => {
            let _ = action_tx.try_send(UiAction::CommanderAction {
                action: *action,
                sector: (!sector.trim().is_empty()).then(|| sector.trim().to_owned()),
                note: (!note.trim().is_empty()).then(|| note.trim().to_owned()),
                map_pos: None,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_hold_start(
    binding_id: &str,
    action: &HotkeyAction,
    config_store: &ConfigStore,
    store: &StateStore,
    action_tx: &mpsc::Sender<UiAction>,
    on_repaint: &(dyn Fn() + Send + Sync),
    hold_memory: &mut HoldRevertMap,
) {
    match action {
        HotkeyAction::ToggleEditMode => {
            let snap_before = store.load();
            let prev_edit = snap_before.edit_mode;
            let prev_visible = snap_before.overlay_visible;
            hold_memory
                .edit_mode
                .insert(binding_id.to_owned(), (prev_edit, prev_visible));
            store.update(|s| {
                s.edit_mode = !prev_edit;
                if s.edit_mode {
                    s.overlay_visible = true;
                } else {
                    clear_hotkey_recording_fields(s);
                }
            });
            on_repaint();
        }
        HotkeyAction::ToggleVisibility => {
            let prev = store.load().overlay_visible;
            hold_memory.visibility.insert(binding_id.to_owned(), prev);
            store.update(|s| {
                s.overlay_visible = !prev;
                if !s.overlay_visible {
                    clear_hotkey_recording_fields(s);
                }
            });
            on_repaint();
        }
        HotkeyAction::ShowOverlay => {
            let prev = store.load().overlay_visible;
            hold_memory.visibility.insert(binding_id.to_owned(), prev);
            store.update(|s| s.overlay_visible = true);
            on_repaint();
        }
        HotkeyAction::HideOverlay => {
            let prev = store.load().overlay_visible;
            hold_memory.visibility.insert(binding_id.to_owned(), prev);
            store.update(|s| {
                s.overlay_visible = false;
                clear_hotkey_recording_fields(s);
            });
            on_repaint();
        }
        HotkeyAction::ToggleAutoSwitchProfiles => {
            let prev = config_store.hud_workspace().load().bindings.enabled;
            hold_memory.auto_switch.insert(binding_id.to_owned(), prev);
            config_store.hud_workspace().update(|ws| {
                ws.bindings.enabled = !prev;
            });
            on_repaint();
        }
        HotkeyAction::ToggleHideWhenUnfocused => {
            let prev = config_store.load().overlay.hide_when_unfocused;
            hold_memory
                .hide_when_unfocused
                .insert(binding_id.to_owned(), prev);
            config_store.update(|c| {
                c.overlay.hide_when_unfocused = !prev;
            });
            on_repaint();
        }
        HotkeyAction::ToggleAudioEnabled => {
            let prev = config_store.load().audio.enabled;
            hold_memory
                .audio_enabled
                .insert(binding_id.to_owned(), prev);
            config_store.update(|c| c.audio.enabled = !prev);
            on_repaint();
        }
        HotkeyAction::SwitchHudProfile { profile_id } => {
            if !profile_id.is_empty() {
                let ws_before = config_store.hud_workspace().load();
                let prev_id = ws_before.active_profile_id.clone();
                let prev_auto = ws_before.bindings.enabled;
                let mut switched = false;
                config_store.hud_workspace().update(|ws| {
                    if ws.profiles.iter().any(|p| p.id == *profile_id) {
                        ws.active_profile_id.clone_from(profile_id);
                        ws.bindings.enabled = false;
                        switched = true;
                    }
                });
                if switched {
                    hold_memory
                        .profile_id
                        .insert(binding_id.to_owned(), (prev_id, prev_auto));
                    on_repaint();
                }
            }
        }
        HotkeyAction::SwitchHudProfileSlot { slot } => {
            let zero_idx = usize::from((*slot).saturating_sub(1));
            let ws_before = config_store.hud_workspace().load();
            let prev_id = ws_before.active_profile_id.clone();
            let prev_auto = ws_before.bindings.enabled;
            let mut switched = false;
            config_store.hud_workspace().update(|ws| {
                if let Some(target) = ws.profiles.get(zero_idx) {
                    ws.active_profile_id = target.id.clone();
                    ws.bindings.enabled = false;
                    switched = true;
                }
            });
            if switched {
                hold_memory
                    .profile_id
                    .insert(binding_id.to_owned(), (prev_id, prev_auto));
                on_repaint();
            }
        }
        HotkeyAction::ToggleAtomicNode { node_id } => {
            if !node_id.is_empty() {
                let snap = store.load();
                let mut saved = Vec::new();
                config_store.hud_workspace().update(|ws| {
                    let ctx = resolution_context_from_snap(&snap);
                    let base_id = ws.resolve_stack(&ctx).base_profile_id;
                    let has_node = ws
                        .profiles
                        .iter()
                        .find(|p| p.id == base_id)
                        .is_some_and(|p| p.nodes.iter().any(|n| n.id == *node_id));
                    if !has_node {
                        return;
                    }
                    let edit_id = ws.ensure_profile_editable(&base_id, None);
                    if let Some(prof) = ws.profiles.iter_mut().find(|p| p.id == edit_id)
                        && let Some(node) = prof.nodes.iter_mut().find(|n| n.id == *node_id)
                    {
                        saved.push((edit_id, node.id.clone(), node.enabled));
                        node.enabled = !node.enabled;
                    }
                });
                if !saved.is_empty() {
                    hold_memory.node_states.insert(binding_id.to_owned(), saved);
                    on_repaint();
                }
            }
        }
        HotkeyAction::ToggleAudioMute => {
            let prev = store.load().audio_muted;
            hold_memory.audio_muted.insert(binding_id.to_owned(), prev);
            store.update(|s| s.audio_muted = !prev);
            on_repaint();
        }
        HotkeyAction::ToggleLocalTelemetryHud => {
            let (prev_flag, saved) =
                snapshot_and_toggle_module_group(config_store, store, ModuleGroup::Telemetry);
            hold_memory
                .legacy_module_flag
                .insert(binding_id.to_owned(), prev_flag);
            hold_memory.node_states.insert(binding_id.to_owned(), saved);
            on_repaint();
        }
        HotkeyAction::ToggleMinimap => {
            let (prev_flag, saved) =
                snapshot_and_toggle_module_group(config_store, store, ModuleGroup::Minimap);
            hold_memory
                .legacy_module_flag
                .insert(binding_id.to_owned(), prev_flag);
            hold_memory.node_states.insert(binding_id.to_owned(), saved);
            on_repaint();
        }
        HotkeyAction::ToggleScoutPanel => {
            let (prev_flag, saved) =
                snapshot_and_toggle_module_group(config_store, store, ModuleGroup::Scout);
            hold_memory
                .legacy_module_flag
                .insert(binding_id.to_owned(), prev_flag);
            hold_memory.node_states.insert(binding_id.to_owned(), saved);
            on_repaint();
        }
        HotkeyAction::ToggleForceBar => {
            let (prev_flag, saved) =
                snapshot_and_toggle_module_group(config_store, store, ModuleGroup::ForceBar);
            hold_memory
                .legacy_module_flag
                .insert(binding_id.to_owned(), prev_flag);
            hold_memory.node_states.insert(binding_id.to_owned(), saved);
            on_repaint();
        }
        HotkeyAction::ToggleAllyBar => {
            let (prev_flag, saved) =
                snapshot_and_toggle_module_group(config_store, store, ModuleGroup::AllyBar);
            hold_memory
                .legacy_module_flag
                .insert(binding_id.to_owned(), prev_flag);
            hold_memory.node_states.insert(binding_id.to_owned(), saved);
            on_repaint();
        }
        HotkeyAction::ToggleTacticalToasts => {
            let (prev_flag, saved) =
                snapshot_and_toggle_module_group(config_store, store, ModuleGroup::Toasts);
            hold_memory
                .legacy_module_flag
                .insert(binding_id.to_owned(), prev_flag);
            hold_memory.node_states.insert(binding_id.to_owned(), saved);
            on_repaint();
        }
        HotkeyAction::ToggleHangarPanel => {
            let (prev_flag, saved) =
                snapshot_and_toggle_module_group(config_store, store, ModuleGroup::Hangar);
            hold_memory
                .legacy_module_flag
                .insert(binding_id.to_owned(), prev_flag);
            hold_memory.node_states.insert(binding_id.to_owned(), saved);
            on_repaint();
        }
        other => {
            execute_one_shot(other, config_store, store, action_tx, on_repaint);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_hold_end(
    binding_id: &str,
    action: &HotkeyAction,
    config_store: &ConfigStore,
    store: &StateStore,
    action_tx: &mpsc::Sender<UiAction>,
    on_repaint: &(dyn Fn() + Send + Sync),
    hold_memory: &mut HoldRevertMap,
) {
    match action {
        HotkeyAction::ToggleEditMode => {
            if let Some((prev_edit, prev_visible)) = hold_memory.edit_mode.remove(binding_id) {
                store.update(|s| {
                    s.edit_mode = prev_edit;
                    s.overlay_visible = prev_visible;
                    if !prev_edit {
                        clear_hotkey_recording_fields(s);
                    }
                });
                if !prev_edit {
                    let _ = action_tx.try_send(UiAction::CloseEditMode);
                }
                on_repaint();
            }
        }
        HotkeyAction::ToggleVisibility | HotkeyAction::ShowOverlay | HotkeyAction::HideOverlay => {
            if let Some(prev) = hold_memory.visibility.remove(binding_id) {
                store.update(|s| s.overlay_visible = prev);
                on_repaint();
            }
        }
        HotkeyAction::SwitchHudProfile { .. } | HotkeyAction::SwitchHudProfileSlot { .. } => {
            if let Some((prev_id, prev_auto)) = hold_memory.profile_id.remove(binding_id) {
                config_store.hud_workspace().update(|ws| {
                    if ws.profiles.iter().any(|p| p.id == prev_id) {
                        ws.active_profile_id = prev_id;
                    }
                    ws.bindings.enabled = prev_auto;
                });
                on_repaint();
            }
        }
        HotkeyAction::ToggleAudioMute => {
            if let Some(prev) = hold_memory.audio_muted.remove(binding_id) {
                store.update(|s| s.audio_muted = prev);
                on_repaint();
            }
        }
        HotkeyAction::ToggleAutoSwitchProfiles => {
            if let Some(prev) = hold_memory.auto_switch.remove(binding_id) {
                config_store.hud_workspace().update(|ws| {
                    ws.bindings.enabled = prev;
                });
                on_repaint();
            }
        }
        HotkeyAction::ToggleHideWhenUnfocused => {
            if let Some(prev) = hold_memory.hide_when_unfocused.remove(binding_id) {
                config_store.update(|c| {
                    c.overlay.hide_when_unfocused = prev;
                });
                on_repaint();
            }
        }
        HotkeyAction::ToggleAudioEnabled => {
            if let Some(prev) = hold_memory.audio_enabled.remove(binding_id) {
                config_store.update(|c| c.audio.enabled = prev);
                on_repaint();
            }
        }
        HotkeyAction::ToggleAtomicNode { .. } => {
            if let Some(saved) = hold_memory.node_states.remove(binding_id) {
                restore_node_states(config_store, &saved);
                on_repaint();
            }
        }
        HotkeyAction::ToggleLocalTelemetryHud => {
            restore_module_group(
                config_store,
                ModuleGroup::Telemetry,
                binding_id,
                hold_memory,
            );
            on_repaint();
        }
        HotkeyAction::ToggleMinimap => {
            restore_module_group(config_store, ModuleGroup::Minimap, binding_id, hold_memory);
            on_repaint();
        }
        HotkeyAction::ToggleScoutPanel => {
            restore_module_group(config_store, ModuleGroup::Scout, binding_id, hold_memory);
            on_repaint();
        }
        HotkeyAction::ToggleForceBar => {
            restore_module_group(config_store, ModuleGroup::ForceBar, binding_id, hold_memory);
            on_repaint();
        }
        HotkeyAction::ToggleAllyBar => {
            restore_module_group(config_store, ModuleGroup::AllyBar, binding_id, hold_memory);
            on_repaint();
        }
        HotkeyAction::ToggleTacticalToasts => {
            restore_module_group(config_store, ModuleGroup::Toasts, binding_id, hold_memory);
            on_repaint();
        }
        HotkeyAction::ToggleHangarPanel => {
            restore_module_group(config_store, ModuleGroup::Hangar, binding_id, hold_memory);
            on_repaint();
        }
        _ => {}
    }
}

fn cycle_hud_profile(
    config_store: &ConfigStore,
    store: &StateStore,
    delta: isize,
    lang: UiLanguage,
) -> Option<(String, usize, usize)> {
    let snap = store.load();
    let res_ctx = resolution_context_from_snap(&snap);
    let mut switched = None;
    config_store.hud_workspace().update(|ws| {
        if ws.profiles.is_empty() {
            return;
        }
        let resolved_id = ws.resolve_stack(&res_ctx).base_profile_id;
        let cur = ws
            .profiles
            .iter()
            .position(|p| p.id == resolved_id)
            .unwrap_or(0);
        let len = ws.profiles.len();
        let next = if len < 2 {
            cur
        } else if delta >= 0 {
            (cur + 1) % len
        } else {
            (cur + len - 1) % len
        };
        if let Some(target) = ws.profiles.get(next) {
            let target_id = target.id.clone();
            let name = lang
                .template_meta(&target.id)
                .map_or_else(|| target.name.clone(), |(n, _)| n.to_owned());
            if (ws.bindings.enabled || ws.routing.enabled)
                && ws.resolve_stack(&res_ctx).base_profile_id != target_id
            {
                ws.bindings.enabled = false;
                ws.routing.enabled = false;
            }
            ws.active_profile_id = target_id;
            switched = Some((name, next + 1, len));
        }
    });
    switched
}

#[derive(Debug, Clone, Copy)]
enum ModuleGroup {
    Telemetry,
    Minimap,
    Scout,
    ForceBar,
    AllyBar,
    Toasts,
    Hangar,
}

fn widget_matches_module_group(kind: &WidgetKind, group: ModuleGroup) -> bool {
    match group {
        ModuleGroup::Telemetry => matches!(
            kind,
            WidgetKind::MetricReadout { .. }
                | WidgetKind::ProgressBar { .. }
                | WidgetKind::RadialGauge { .. }
                | WidgetKind::Sparkline { .. }
                | WidgetKind::CompassTape { .. }
                | WidgetKind::AttitudeIndicator { .. }
                | WidgetKind::StatusBadge { .. }
                | WidgetKind::DamagedModules { .. }
                | WidgetKind::CrewPips { .. }
                | WidgetKind::VehicleIdentity { .. }
                | WidgetKind::GridSectorBadge { .. }
        ),
        ModuleGroup::Minimap => matches!(kind, WidgetKind::TacticalMap(_)),
        ModuleGroup::Scout => matches!(
            kind,
            WidgetKind::EnemySquadronHeader { .. }
                | WidgetKind::EnemyClassRatioBar { .. }
                | WidgetKind::EnemyFlagsBar
                | WidgetKind::EnemyRoster(_)
                | WidgetKind::OpeningSectorsSummary { .. }
                | WidgetKind::ScoutStatusHint
        ),
        ModuleGroup::ForceBar => matches!(
            kind,
            WidgetKind::BattleClock { .. }
                | WidgetKind::TacticalGateBadge { .. }
                | WidgetKind::OpposingTicketBar { .. }
                | WidgetKind::ForceCounter { .. }
                | WidgetKind::CaptureZoneDiamond { .. }
        ),
        ModuleGroup::AllyBar => matches!(
            kind,
            WidgetKind::SquadHeader { .. } | WidgetKind::AllyRoster(_)
        ),
        ModuleGroup::Toasts => matches!(
            kind,
            WidgetKind::CommanderPingCard { .. } | WidgetKind::TacticalCalloutsFeed { .. }
        ),
        ModuleGroup::Hangar => matches!(
            kind,
            WidgetKind::HangarChecklist { .. }
                | WidgetKind::HangarQueueRadar { .. }
                | WidgetKind::PreBattleSetupTable { .. }
                | WidgetKind::PostBattleDebrief { .. }
        ),
    }
}

fn set_legacy_module_flag(config_store: &ConfigStore, group: ModuleGroup, enabled: bool) {
    config_store.update(|c| match group {
        ModuleGroup::Telemetry => c.hud.enabled = enabled,
        ModuleGroup::Minimap => c.squadron.show_minimap = enabled,
        ModuleGroup::Scout => c.squadron.show_scout_panel = enabled,
        ModuleGroup::ForceBar => c.squadron.show_force_bar = enabled,
        ModuleGroup::AllyBar => c.squadron.show_ally_bar = enabled,
        ModuleGroup::Toasts => c.squadron.show_tactical_toasts = enabled,
        ModuleGroup::Hangar => c.squadron.show_hangar_panel = enabled,
    });
}

fn flip_legacy_module_flag(config_store: &ConfigStore, group: ModuleGroup) -> bool {
    let mut prev = false;
    config_store.update(|c| match group {
        ModuleGroup::Telemetry => {
            prev = c.hud.enabled;
            c.hud.enabled = !prev;
        }
        ModuleGroup::Minimap => {
            prev = c.squadron.show_minimap;
            c.squadron.show_minimap = !prev;
        }
        ModuleGroup::Scout => {
            prev = c.squadron.show_scout_panel;
            c.squadron.show_scout_panel = !prev;
        }
        ModuleGroup::ForceBar => {
            prev = c.squadron.show_force_bar;
            c.squadron.show_force_bar = !prev;
        }
        ModuleGroup::AllyBar => {
            prev = c.squadron.show_ally_bar;
            c.squadron.show_ally_bar = !prev;
        }
        ModuleGroup::Toasts => {
            prev = c.squadron.show_tactical_toasts;
            c.squadron.show_tactical_toasts = !prev;
        }
        ModuleGroup::Hangar => {
            prev = c.squadron.show_hangar_panel;
            c.squadron.show_hangar_panel = !prev;
        }
    });
    prev
}

fn snapshot_and_toggle_module_group(
    config_store: &ConfigStore,
    store: &StateStore,
    group: ModuleGroup,
) -> (bool, Vec<(String, String, bool)>) {
    let prev_flag = flip_legacy_module_flag(config_store, group);
    let snap = store.load();
    let mut saved = Vec::new();
    config_store.hud_workspace().update(|ws| {
        let prof = resolve_base_profile_mut(ws, &snap);
        if prof.builtin {
            return;
        }
        let prof_id = prof.id.clone();
        let any_enabled = prof.nodes.iter().any(|n| {
            matches!(&n.content, NodeContent::Widget(w) if widget_matches_module_group(w, group))
                && n.enabled
        });
        let target = !any_enabled;
        for node in &mut prof.nodes {
            if matches!(&node.content, NodeContent::Widget(w) if widget_matches_module_group(w, group))
            {
                saved.push((prof_id.clone(), node.id.clone(), node.enabled));
                node.enabled = target;
            }
        }
    });
    (prev_flag, saved)
}

fn toggle_module_group(
    config_store: &ConfigStore,
    store: &StateStore,
    group: ModuleGroup,
    persist: bool,
    action_tx: &mpsc::Sender<UiAction>,
    on_repaint: &(dyn Fn() + Send + Sync),
) {
    let _ = snapshot_and_toggle_module_group(config_store, store, group);
    if persist {
        // `SaveConfigQuiet` persists both `settings.json` (including `hud_workspace`) and `local.json`.
        let _ = action_tx.try_send(UiAction::SaveConfigQuiet);
    }
    on_repaint();
}

fn restore_node_states(config_store: &ConfigStore, saved: &[(String, String, bool)]) {
    config_store.hud_workspace().update(|ws| {
        for (prof_id, node_id, prev_enabled) in saved {
            if let Some(prof) = ws
                .profiles
                .iter_mut()
                .find(|p| p.id == *prof_id && !p.builtin)
                && let Some(node) = prof.nodes.iter_mut().find(|n| n.id == *node_id)
            {
                node.enabled = *prev_enabled;
            }
        }
    });
}

fn restore_module_group(
    config_store: &ConfigStore,
    group: ModuleGroup,
    binding_id: &str,
    hold_memory: &mut HoldRevertMap,
) {
    if let Some(prev_flag) = hold_memory.legacy_module_flag.remove(binding_id) {
        set_legacy_module_flag(config_store, group, prev_flag);
    }
    if let Some(saved) = hold_memory.node_states.remove(binding_id) {
        restore_node_states(config_store, &saved);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use overlay_core::config::ClientConfig;
    use overlay_core::hud_schema::HudWorkspace;
    use overlay_core::protocol::CommanderActionKind;
    use overlay_core::state::AppSnapshot;

    #[test]
    fn dispatches_while_held_visibility_profile_node_and_one_shot_actions() {
        let mut ws = HudWorkspace::default();
        // Duplicate the built-in default preset into an editable user profile for node toggle test.
        let first_id = ws.duplicate_active_profile();
        let second_id = ws.create_blank_profile("Second");
        ws.active_profile_id.clone_from(&first_id);
        let first_node_id = ws.active_profile().nodes[0].id.clone();
        let first_node_orig = ws.active_profile().nodes[0].enabled;

        let cfg_store = ConfigStore::new_with_hud_workspace(ClientConfig::default(), ws);
        let state_store = StateStore::new(AppSnapshot::default());
        let (tx, mut rx) = mpsc::channel(16);
        let mut hold_mem = HoldRevertMap::default();
        let noop = || {};

        // 1. WhileHeld HideOverlay hides on HoldStart and restores on HoldEnd.
        assert!(state_store.load().overlay_visible);
        dispatch_hotkey_events(
            vec![HotkeyDispatch::HoldStart {
                binding_id: "h_vis".to_owned(),
                action: HotkeyAction::HideOverlay,
            }],
            &cfg_store,
            &state_store,
            &tx,
            &noop,
            &mut hold_mem,
        );
        assert!(!state_store.load().overlay_visible);
        dispatch_hotkey_events(
            vec![HotkeyDispatch::HoldEnd {
                binding_id: "h_vis".to_owned(),
                action: HotkeyAction::HideOverlay,
            }],
            &cfg_store,
            &state_store,
            &tx,
            &noop,
            &mut hold_mem,
        );
        assert!(state_store.load().overlay_visible);

        // 2. WhileHeld SwitchHudProfile switches temporarily and restores previous profile.
        dispatch_hotkey_events(
            vec![HotkeyDispatch::HoldStart {
                binding_id: "h_prof".to_owned(),
                action: HotkeyAction::SwitchHudProfile {
                    profile_id: second_id.clone(),
                },
            }],
            &cfg_store,
            &state_store,
            &tx,
            &noop,
            &mut hold_mem,
        );
        assert_eq!(
            cfg_store.hud_workspace().load().active_profile_id,
            second_id
        );
        dispatch_hotkey_events(
            vec![HotkeyDispatch::HoldEnd {
                binding_id: "h_prof".to_owned(),
                action: HotkeyAction::SwitchHudProfile {
                    profile_id: second_id.clone(),
                },
            }],
            &cfg_store,
            &state_store,
            &tx,
            &noop,
            &mut hold_mem,
        );
        assert_eq!(cfg_store.hud_workspace().load().active_profile_id, first_id);

        // 3. WhileHeld ToggleAtomicNode flips and restores cleanly.
        dispatch_hotkey_events(
            vec![HotkeyDispatch::HoldStart {
                binding_id: "h_node".to_owned(),
                action: HotkeyAction::ToggleAtomicNode {
                    node_id: first_node_id.clone(),
                },
            }],
            &cfg_store,
            &state_store,
            &tx,
            &noop,
            &mut hold_mem,
        );
        assert_eq!(
            cfg_store.hud_workspace().load().active_profile().nodes[0].enabled,
            !first_node_orig
        );
        dispatch_hotkey_events(
            vec![HotkeyDispatch::HoldEnd {
                binding_id: "h_node".to_owned(),
                action: HotkeyAction::ToggleAtomicNode {
                    node_id: first_node_id,
                },
            }],
            &cfg_store,
            &state_store,
            &tx,
            &noop,
            &mut hold_mem,
        );
        assert_eq!(
            cfg_store.hud_workspace().load().active_profile().nodes[0].enabled,
            first_node_orig
        );

        // 3b. Modifying a built-in preset via ToggleAtomicNode / AdjustHudOpacity silently
        // copy-on-writes into an editable copy and swaps active_profile_id, leaving the built-in untouched.
        cfg_store.hud_workspace().update(|ws| {
            ws.active_profile_id = "default_tactical".to_owned();
        });
        let builtin_node_id = cfg_store.hud_workspace().load().active_profile().nodes[0]
            .id
            .clone();
        let builtin_node_orig = cfg_store.hud_workspace().load().active_profile().nodes[0].enabled;
        dispatch_hotkey_events(
            vec![
                HotkeyDispatch::Trigger {
                    binding_id: "t_builtin_node".to_owned(),
                    action: HotkeyAction::ToggleAtomicNode {
                        node_id: builtin_node_id,
                    },
                },
                HotkeyDispatch::Trigger {
                    binding_id: "t_builtin_op".to_owned(),
                    action: HotkeyAction::AdjustHudOpacity { delta_pct: -20 },
                },
            ],
            &cfg_store,
            &state_store,
            &tx,
            &noop,
            &mut hold_mem,
        );
        let ws_after_cow = cfg_store.hud_workspace().load();
        assert_ne!(ws_after_cow.active_profile_id, "default_tactical");
        assert!(!ws_after_cow.is_active_profile_builtin());
        assert_eq!(
            ws_after_cow.active_profile().nodes[0].enabled,
            !builtin_node_orig
        );
        assert!((ws_after_cow.active_profile().master_opacity - 0.80).abs() < 1e-4);
        let factory = ws_after_cow
            .profiles
            .iter()
            .find(|p| p.id == "default_tactical")
            .expect("built-in preset preserved");
        assert_eq!(factory.nodes[0].enabled, builtin_node_orig);
        assert!((factory.master_opacity - 1.0).abs() < 1e-4);
        // Drain quiet save actions emitted by copy-on-write edits before step 4.
        let mut saw_ws_save = false;
        while let Ok(act) = rx.try_recv() {
            if matches!(act, UiAction::SaveHudWorkspaceQuiet) {
                saw_ws_save = true;
            }
        }
        assert!(
            saw_ws_save,
            "copy-on-write hotkey edit must persist HUD workspace"
        );

        // 4. OpenHudStudio increments sequence and opens edit mode; CommanderPing sends UiAction.
        dispatch_hotkey_events(
            vec![
                HotkeyDispatch::Trigger {
                    binding_id: "t_studio".to_owned(),
                    action: HotkeyAction::OpenHudStudio,
                },
                HotkeyDispatch::Trigger {
                    binding_id: "t_cmd".to_owned(),
                    action: HotkeyAction::CommanderPing {
                        action: CommanderActionKind::Ping,
                        sector: "D5".to_owned(),
                        note: "Push".to_owned(),
                    },
                },
            ],
            &cfg_store,
            &state_store,
            &tx,
            &noop,
            &mut hold_mem,
        );
        assert!(state_store.load().edit_mode);
        assert_eq!(state_store.load().hud_studio_toggle_seq, 1);
        match rx.try_recv().expect("commander action sent") {
            UiAction::CommanderAction {
                action,
                sector,
                note,
                ..
            } => {
                assert_eq!(action, CommanderActionKind::Ping);
                assert_eq!(sector.as_deref(), Some("D5"));
                assert_eq!(note.as_deref(), Some("Push"));
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn switch_hud_profile_slot_and_cycle_override_auto_switch_and_emit_osd() {
        let mut ws = overlay_core::hud_schema::HudWorkspace::default();
        let builtin_count = ws.profiles.len();
        let air_id = ws.create_blank_profile("Air Preset");
        let ground_id = ws.create_blank_profile("Ground Preset");
        let total = builtin_count + 2;
        let ground_slot = u8::try_from(total).expect("slot fits u8");
        ws.bindings.enabled = true;
        ws.bindings.hangar_profile_id = Some(air_id.clone());

        let cfg_store = ConfigStore::new_with_hud_workspace(ClientConfig::default(), ws);
        let state_store = StateStore::new(AppSnapshot::default());
        let (tx, _rx) = mpsc::channel(16);
        let noop = || {};
        let mut hold_mem = HoldRevertMap::default();

        // Direct slot activates Ground Preset, pauses conflicting auto-switch, and shows OSD.
        dispatch_hotkey_events(
            vec![HotkeyDispatch::Trigger {
                binding_id: "std_profile_slot_ground".to_owned(),
                action: HotkeyAction::SwitchHudProfileSlot { slot: ground_slot },
            }],
            &cfg_store,
            &state_store,
            &tx,
            &noop,
            &mut hold_mem,
        );
        let ws_after = cfg_store.hud_workspace().load();
        assert_eq!(ws_after.active_profile_id, ground_id);
        assert!(!ws_after.bindings.enabled);
        let (osd_txt, exp) = state_store
            .load()
            .hotkey_osd
            .clone()
            .expect("OSD emitted on preset slot switch");
        assert!(osd_txt.contains("Ground Preset"));
        assert!(osd_txt.contains(&format!("({total}/{total})")));
        assert!(exp > 0);

        // Cycle previous wraps cleanly back to Air Preset.
        dispatch_hotkey_events(
            vec![HotkeyDispatch::Trigger {
                binding_id: "std_cycle_profile_prev".to_owned(),
                action: HotkeyAction::CycleHudProfilePrev,
            }],
            &cfg_store,
            &state_store,
            &tx,
            &noop,
            &mut hold_mem,
        );
        assert_eq!(cfg_store.hud_workspace().load().active_profile_id, air_id);

        // Regression: toggling auto-switch off then back on restores `routing.enabled` when rules exist.
        cfg_store.hud_workspace().update(|ws| {
            ws.routing.enabled = true;
            ws.routing
                .rules
                .push(overlay_core::hud_schema::ProfileRoutingRule::default());
        });
        dispatch_hotkey_events(
            vec![HotkeyDispatch::Trigger {
                binding_id: "toggle_auto".to_owned(),
                action: HotkeyAction::ToggleAutoSwitchProfiles,
            }],
            &cfg_store,
            &state_store,
            &tx,
            &noop,
            &mut hold_mem,
        );
        assert!(!cfg_store.hud_workspace().load().routing.enabled);
        dispatch_hotkey_events(
            vec![HotkeyDispatch::Trigger {
                binding_id: "toggle_auto".to_owned(),
                action: HotkeyAction::ToggleAutoSwitchProfiles,
            }],
            &cfg_store,
            &state_store,
            &tx,
            &noop,
            &mut hold_mem,
        );
        assert!(cfg_store.hud_workspace().load().bindings.enabled);
        assert!(cfg_store.hud_workspace().load().routing.enabled);
    }
}
