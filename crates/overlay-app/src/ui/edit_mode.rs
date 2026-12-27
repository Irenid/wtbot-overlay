//! Interactive `Alt+O` edit mode: login (Discord `OAuth2` / `/overlay link`), WT IRC
//! verification, layout/display/audio controls, capture trigger, and signed self-updater.

use egui::RichText;
use overlay_core::config::{ClientConfig, DEFAULT_SERVER_URL, DisplayMode, GameLocale};
use overlay_core::permissions::Capability;
use overlay_core::protocol::{CommanderActionKind, ScoutState};
use overlay_core::state::AppSnapshot;
use overlay_core::wt8111::HudVehiclePreset;

use super::theme::{COLOR_ACCENT, COLOR_DANGER, COLOR_MUTED, COLOR_OK, COLOR_WARN, panel_frame};

/// User actions emitted from the interactive `Alt+O` settings panel, `CommanderBar`, or `HangarPanel`.
#[derive(Debug, Clone)]
pub(crate) enum UiAction {
    StartDiscordOAuth {
        server_url: String,
    },
    StartLinkCode {
        server_url: String,
    },
    CancelAuth,
    Logout,
    StartWtVerify,
    ManualTabCapture {
        force_refresh: bool,
    },
    CommanderAction {
        action: CommanderActionKind,
        sector: Option<String>,
        note: Option<String>,
    },
    JumpReplay {
        session_id: String,
        timestamp_sec: Option<u32>,
    },
    ConfirmOwnLoadout {
        decision_id: String,
        vehicle_id: String,
        ground_rb_br: Option<f32>,
    },
    LogOwnReserveHold {
        decision_id: String,
        subrole: String,
        reason: String,
    },
    SelectEditLayoutPreset(Option<HudVehiclePreset>),
    ClearVehicleLayoutPreset(HudVehiclePreset),
    ToggleAudioMute,
    ToggleEditMode,
    ResetRoom,
    SaveConfig,
    ResetLayout,
    CheckForUpdates,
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
        .default_pos([760.0, 80.0])
        .movable(true)
        .constrain(true)
        .show(ctx, |ui| {
            panel_frame(0.95).show(ui, |ui| {
                ui.set_min_width(385.0);
                ui.set_max_width(450.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "wtbot-overlay v{} — Settings (Alt+O)",
                            env!("CARGO_PKG_VERSION")
                        ))
                        .color(COLOR_ACCENT)
                        .strong()
                        .size(14.0),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close & Save (Esc)").clicked() {
                            actions.push(UiAction::CloseEditMode);
                        }
                    });
                });
                ui.horizontal_wrapped(|ui| {
                    let (wt_lbl, wt_col) = if snap.wt_connected {
                        ("War Thunder: Connected", COLOR_OK)
                    } else {
                        ("War Thunder: Waiting...", COLOR_WARN)
                    };
                    ui.label(RichText::new(wt_lbl).color(wt_col).size(11.0));
                    ui.label(RichText::new("·").color(COLOR_MUTED).size(11.0));
                    let (acc_lbl, acc_col) = match &snap.member {
                        Some(m) => (format!("Signed in: {}", m.display_name), COLOR_OK),
                        None => ("Local HUD only (not signed in)".to_owned(), COLOR_MUTED),
                    };
                    ui.label(RichText::new(acc_lbl).color(acc_col).size(11.0));
                    ui.label(RichText::new("·").color(COLOR_MUTED).size(11.0));
                    let (font_lbl, font_col) = if snap.wt_fonts_loaded {
                        ("WT Font: OK", COLOR_OK)
                    } else {
                        ("WT Font: Default", COLOR_MUTED)
                    };
                    ui.label(RichText::new(font_lbl).color(font_col).size(11.0));
                });
                ui.label(
                    RichText::new("Alt+O Settings · Alt+H Hide/Show · F9 Capture Tab · Re-launch app to open Settings")
                        .color(COLOR_MUTED)
                        .size(10.0),
                );
                #[cfg(target_os = "linux")]
                if !snap.evdev_active {
                    ui.label(
                        RichText::new("Wayland tip: add user to 'input' group (re-login) or bind 'pkill -USR1 wtbot-overlay' for Alt+O")
                            .color(COLOR_WARN)
                            .size(10.0),
                    );
                }
                ui.separator();

                // Server URL + Auth buttons (Method A + Method B + WT IRC verify + Logout).
                ui.horizontal(|ui| {
                    ui.label("Server URL:");
                    ui.add(
                        egui::TextEdit::singleline(&mut config.server.url)
                            .hint_text("https://bot.epsti.site")
                            .desired_width(295.0),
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
                        if config.server.url.trim().is_empty() {
                            DEFAULT_SERVER_URL.clone_into(&mut config.server.url);
                        }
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
                        if config.server.url.trim().is_empty() {
                            DEFAULT_SERVER_URL.clone_into(&mut config.server.url);
                        }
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

                // Display mode (applies on next launch or via --windowed) + layout sliders.
                ui.horizontal(|ui| {
                    ui.label("Display mode (restart):");
                    ui.selectable_value(
                        &mut config.overlay.display_mode,
                        DisplayMode::Overlay,
                        "Overlay HUD",
                    );
                    ui.selectable_value(
                        &mut config.overlay.display_mode,
                        DisplayMode::Windowed,
                        "Windowed (2nd mon)",
                    );
                });

                ui.add(egui::Slider::new(&mut config.overlay.opacity, 0.15..=0.95).text("Opacity"));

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

                // Audio alert settings + instant mute toggle.
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut config.audio.enabled, "Audio alerts");
                    let mute_lbl = if snap.audio_muted {
                        "Unmute"
                    } else {
                        "Quick Mute"
                    };
                    if ui.small_button(mute_lbl).clicked() {
                        actions.push(UiAction::ToggleAudioMute);
                    }
                });
                if config.audio.enabled {
                    ui.add(egui::Slider::new(&mut config.audio.volume, 0.0..=1.0).text("Volume"));
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut config.audio.alert_critical, "CRITICAL");
                        ui.checkbox(&mut config.audio.alert_action, "ACTION");
                        ui.checkbox(&mut config.audio.alert_commander_ping, "CMD Ping");
                    });
                }

                ui.separator();
                ui.checkbox(
                    &mut config.overlay.per_vehicle_presets,
                    "Auto-switch HUD layout by vehicle (Air / Heli / Ground)",
                );
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Edit preset:").color(COLOR_MUTED).size(11.0));
                    let choices: [(Option<HudVehiclePreset>, &str); 4] = [
                        (None, "Default"),
                        (Some(HudVehiclePreset::Air), "Air"),
                        (Some(HudVehiclePreset::Heli), "Heli"),
                        (Some(HudVehiclePreset::Ground), "Ground"),
                    ];
                    for (preset, label) in choices {
                        let selected = snap.edit_layout_preset == preset;
                        if ui.selectable_label(selected, label).clicked() && !selected {
                            actions.push(UiAction::SelectEditLayoutPreset(preset));
                        }
                    }
                    if let Some(preset) = snap.edit_layout_preset {
                        let has_custom = match preset {
                            HudVehiclePreset::Air => config.overlay.air_preset.is_some(),
                            HudVehiclePreset::Heli => config.overlay.heli_preset.is_some(),
                            HudVehiclePreset::Ground => config.overlay.ground_preset.is_some(),
                        };
                        if has_custom && ui.small_button("Revert to Default").clicked() {
                            actions.push(UiAction::ClearVehicleLayoutPreset(preset));
                        }
                    }
                });

                ui.separator();
                ui.checkbox(
                    &mut config.overlay.hide_when_unfocused,
                    "Hide overlay when War Thunder is not focused",
                );
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut config.hud.enabled, "WTRTI HUD");
                    ui.checkbox(&mut config.squadron.show_force_bar, "Force bar");
                    ui.checkbox(&mut config.squadron.show_scout_panel, "Enemy scout");
                    ui.checkbox(&mut config.squadron.show_positions, "Positions");
                    ui.checkbox(&mut config.squadron.show_ally_bar, "Ally bar");
                    ui.checkbox(&mut config.squadron.show_tactical_toasts, "Toasts");
                    ui.checkbox(&mut config.squadron.show_hangar_panel, "Hangar card");
                });
                ui.checkbox(
                    &mut config.squadron.share_self_telemetry,
                    "Share my live status with squadron",
                );
                ui.checkbox(
                    &mut config.capture.auto_capture_tab,
                    "Auto-capture Tab scoreboard (incl. passive flags refresh)",
                );
                #[cfg(target_os = "linux")]
                ui.checkbox(
                    &mut config.capture.wayland_evdev_tab,
                    "Wayland direct hotkeys & Tab watcher (evdev, auto if in input group)",
                );
                ui.checkbox(
                    &mut config.updater.auto_apply_in_hangar,
                    "Auto-update in hangar (verified Ed25519, never mid-battle)",
                );

                ui.separator();

                ui.horizontal_wrapped(|ui| {
                    let can_force = snap.scout_state != ScoutState::Needed
                        && snap.permissions().contains(Capability::ForceRescout);
                    let cap_label = if snap.capture_in_progress {
                        "Capturing..."
                    } else if snap.wants_flags_refresh
                        && snap.scout_state == ScoutState::Ready
                        && !can_force
                    {
                        "Refresh Flags (F9)"
                    } else {
                        "Capture Tab (F9)"
                    };
                    if ui
                        .add_enabled(!snap.capture_in_progress, egui::Button::new(cap_label))
                        .clicked()
                    {
                        actions.push(UiAction::ManualTabCapture {
                            force_refresh: can_force,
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
                    if ui.button("Check Updates").clicked() {
                        actions.push(UiAction::CheckForUpdates);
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
