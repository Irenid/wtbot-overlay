//! Tabbed interactive `Alt+O` Control Center:
//! 1. `Overview` — live status pills, Discord `OAuth2` / Link Code / WT IRC verify, quick actions
//! 2. `HUD & Layout` — opacity/scale, 2-column widget toggles, WTRTI metric toggles, vehicle presets
//! 3. `Battle & Audio` — kill-feed language, Tab auto-capture, evdev status, audio alerts
//! 4. `Display & Startup` — live multi-monitor selector, display mode, Auto-launch with War Thunder
//! 5. `Updates` — version status, check interval, hangar auto-update, release notes & 1-click install

use std::time::{SystemTime, UNIX_EPOCH};

use egui::RichText;
use overlay_core::config::{ClientConfig, DEFAULT_SERVER_URL, DisplayMode, GameLocale};
use overlay_core::permissions::Capability;
use overlay_core::protocol::{CommanderActionKind, ScoutState};
use overlay_core::state::{AppSnapshot, ConnectionState};
use overlay_core::wt8111::HudVehiclePreset;
use overlay_net::updater::current_target_key;

use super::theme::{
    COLOR_ACCENT, COLOR_DANGER, COLOR_MUTED, COLOR_OK, COLOR_WARN, card_frame, panel_frame,
    section_heading, status_pill, tab_button,
};

/// Active tab inside the `Alt+O` Settings Control Center.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SettingsTab {
    #[default]
    Overview,
    HudLayout,
    BattleAudio,
    DisplayStartup,
    Updates,
}

/// User actions emitted from the interactive `Alt+O` Control Center, `CommanderBar`, or `HangarPanel`.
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
    ToggleOverlayVisibility,
    ToggleEditMode,
    SetAutoLaunchWithGame(bool),
    StopBackgroundWatcher,
    ResetRoom,
    SaveConfig,
    ResetLayout,
    CheckForUpdates,
    ApplyUpdate,
    OpenReleasesPage,
    CloseEditMode,
    ExitOverlay,
}

fn format_elapsed_since(ms: Option<u64>) -> String {
    let Some(ts) = ms else {
        return "Not checked yet".to_owned();
    };
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    if now_ms <= ts {
        return "Just now".to_owned();
    }
    let secs = (now_ms - ts) / 1_000;
    if secs < 45 {
        "Just now".to_owned()
    } else if secs < 3_600 {
        format!("{}m ago", secs / 60)
    } else {
        format!("{}h ago", secs / 3_600)
    }
}

/// Renders the tabbed interactive Settings modal when `snap.edit_mode == true`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_edit_mode(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    active_tab: &mut SettingsTab,
    draft_ui_scale: &mut Option<f32>,
    actions: &mut Vec<UiAction>,
) -> Option<egui::Rect> {
    if !snap.edit_mode {
        return None;
    }

    // Center dynamically on the active display so Settings never clips off 720p/1080p/4K screens.
    let screen = ctx.screen_rect();
    let default_w = 500.0_f32;
    let default_h = 460.0_f32;
    let default_pos = egui::pos2(
        ((screen.width() - default_w) * 0.5).max(16.0),
        ((screen.height() - default_h) * 0.42).max(20.0),
    );

    let area = egui::Area::new(egui::Id::new("edit_mode_panel"))
        .default_pos(default_pos)
        .movable(true)
        .constrain(true)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            panel_frame(0.95).show(ui, |ui| {
                ui.set_min_width(480.0);
                ui.set_max_width(520.0);

                // ── Header Bar ───────────────────────────────────────────────────────
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("wtbot-overlay v{}", env!("CARGO_PKG_VERSION")))
                            .color(COLOR_ACCENT)
                            .strong()
                            .size(14.5),
                    );
                    ui.label(RichText::new("Settings").color(COLOR_MUTED).size(12.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button(RichText::new("Quit").color(COLOR_DANGER))
                            .on_hover_text("Exit overlay window")
                            .clicked()
                        {
                            actions.push(UiAction::ExitOverlay);
                        }
                        if ui.button("Done & Save (Esc)").clicked() {
                            actions.push(UiAction::CloseEditMode);
                        }
                    });
                });

                ui.add_space(6.0);

                // ── Segmented Tab Bar ────────────────────────────────────────────────
                let update_badge = snap.available_update_version.as_ref().map(|_| {
                    if snap.update_required {
                        COLOR_DANGER
                    } else {
                        COLOR_OK
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if tab_button(ui, *active_tab == SettingsTab::Overview, "Overview", None) {
                        *active_tab = SettingsTab::Overview;
                    }
                    if tab_button(
                        ui,
                        *active_tab == SettingsTab::HudLayout,
                        "HUD & Layout",
                        None,
                    ) {
                        *active_tab = SettingsTab::HudLayout;
                    }
                    if tab_button(
                        ui,
                        *active_tab == SettingsTab::BattleAudio,
                        "Battle & Audio",
                        None,
                    ) {
                        *active_tab = SettingsTab::BattleAudio;
                    }
                    if tab_button(
                        ui,
                        *active_tab == SettingsTab::DisplayStartup,
                        "Display & Startup",
                        None,
                    ) {
                        *active_tab = SettingsTab::DisplayStartup;
                    }
                    if tab_button(
                        ui,
                        *active_tab == SettingsTab::Updates,
                        "Updates",
                        update_badge,
                    ) {
                        *active_tab = SettingsTab::Updates;
                    }
                });

                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);

                // ── Active Tab Content (bounded scroll height) ───────────────────────
                let max_body_h = (screen.height() - 180.0).clamp(240.0, 420.0);
                egui::ScrollArea::vertical()
                    .id_salt(("settings_scroll", *active_tab as u8))
                    .max_height(max_body_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| match *active_tab {
                        SettingsTab::Overview => {
                            render_overview_tab(ctx, ui, snap, config, actions);
                        }
                        SettingsTab::HudLayout => {
                            render_hud_layout_tab(ui, snap, config, draft_ui_scale, actions);
                        }
                        SettingsTab::BattleAudio => {
                            render_battle_audio_tab(ui, snap, config, actions);
                        }
                        SettingsTab::DisplayStartup => {
                            render_display_startup_tab(ui, snap, config, actions);
                        }
                        SettingsTab::Updates => render_updates_tab(ui, snap, config, actions),
                    });

                ui.add_space(4.0);
                ui.separator();

                // ── Persistent Slim Footer ───────────────────────────────────────────
                ui.horizontal(|ui| {
                    if let Some(banner) = &snap.status_banner {
                        ui.add(
                            egui::Label::new(RichText::new(banner).color(COLOR_WARN).size(11.0))
                                .wrap(),
                        );
                    } else {
                        ui.label(
                            RichText::new("Alt+O Settings · Alt+H Hide/Show · F9 Capture Tab")
                                .color(COLOR_MUTED)
                                .size(10.5),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Save").clicked() {
                            actions.push(UiAction::SaveConfig);
                        }
                    });
                });
            });
        });

    Some(area.response.rect)
}

fn render_overview_tab(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    actions: &mut Vec<UiAction>,
) {
    // 1. Live System & Game Status Pills
    card_frame().show(ui, |ui| {
        section_heading(ui, "LIVE STATUS");
        ui.horizontal_wrapped(|ui| {
            let (wt_col, wt_txt) = if snap.in_battle {
                (COLOR_OK, "War Thunder: In Battle")
            } else if snap.wt_connected {
                (COLOR_OK, "War Thunder: Hangar")
            } else {
                (COLOR_WARN, "War Thunder: Waiting")
            };
            status_pill(ui, wt_col, wt_txt);

            let (srv_col, srv_txt) = match &snap.connection {
                ConnectionState::Connected => (
                    COLOR_OK,
                    snap.member.as_ref().map_or_else(
                        || "Server: Connected".to_owned(),
                        |m| format!("Squadron: [{}]", m.clan_tag),
                    ),
                ),
                ConnectionState::Connecting => (COLOR_WARN, "Server: Connecting...".to_owned()),
                ConnectionState::Revoked { .. } => (COLOR_DANGER, "Session Revoked".to_owned()),
                ConnectionState::Disconnected => (COLOR_MUTED, "Local HUD Only".to_owned()),
            };
            status_pill(ui, srv_col, &srv_txt);

            let mon_label = snap
                .active_monitor_name
                .as_deref()
                .map_or_else(|| "Screen: Auto".to_owned(), |m| format!("Screen: {m}"));
            status_pill(ui, COLOR_ACCENT, &mon_label);

            let (auto_col, auto_txt) = if config.startup.auto_launch_with_game {
                (COLOR_OK, "Auto-Launch: ON")
            } else {
                (COLOR_MUTED, "Auto-Launch: OFF")
            };
            status_pill(ui, auto_col, auto_txt);

            let (font_col, font_txt) = if snap.wt_fonts_loaded {
                (COLOR_OK, "WT Font: OK")
            } else {
                (COLOR_MUTED, "WT Font: Default")
            };
            status_pill(ui, font_col, font_txt);
        });
    });

    ui.add_space(6.0);

    // 2. Account & Squadron Sync
    card_frame().show(ui, |ui| {
        section_heading(ui, "SQUADRON ACCOUNT");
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
                        "Signed in as {} [{}] · WT: {wt}",
                        member.display_name, member.clan_tag
                    ))
                    .color(COLOR_OK)
                    .size(12.0),
                )
                .wrap(),
            );
            if let Some(reason) = &member.access_blocked_reason {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Room access blocked: {reason}"))
                            .color(COLOR_DANGER)
                            .size(11.0),
                    )
                    .wrap(),
                );
            }
            ui.add_space(4.0);
        }

        ui.horizontal(|ui| {
            ui.label(RichText::new("Server:").color(COLOR_MUTED).size(11.5));
            ui.add(
                egui::TextEdit::singleline(&mut config.server.url)
                    .hint_text(DEFAULT_SERVER_URL)
                    .desired_width(325.0),
            );
            if config.server.url.trim() != DEFAULT_SERVER_URL
                && ui.small_button("Default").clicked()
            {
                DEFAULT_SERVER_URL.clone_into(&mut config.server.url);
            }
        });
        ui.add_space(4.0);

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
            if snap.auth_in_progress && ui.button("Cancel").clicked() {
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
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.colored_label(COLOR_WARN, format!("Run in Discord: /overlay link {code}"));
                if ui.small_button("Copy").clicked() {
                    ctx.copy_text(format!("/overlay link {code}"));
                }
            });
        }
        if let Some(wt_code) = &snap.active_wt_verify_code {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.colored_label(COLOR_WARN, format!("Send in War Thunder chat: {wt_code}"));
                if ui.small_button("Copy").clicked() {
                    ctx.copy_text(wt_code.clone());
                }
            });
        }
    });

    ui.add_space(6.0);

    // 3. Quick Actions
    card_frame().show(ui, |ui| {
        section_heading(ui, "QUICK ACTIONS");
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
            if ui.button("Hide / Show (Alt+H)").clicked() {
                actions.push(UiAction::ToggleOverlayVisibility);
            }
            let mute_lbl = if snap.audio_muted {
                "Unmute Audio"
            } else {
                "Mute Audio"
            };
            if ui.button(mute_lbl).clicked() {
                actions.push(UiAction::ToggleAudioMute);
            }
            if snap.permissions().contains(Capability::ManageRoom)
                && ui.button("Reset Room").clicked()
            {
                actions.push(UiAction::ResetRoom);
            }
        });
    });
}

fn render_hud_layout_tab(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    draft_ui_scale: &mut Option<f32>,
    actions: &mut Vec<UiAction>,
) {
    ui.label(
        RichText::new("Tip: Drag any HUD widget directly on screen to reposition it.")
            .color(COLOR_MUTED)
            .size(11.0),
    );
    ui.add_space(4.0);

    // 1. Appearance Sliders
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            section_heading(ui, "APPEARANCE");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Reset Layout").clicked() {
                    actions.push(UiAction::ResetLayout);
                }
            });
        });

        ui.add(egui::Slider::new(&mut config.overlay.opacity, 0.15..=0.95).text("Panel opacity"));

        let mut shown_scale = draft_ui_scale.unwrap_or(config.overlay.ui_scale);
        let scale_resp = ui.add(
            egui::Slider::new(&mut shown_scale, 0.75..=2.0)
                .step_by(0.05)
                .text("UI scale"),
        );
        if scale_resp.dragged() {
            *draft_ui_scale = Some(shown_scale);
        } else if scale_resp.drag_stopped() || scale_resp.changed() {
            config.overlay.ui_scale = shown_scale.clamp(0.75, 2.0);
            *draft_ui_scale = None;
        }
    });

    ui.add_space(6.0);

    // 2. Visible HUD Panels (clean 2-column layout)
    card_frame().show(ui, |ui| {
        section_heading(ui, "VISIBLE WIDGETS");
        egui::Grid::new("hud_widgets_grid")
            .num_columns(2)
            .min_col_width(205.0)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                ui.checkbox(&mut config.hud.enabled, "WTRTI Telemetry HUD");
                ui.checkbox(
                    &mut config.squadron.show_force_bar,
                    "Force Bar (Tickets / Caps)",
                );
                ui.end_row();

                ui.checkbox(&mut config.squadron.show_scout_panel, "Enemy Scout Panel");
                ui.checkbox(&mut config.squadron.show_positions, "Enemy Map Positions");
                ui.end_row();

                ui.checkbox(&mut config.squadron.show_ally_bar, "Squadron Allies Bar");
                ui.checkbox(
                    &mut config.squadron.show_tactical_toasts,
                    "Tactical Callout Toasts",
                );
                ui.end_row();

                ui.checkbox(
                    &mut config.squadron.show_hangar_panel,
                    "Hangar Readiness Card",
                );
                ui.label("");
                ui.end_row();
            });

        if config.hud.enabled {
            ui.add_space(4.0);
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Telemetry:").color(COLOR_MUTED).size(11.0));
                ui.checkbox(&mut config.hud.show_speed, "Speed");
                ui.checkbox(&mut config.hud.show_altitude, "Altitude");
                ui.checkbox(&mut config.hud.show_g_load, "G-Load");
                ui.checkbox(&mut config.hud.show_engine_temps, "Temps");
                ui.checkbox(&mut config.hud.show_fuel, "Fuel");
            });
        }
    });

    ui.add_space(6.0);

    // 3. Per-Vehicle Layout Presets
    card_frame().show(ui, |ui| {
        section_heading(ui, "VEHICLE LAYOUT PRESETS");
        ui.checkbox(
            &mut config.overlay.per_vehicle_presets,
            "Auto-switch HUD positions by vehicle type (Air / Heli / Ground)",
        );
        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Editing layout:")
                    .color(COLOR_MUTED)
                    .size(11.0),
            );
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
    });
}

fn render_battle_audio_tab(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    actions: &mut Vec<UiAction>,
) {
    // 1. Battle & Scoreboard Capture
    card_frame().show(ui, |ui| {
        section_heading(ui, "BATTLE & SCOREBOARD CAPTURE");
        ui.horizontal(|ui| {
            ui.label("Game kill-feed language:");
            ui.selectable_value(&mut config.war_thunder.locale, GameLocale::En, "English");
            ui.selectable_value(&mut config.war_thunder.locale, GameLocale::Ru, "Russian");
        });
        ui.add_space(3.0);
        ui.checkbox(
            &mut config.squadron.share_self_telemetry,
            "Share my live status (vehicle, altitude, fuel, damage) with squadron",
        );
        ui.checkbox(
            &mut config.capture.auto_capture_tab,
            "Auto-capture Tab scoreboard (incl. passive flags refresh)",
        );
        if config.capture.auto_capture_tab {
            ui.add(
                egui::Slider::new(&mut config.capture.tab_hold_ms, 100..=1_500)
                    .text("Tab hold delay (ms)"),
            );
        }

        #[cfg(target_os = "linux")]
        {
            ui.add_space(3.0);
            ui.checkbox(
                &mut config.capture.wayland_evdev_tab,
                "Wayland direct hotkeys & Tab watcher (evdev)",
            );
            if snap.evdev_active {
                ui.label(
                    RichText::new("Status: evdev active (direct Alt+O / Alt+H / F9 / Tab).")
                        .color(COLOR_OK)
                        .size(10.5),
                );
            } else {
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Tip: Add user to 'input' group (re-login) or bind 'pkill -USR1 wtbot-overlay' for instant Wayland Alt+O.",
                        )
                        .color(COLOR_WARN)
                        .size(10.5),
                    )
                    .wrap(),
                );
            }
        }
    });

    ui.add_space(6.0);

    // 2. Audio Alerts
    card_frame().show(ui, |ui| {
        section_heading(ui, "AUDIO ALERTS");
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut config.audio.enabled, "Enable tactical audio cues");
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
            ui.add_space(3.0);
            ui.add(egui::Slider::new(&mut config.audio.volume, 0.0..=1.0).text("Volume"));
            ui.horizontal(|ui| {
                ui.checkbox(&mut config.audio.alert_critical, "CRITICAL");
                ui.checkbox(&mut config.audio.alert_action, "ACTION");
                ui.checkbox(&mut config.audio.alert_commander_ping, "Commander Ping");
            });
        }
    });
}

fn render_display_startup_tab(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    actions: &mut Vec<UiAction>,
) {
    // 1. Monitor Anchoring & Display Mode
    card_frame().show(ui, |ui| {
        section_heading(ui, "MONITOR & DISPLAY");

        let selected_label = if config.overlay.monitor.trim().is_empty() {
            "Auto (Follow War Thunder)".to_owned()
        } else {
            snap.available_monitors
                .iter()
                .find(|m| m.name.eq_ignore_ascii_case(config.overlay.monitor.trim()))
                .map_or_else(|| config.overlay.monitor.clone(), |m| m.label.clone())
        };

        ui.horizontal(|ui| {
            ui.label("Target screen:");
            egui::ComboBox::from_id_salt("target_monitor_combo")
                .selected_text(selected_label)
                .width(280.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut config.overlay.monitor,
                        String::new(),
                        "Auto (Follow War Thunder)",
                    );
                    for mon in &snap.available_monitors {
                        ui.selectable_value(
                            &mut config.overlay.monitor,
                            mon.name.clone(),
                            &mon.label,
                        );
                    }
                });
        });

        let active_txt = snap.active_monitor_name.as_deref().unwrap_or("Default");
        let wt_txt = snap
            .wt_monitor_name
            .as_deref()
            .unwrap_or("not detected yet");
        ui.label(
            RichText::new(format!(
                "Active overlay screen: {active_txt} · War Thunder screen: {wt_txt}"
            ))
            .color(COLOR_MUTED)
            .size(10.5),
        );

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Presentation mode (restart):");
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

        ui.add_space(3.0);
        ui.checkbox(
            &mut config.overlay.hide_when_unfocused,
            "Auto-hide overlay when War Thunder is not focused",
        );
    });

    ui.add_space(6.0);

    // 2. Auto-Launch with War Thunder
    card_frame().show(ui, |ui| {
        section_heading(ui, "AUTO-LAUNCH WITH WAR THUNDER");

        let mut auto_launch = config.startup.auto_launch_with_game;
        if ui
            .checkbox(
                &mut auto_launch,
                "Automatically launch overlay when War Thunder starts",
            )
            .changed()
        {
            actions.push(UiAction::SetAutoLaunchWithGame(auto_launch));
        }

        ui.horizontal_wrapped(|ui| {
            let os_col = if snap.autostart_registered {
                COLOR_OK
            } else {
                COLOR_MUTED
            };
            status_pill(ui, os_col, &format!("OS Autostart: {}", snap.autostart_status));

            let (w_col, w_txt) = if snap.watcher_active {
                (COLOR_OK, "Game Watcher: Running")
            } else {
                (COLOR_MUTED, "Game Watcher: Stopped")
            };
            status_pill(ui, w_col, w_txt);

            if snap.watcher_active && !config.startup.auto_launch_with_game
                && ui.small_button("Stop Watcher").clicked()
            {
                actions.push(UiAction::StopBackgroundWatcher);
            }
        });

        if config.startup.auto_launch_with_game {
            ui.add_space(3.0);
            ui.checkbox(
                &mut config.startup.auto_close_with_game,
                "Auto-close overlay when War Thunder exits (0% GPU while idle)",
            );
        }

        ui.add_space(3.0);
        ui.add(
            egui::Label::new(
                RichText::new(
                    "Detects all War Thunder clients (Steam, Gaijin Launcher, Proton, Gamescope, Wine/Lutris, Flatpak, direct aces) via process scan + local 8111 API.",
                )
                .color(COLOR_MUTED)
                .size(10.5),
            )
            .wrap(),
        );
    });
}

fn render_updates_tab(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    config: &mut ClientConfig,
    actions: &mut Vec<UiAction>,
) {
    // 1. Version & Action Card
    card_frame().show(ui, |ui| {
        section_heading(ui, "CLIENT UPDATES");
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("Installed: v{}", env!("CARGO_PKG_VERSION")))
                    .strong()
                    .size(12.0),
            );
            ui.label(
                RichText::new(format!("({})", current_target_key()))
                    .color(COLOR_MUTED)
                    .size(11.0),
            );
        });

        let (state_col, state_txt) = if snap.update_apply_in_progress {
            (COLOR_WARN, "Downloading & verifying update...".to_owned())
        } else if snap.update_check_in_progress {
            (COLOR_ACCENT, "Checking GitHub Releases...".to_owned())
        } else if let Some(ver) = &snap.available_update_version {
            if snap.update_required {
                (COLOR_DANGER, format!("Required update v{ver} ready!"))
            } else if snap.in_battle {
                (
                    COLOR_WARN,
                    format!("Update v{ver} ready (will install automatically in hangar)"),
                )
            } else {
                (COLOR_OK, format!("Update v{ver} ready to install!"))
            }
        } else {
            (COLOR_OK, "Up to date".to_owned())
        };
        status_pill(ui, state_col, &state_txt);

        ui.label(
            RichText::new(format!(
                "Last checked: {}",
                format_elapsed_since(snap.last_update_check_ms)
            ))
            .color(COLOR_MUTED)
            .size(10.5),
        );

        if let Some(notes) = &snap.available_update_notes
            && !notes.trim().is_empty()
        {
            ui.add_space(3.0);
            ui.add(
                egui::Label::new(RichText::new(notes.trim()).color(COLOR_MUTED).size(11.0)).wrap(),
            );
        }

        ui.add_space(5.0);
        ui.horizontal_wrapped(|ui| {
            let busy = snap.update_check_in_progress || snap.update_apply_in_progress;
            if ui
                .add_enabled(!busy, egui::Button::new("Check Now"))
                .clicked()
            {
                actions.push(UiAction::CheckForUpdates);
            }
            if let Some(ver) = &snap.available_update_version {
                let install_lbl = if snap.in_battle {
                    format!("Wait for Hangar (v{ver})")
                } else {
                    format!("Install v{ver} & Restart")
                };
                if ui
                    .add_enabled(!busy && !snap.in_battle, egui::Button::new(install_lbl))
                    .clicked()
                {
                    actions.push(UiAction::ApplyUpdate);
                }
            }
            if ui.small_button("Open Releases Page").clicked() {
                actions.push(UiAction::OpenReleasesPage);
            }
        });
    });

    ui.add_space(6.0);

    // 2. Automatic Update Schedule & Policy
    card_frame().show(ui, |ui| {
        section_heading(ui, "AUTO-UPDATE SCHEDULE");
        ui.checkbox(
            &mut config.updater.check_on_startup,
            "Check automatically on startup and in background",
        );

        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Check every:").color(COLOR_MUTED).size(11.5));
            for (mins, label) in [
                (15_u64, "15 min"),
                (30, "30 min"),
                (60, "1 hr"),
                (360, "6 hr"),
            ] {
                ui.selectable_value(&mut config.updater.check_interval_minutes, mins, label);
            }
        });

        ui.add_space(3.0);
        ui.checkbox(
            &mut config.updater.auto_apply_in_hangar,
            "Auto-install & restart automatically in hangar (never mid-battle)",
        );

        ui.add_space(3.0);
        ui.label(
            RichText::new(format!(
                "Source: {} · Signed with Ed25519 + SHA-256",
                config.updater.github_repo
            ))
            .color(COLOR_MUTED)
            .size(10.5),
        );
    });
}
