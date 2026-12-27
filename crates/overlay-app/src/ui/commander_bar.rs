//! Always-clickable War Thunder flat Commander action bar for `windowed` mode & Edit Mode
//! (`POST /commander/action`).

use overlay_core::permissions::Capability;
use overlay_core::protocol::CommanderActionKind;
use overlay_core::state::AppSnapshot;

use super::edit_mode::UiAction;
use super::theme::{COLOR_GOLD, COLOR_MUTED, rt_accent, rt_micro};
use super::wt_widgets::{WtButtonTone, paint_status_diamond, wt_small_button};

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
        actions: &mut Vec<UiAction>,
    ) {
        let perms = snap.permissions();
        let can_cmd =
            perms.contains(Capability::ManageRoom) || perms.contains(Capability::ViewSetupHints);
        if !can_cmd {
            return;
        }

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            paint_status_diamond(ui, COLOR_GOLD);
            ui.label(rt_accent("COMMANDER", 11.5, COLOR_GOLD));
            if wt_small_button(ui, "Accept Plan", WtButtonTone::PrimaryGold).clicked() {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::AcceptPlan,
                    sector: None,
                    note: None,
                });
            }
            if wt_small_button(ui, "Own Plan", WtButtonTone::Standard).clicked() {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::OwnPlan,
                    sector: None,
                    note: None,
                });
            }
            if wt_small_button(ui, "Refresh Scout", WtButtonTone::Standard).clicked() {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::RefreshScout,
                    sector: None,
                    note: None,
                });
            }
            ui.add(
                egui::TextEdit::singleline(&mut self.sector)
                    .hint_text("Sector (D5)")
                    .desired_width(78.0),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.note)
                    .hint_text("Callout note")
                    .desired_width(142.0),
            );
            if wt_small_button(ui, "Ping", WtButtonTone::PrimaryGold).clicked() {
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
                && wt_small_button(ui, "Reset Match", WtButtonTone::DangerCrimson).clicked()
            {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::ResetMatch,
                    sector: None,
                    note: None,
                });
            }
        });
        if snap.member.is_none() {
            ui.label(rt_micro(
                "Sign in via Options to dispatch commander actions.",
                10.0,
                COLOR_MUTED,
            ));
        }
    }
}
