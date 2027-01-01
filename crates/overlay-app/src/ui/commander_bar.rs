//! Always-clickable War Thunder 2.63 flat Commander action bar for `windowed` mode
//! (`POST /commander/action`).

use overlay_core::i18n::UiLanguage;
use overlay_core::permissions::Capability;
use overlay_core::protocol::CommanderActionKind;
use overlay_core::state::AppSnapshot;

use super::edit_mode::UiAction;
use super::theme::{COLOR_GOLD, font_ui, rt_accent};
use super::wt_widgets::{
    WtButtonTone, wt_measure_text_width, wt_small_button, wt_small_button_icon, wt_text_input,
};
use crate::wt_icons::{WtAtlasIcon, WtFontGlyph, has_icon_asset, paint_wt_icon};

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
        let can_plan =
            perms.contains(Capability::ManageRoom) || perms.contains(Capability::ViewSetupHints);
        let can_refresh =
            perms.contains(Capability::ManageRoom) || perms.contains(Capability::ForceRescout);
        let can_ping = can_plan || perms.contains(Capability::SubmitTelemetry);
        if !can_ping {
            return;
        }
        let t = &lang.text().commander;

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if has_icon_asset(
                ui.ctx(),
                Some(WtAtlasIcon::SquadLeader),
                Some(WtFontGlyph::Bugle),
            ) {
                paint_wt_icon(
                    ui,
                    Some(WtAtlasIcon::SquadLeader),
                    Some(WtFontGlyph::Bugle),
                    13.0,
                    COLOR_GOLD,
                );
            }
            ui.add(egui::Label::new(rt_accent(t.title, 12.5, COLOR_GOLD)).truncate());
            if can_plan
                && wt_small_button_icon(
                    ui,
                    t.accept_plan,
                    WtButtonTone::PrimaryBlue,
                    Some(WtAtlasIcon::Check),
                    Some(WtFontGlyph::Checkmark),
                )
                .clicked()
            {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::AcceptPlan,
                    sector: None,
                    note: None,
                    map_pos: None,
                });
            }
            if can_plan && wt_small_button(ui, t.own_plan, WtButtonTone::Standard).clicked() {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::OwnPlan,
                    sector: None,
                    note: None,
                    map_pos: None,
                });
            }
            if can_refresh
                && wt_small_button_icon(
                    ui,
                    t.refresh_scout,
                    WtButtonTone::Standard,
                    Some(WtAtlasIcon::Scouting),
                    Some(WtFontGlyph::Binoculars),
                )
                .clicked()
            {
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::RefreshScout,
                    sector: None,
                    note: None,
                    map_pos: None,
                });
            }
            let sector_w = (wt_measure_text_width(ui, t.sector_placeholder, font_ui(12.0)) + 26.0)
                .ceil()
                .max(92.0);
            let note_w = (wt_measure_text_width(ui, t.note_placeholder, font_ui(12.0)) + 26.0)
                .ceil()
                .max(156.0);
            wt_text_input(ui, &mut self.sector, t.sector_placeholder, sector_w);
            wt_text_input(ui, &mut self.note, t.note_placeholder, note_w);
            if wt_small_button_icon(
                ui,
                t.ping,
                WtButtonTone::PrimaryBlue,
                Some(WtAtlasIcon::ChatAttack),
                Some(WtFontGlyph::MapPin),
            )
            .clicked()
            {
                let sector = self.sector.trim().to_owned();
                let note = self.note.trim().to_owned();
                actions.push(UiAction::CommanderAction {
                    action: CommanderActionKind::Ping,
                    sector: (!sector.is_empty()).then_some(sector),
                    note: (!note.is_empty()).then_some(note),
                    map_pos: None,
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
                    map_pos: None,
                });
            }
        });
    }
}
