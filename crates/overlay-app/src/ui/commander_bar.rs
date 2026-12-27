//! Always-clickable Commander action bar for `windowed` mode & Edit Mode (`POST /commander/action`).

use egui::RichText;
use overlay_core::permissions::Capability;
use overlay_core::protocol::CommanderActionKind;
use overlay_core::state::AppSnapshot;

use super::edit_mode::UiAction;
use super::theme::{COLOR_ACCENT, COLOR_MUTED};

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

        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("COMMANDER")
                    .color(COLOR_ACCENT)
                    .strong()
                    .size(11.0),
            );
            if ui.button("Accept Plan").clicked() {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::AcceptPlan,
                    sector: None,
                    note: None,
                });
            }
            if ui.button("Own Plan").clicked() {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::OwnPlan,
                    sector: None,
                    note: None,
                });
            }
            if ui.button("Refresh Scout").clicked() {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::RefreshScout,
                    sector: None,
                    note: None,
                });
            }
            ui.separator();
            ui.add(
                egui::TextEdit::singleline(&mut self.sector)
                    .hint_text("Sector (e.g. D5)")
                    .desired_width(82.0),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.note)
                    .hint_text("Callout note")
                    .desired_width(140.0),
            );
            if ui.button("Ping").clicked() {
                let sector = self.sector.trim().to_owned();
                let note = self.note.trim().to_owned();
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::Ping,
                    sector: (!sector.is_empty()).then_some(sector),
                    note: (!note.is_empty()).then_some(note),
                });
                self.note.clear();
            }
            if perms.contains(Capability::ManageRoom) && ui.button("Reset Match").clicked() {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::ResetMatch,
                    sector: None,
                    note: None,
                });
            }
        });
        if snap.member.is_none() {
            ui.label(
                RichText::new("Sign in via Settings to dispatch commander actions.")
                    .color(COLOR_MUTED)
                    .size(10.0),
            );
        }
    }
}
