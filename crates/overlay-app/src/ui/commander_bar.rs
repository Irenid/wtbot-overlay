//! Always-clickable War Thunder 2.63 flat Commander action bar for `windowed` mode
//! (`POST /commander/action`).

use overlay_core::i18n::UiLanguage;
use overlay_core::permissions::Capability;
use overlay_core::protocol::CommanderActionKind;
use overlay_core::state::AppSnapshot;

use super::edit_mode::UiAction;
use super::theme::{COLOR_GOLD, COLOR_MUTED, rt_accent, rt_micro};
use super::wt_widgets::{WtButtonTone, wt_small_button, wt_text_input};

/// Persistent input state for quick commander sector pings.
#[derive(Default)]
pub(crate) struct CommanderBarState {
    pub(crate) sector: String,
    pub(crate) note: String,
}

impl CommanderBarState {
    pub(crate) fn render(
        &mut self,
        ui: &mut egui::Ui,
        snap: &AppSnapshot,
        lang: UiLanguage,
        actions: &mut Vec<UiAction>,
    ) {
        let perms = snap.permissions();
        let can_cmd =
            perms.contains(Capability::ManageRoom) || perms.contains(Capability::ViewSetupHints);
        if !can_cmd {
            return;
        }
        let t = &lang.text().commander;

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(rt_accent(t.title, 12.5, COLOR_GOLD));
            if wt_small_button(ui, t.accept_plan, WtButtonTone::PrimaryBlue).clicked() {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::AcceptPlan,
                    sector: None,
                    note: None,
                });
            }
            if wt_small_button(ui, t.own_plan, WtButtonTone::Standard).clicked() {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::OwnPlan,
                    sector: None,
                    note: None,
                });
            }
            if wt_small_button(ui, t.refresh_scout, WtButtonTone::Standard).clicked() {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::RefreshScout,
                    sector: None,
                    note: None,
                });
            }
            wt_text_input(ui, &mut self.sector, t.sector_placeholder, 92.0);
            wt_text_input(ui, &mut self.note, t.note_placeholder, 156.0);
            if wt_small_button(ui, t.ping, WtButtonTone::PrimaryBlue).clicked() {
                let sector = self.sector.trim().to_owned();
                let note = self.note.trim().to_owned();
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::Ping,
                    sector: (!sector.is_empty()).then_some(sector),
                    note: (!note.is_empty()).then_some(note),
                });
                self.note.clear();
            }
            if perms.contains(Capability::ManageRoom)
                && wt_small_button(ui, t.reset_match, WtButtonTone::DangerCrimson).clicked()
            {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::ResetMatch,
                    sector: None,
                    note: None,
                });
            }
        });
        if snap.member.is_none() {
            ui.label(rt_micro(t.connecting_server, 11.0, COLOR_MUTED));
        }
    }
}
