//! Interactive `Alt+O` edit mode: login (Discord `OAuth2` / `/overlay link`), WT IRC
//! verification, layout sliders, capture trigger, and signed self-updater controls.

use egui::RichText;
use overlay_core::config::{ClientConfig, GameLocale};
use overlay_core::permissions::Capability;
use overlay_core::protocol::ScoutState;
use overlay_core::state::AppSnapshot;

use super::theme::{COLOR_ACCENT, COLOR_DANGER, COLOR_MUTED, COLOR_OK, COLOR_WARN, panel_frame};

/// User actions emitted from the interactive `Alt+O` window.
#[derive(Debug, Clone)]
pub(crate) enum UiAction {
    StartDiscordOAuth { server_url: String },
    StartLinkCode { server_url: String },
    CancelAuth,
    Logout,
    StartWtVerify,
    ManualTabCapture { force_refresh: bool },
    ResetRoom,
    SaveConfig,
    ResetLayout,
    ApplyUpdate,
    CloseEditMode,
}

/// Renders the interactive configuration and login modal when `snap.edit_mode == true`.
pub(crate) fn render_edit_mode(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    draft_ui_scale: &mut Option<f32>,
    actions: &mut Vec<UiAction>,
) -> Option<egui::Rect> {
    if !snap.edit_mode {
        return None;
    }

    let area = egui::Area::new(egui::Id::new("edit_mode_panel"))
        .default_pos([380.0, 40.0])
        .movable(true)
        .constrain(true)
        .show(ctx, |ui| {
            panel_frame(0.94).show(ui, |ui| {
                ui.set_min_width(370.0);
                ui.set_max_width(430.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("wtbot-overlay — Settings (Alt+O)")
                            .color(COLOR_ACCENT)
                            .strong()
                            .size(14.0),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close (Esc)").clicked() {
                            actions.push(UiAction::CloseEditMode);
                        }
                    });
                });
                ui.label(
                    RichText::new("Drag any panel to move | Esc or Close to resume game")
                        .color(COLOR_MUTED)
                        .size(10.5),
                );
                ui.separator();

                // Server URL + Auth buttons (Method A + Method B + WT IRC verify + Logout).
                ui.horizontal(|ui| {
                    ui.label("Server URL:");
                    ui.add(
                        egui::TextEdit::singleline(&mut config.server.url)
                            .hint_text("https://your-wtbot-server")
                            .desired_width(290.0),
                    );
                });

                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            !snap.auth_in_progress,
                            egui::Button::new("Login via Discord"),
                        )
                        .clicked()
                    {
                        actions.push(UiAction::StartDiscordOAuth {
                            server_url: config.server.url.clone(),
                        });
                    }
                    if ui
                        .add_enabled(
                            !snap.auth_in_progress,
                            egui::Button::new("Link Code (/overlay link)"),
                        )
                        .clicked()
                    {
                        actions.push(UiAction::StartLinkCode {
                            server_url: config.server.url.clone(),
                        });
                    }
                    if snap.auth_in_progress && ui.button("Cancel Login").clicked() {
                        actions.push(UiAction::CancelAuth);
                    }
                    if snap.member.is_some() && ui.button("Verify WT").clicked() {
                        actions.push(UiAction::StartWtVerify);
                    }
                    if (snap.member.is_some() || config.session_token().is_some())
                        && ui.button("Logout").clicked()
                    {
                        actions.push(UiAction::Logout);
                    }
                });

                if let Some(code) = &snap.active_link_code {
                    ui.horizontal(|ui| {
                        ui.colored_label(
                            COLOR_WARN,
                            format!("Run in Discord: /overlay link {code}"),
                        );
                        if ui.small_button("Copy").clicked() {
                            ctx.copy_text(format!("/overlay link {code}"));
                        }
                    });
                }
                if let Some(wt_code) = &snap.active_wt_verify_code {
                    ui.horizontal(|ui| {
                        ui.colored_label(
                            COLOR_WARN,
                            format!("Send in War Thunder chat: {wt_code}"),
                        );
                        if ui.small_button("Copy").clicked() {
                            ctx.copy_text(wt_code.clone());
                        }
                    });
                }
                if let Some(banner) = &snap.status_banner {
                    ui.add(egui::Label::new(RichText::new(banner).color(COLOR_WARN)).wrap());
                }
                if let Some(member) = &snap.member {
                    let wt = member.wt_account.as_ref().map_or_else(
                        || "not linked".to_owned(),
                        |a| {
                            format!(
                                "{} ({})",
                                a.nick,
                                if a.in_roster {
                                    "in roster"
                                } else {
                                    "not in roster"
                                }
                            )
                        },
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "Signed in: {} [{}] | WT: {wt}",
                                member.display_name, member.clan_tag
                            ))
                            .color(COLOR_OK),
                        )
                        .wrap(),
                    );
                    if let Some(reason) = &member.access_blocked_reason {
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Room access blocked: {reason}"))
                                    .color(COLOR_DANGER),
                            )
                            .wrap(),
                        );
                    }
                }

                ui.separator();

                // Layout & module toggles.
                ui.add(egui::Slider::new(&mut config.overlay.opacity, 0.15..=0.95).text("Opacity"));

                // Stage UI scale in a draft while dragging so the Settings panel does not
                // resize underneath the cursor and oscillate during slider drags.
                let mut shown_scale = draft_ui_scale.unwrap_or(config.overlay.ui_scale);
                let scale_resp = ui.add(
                    egui::Slider::new(&mut shown_scale, 0.75..=2.0)
                        .step_by(0.05)
                        .text("Scale"),
                );
                if scale_resp.dragged() {
                    *draft_ui_scale = Some(shown_scale);
                } else if scale_resp.drag_stopped() || scale_resp.changed() {
                    config.overlay.ui_scale = shown_scale.clamp(0.75, 2.0);
                    *draft_ui_scale = None;
                }

                ui.horizontal(|ui| {
                    ui.label("Game kill-feed language:");
                    ui.selectable_value(&mut config.war_thunder.locale, GameLocale::En, "English");
                    ui.selectable_value(&mut config.war_thunder.locale, GameLocale::Ru, "Russian");
                });

                ui.checkbox(
                    &mut config.overlay.hide_when_unfocused,
                    "Hide overlay when War Thunder is not focused",
                );
                ui.checkbox(&mut config.hud.enabled, "WTRTI telemetry HUD");
                ui.checkbox(&mut config.squadron.show_scout_panel, "Enemy scout panel");
                ui.checkbox(&mut config.squadron.show_positions, "Opening positions");
                ui.checkbox(&mut config.squadron.show_ally_bar, "Squadron ally bar");
                ui.checkbox(
                    &mut config.squadron.share_self_telemetry,
                    "Share my live status",
                );
                ui.checkbox(
                    &mut config.capture.auto_capture_tab,
                    "Auto-capture Tab scoreboard",
                );

                ui.separator();

                ui.horizontal_wrapped(|ui| {
                    let cap_label = if snap.capture_in_progress {
                        "Capturing..."
                    } else {
                        "Capture Tab (F9)"
                    };
                    if ui
                        .add_enabled(!snap.capture_in_progress, egui::Button::new(cap_label))
                        .clicked()
                    {
                        actions.push(UiAction::ManualTabCapture {
                            force_refresh: snap.scout_state != ScoutState::Needed
                                && snap.permissions().contains(Capability::ForceRescout),
                        });
                    }
                    if snap.permissions().contains(Capability::ManageRoom)
                        && ui.button("Reset Room").clicked()
                    {
                        actions.push(UiAction::ResetRoom);
                    }
                    if ui.button("Reset Layout").clicked() {
                        actions.push(UiAction::ResetLayout);
                    }
                    if ui.button("Save Config").clicked() {
                        actions.push(UiAction::SaveConfig);
                    }
                });

                if let Some(ver) = &snap.available_update_version {
                    ui.separator();
                    let label = if snap.in_battle {
                        format!("Update v{ver} ready (wait until hangar)")
                    } else if snap.update_required {
                        format!("Required update to v{ver}")
                    } else {
                        format!("Update to v{ver}")
                    };
                    if ui
                        .add_enabled(!snap.in_battle, egui::Button::new(label))
                        .clicked()
                    {
                        actions.push(UiAction::ApplyUpdate);
                    }
                }
            });
        });

    Some(area.response.rect)
}
