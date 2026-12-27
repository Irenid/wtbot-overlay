//! Tabbed interactive `Alt+O` Control Center styled after War Thunder's new 2.55–2.63
//! flat settings modal (matte obsidian-slate surfaces, flush gold-underlined tabs,
//! flat steel buttons, and keycap shortcut hints):
//! 1. `OVERVIEW` — live status tags, Discord `OAuth2` / Link Code / WT IRC verify, quick actions
//! 2. `HUD & LAYOUT` — opacity/scale, 2-column widget toggles, WTRTI metrics, vehicle presets
//! 3. `BATTLE & AUDIO` — kill-feed language, Tab auto-capture, evdev status, audio alerts
//! 4. `DISPLAY & STARTUP` — live multi-monitor selector, display mode, Auto-launch with War Thunder
//! 5. `UPDATES` — version status, check interval, hangar auto-update, release notes & 1-click install

use std::time::{SystemTime, UNIX_EPOCH};

use egui::{Color32, CornerRadius, Pos2, Rect, Stroke};
use overlay_core::config::{ClientConfig, DEFAULT_SERVER_URL, DisplayMode, GameLocale};
use overlay_core::permissions::Capability;
use overlay_core::protocol::{CommanderActionKind, ScoutState};
use overlay_core::state::{AppSnapshot, ConnectionState};
use overlay_core::wt8111::HudVehiclePreset;
use overlay_net::updater::current_target_key;

use super::theme::{
    BG_HEADER, BG_OBSIDIAN, BG_WINDOW, BORDER_PANEL, BORDER_SUBTLE, BORDER_TOP_SHEEN, COLOR_ACCENT,
    COLOR_DANGER, COLOR_GOLD, COLOR_MUTED, COLOR_OK, COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_WARN,
    card_frame, rt_accent, rt_body, rt_micro, rt_mono,
};
use super::wt_widgets::{
    WtButtonTone, paint_status_diamond, wt_button, wt_button_enabled, wt_divider, wt_keycap_badge,
    wt_section_header, wt_small_button, wt_status_tag, wt_tab_button,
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

/// Renders the tabbed interactive War Thunder 2.55–2.63 Settings modal when `snap.edit_mode == true`.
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
    let default_w = 524.0_f32;
    let default_h = 480.0_f32;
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
            let modal_resp = egui::Frame::new()
                .fill(Color32::from_rgba_unmultiplied(
                    BG_WINDOW.r(),
                    BG_WINDOW.g(),
                    BG_WINDOW.b(),
                    245,
                ))
                .stroke(Stroke::new(1.0_f32, BORDER_PANEL))
                .corner_radius(CornerRadius::same(1))
                .inner_margin(egui::Margin::same(0))
                .show(ui, |ui| {
                    ui.set_min_width(500.0);
                    ui.set_max_width(544.0);
                    ui.spacing_mut().item_spacing.y = 0.0;

                    // ── Top Title Bar (`#1C242C`, crisp 1px bottom hairline) ────────
                    egui::Frame::new()
                        .fill(BG_HEADER)
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                paint_status_diamond(ui, COLOR_GOLD);
                                ui.label(rt_accent("OVERLAY OPTIONS", 14.0, COLOR_TEXT_BRIGHT));
                                ui.label(rt_mono(
                                    format!("v{}", env!("CARGO_PKG_VERSION")),
                                    10.5,
                                    COLOR_MUTED,
                                ));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        if wt_small_button(ui, "Quit", WtButtonTone::DangerCrimson)
                                            .on_hover_text("Exit overlay window")
                                            .clicked()
                                        {
                                            actions.push(UiAction::ExitOverlay);
                                        }
                                        if wt_small_button(
                                            ui,
                                            "Done & Save (Esc)",
                                            WtButtonTone::PrimaryGold,
                                        )
                                        .clicked()
                                        {
                                            actions.push(UiAction::CloseEditMode);
                                        }
                                    },
                                );
                            });
                        });

                    // ── Flush War Thunder Rectangular Tab Strip ─────────────────────
                    let update_badge = snap.available_update_version.as_ref().map(|_| {
                        if snap.update_required {
                            COLOR_DANGER
                        } else {
                            COLOR_OK
                        }
                    });
                    egui::Frame::new()
                        .fill(BG_OBSIDIAN)
                        .inner_margin(egui::Margin {
                            left: 10,
                            right: 10,
                            top: 4,
                            bottom: 0,
                        })
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                if wt_tab_button(
                                    ui,
                                    *active_tab == SettingsTab::Overview,
                                    "OVERVIEW",
                                    None,
                                ) {
                                    *active_tab = SettingsTab::Overview;
                                }
                                if wt_tab_button(
                                    ui,
                                    *active_tab == SettingsTab::HudLayout,
                                    "HUD & LAYOUT",
                                    None,
                                ) {
                                    *active_tab = SettingsTab::HudLayout;
                                }
                                if wt_tab_button(
                                    ui,
                                    *active_tab == SettingsTab::BattleAudio,
                                    "BATTLE & AUDIO",
                                    None,
                                ) {
                                    *active_tab = SettingsTab::BattleAudio;
                                }
                                if wt_tab_button(
                                    ui,
                                    *active_tab == SettingsTab::DisplayStartup,
                                    "DISPLAY & STARTUP",
                                    None,
                                ) {
                                    *active_tab = SettingsTab::DisplayStartup;
                                }
                                if wt_tab_button(
                                    ui,
                                    *active_tab == SettingsTab::Updates,
                                    "UPDATES",
                                    update_badge,
                                ) {
                                    *active_tab = SettingsTab::Updates;
                                }
                            });
                        });

                    // ── Active Tab Body (bounded scroll) ────────────────────────────
                    egui::Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 6.0;
                            let max_body_h = (screen.height() - 200.0).clamp(240.0, 420.0);
                            egui::ScrollArea::vertical()
                                .id_salt(("settings_scroll", *active_tab as u8))
                                .max_height(max_body_h)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 6.0;
                                    match *active_tab {
                                        SettingsTab::Overview => {
                                            render_overview_tab(ctx, ui, snap, config, actions);
                                        }
                                        SettingsTab::HudLayout => {
                                            render_hud_layout_tab(
                                                ui,
                                                snap,
                                                config,
                                                draft_ui_scale,
                                                actions,
                                            );
                                        }
                                        SettingsTab::BattleAudio => {
                                            render_battle_audio_tab(ui, snap, config, actions);
                                        }
                                        SettingsTab::DisplayStartup => {
                                            render_display_startup_tab(ui, snap, config, actions);
                                        }
                                        SettingsTab::Updates => {
                                            render_updates_tab(ui, snap, config, actions);
                                        }
                                    }
                                });
                        });

                    // ── Persistent Slim Footer Bar (`#10151B` + keycap shortcuts) ───
                    egui::Frame::new()
                        .fill(BG_OBSIDIAN)
                        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                        .inner_margin(egui::Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                if let Some(banner) = &snap.status_banner {
                                    ui.add(
                                        egui::Label::new(rt_body(banner, 11.0, COLOR_GOLD)).wrap(),
                                    );
                                } else {
                                    wt_keycap_badge(ui, "Alt+O", true, COLOR_GOLD);
                                    ui.label(rt_micro("Options", 10.0, COLOR_MUTED));
                                    wt_keycap_badge(ui, "Alt+H", false, COLOR_ACCENT);
                                    ui.label(rt_micro("Hide", 10.0, COLOR_MUTED));
                                    wt_keycap_badge(ui, "F9", false, COLOR_ACCENT);
                                    ui.label(rt_micro("Capture Tab", 10.0, COLOR_MUTED));
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if wt_small_button(ui, "Save", WtButtonTone::Standard)
                                            .clicked()
                                        {
                                            actions.push(UiAction::SaveConfig);
                                        }
                                    },
                                );
                            });
                        });
                });

            // Crisp 1px top structural highlight across the Settings modal
            let r = modal_resp.response.rect;
            ui.painter().line_segment(
                [
                    Pos2::new(r.min.x + 1.0, r.min.y + 1.0),
                    Pos2::new(r.max.x - 1.0, r.min.y + 1.0),
                ],
                Stroke::new(1.0_f32, BORDER_TOP_SHEEN),
            );
            // Subtle 2px gold accent tick at top-left of header
            ui.painter().rect_filled(
                Rect::from_min_max(r.min, Pos2::new(r.min.x + 2.5, r.min.y + 36.0)),
                0.0,
                COLOR_GOLD,
            );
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
    // 1. Live System & Game Status Tags
    card_frame().show(ui, |ui| {
        wt_section_header(ui, "LIVE STATUS");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(5.0, 4.0);
            let (wt_col, wt_txt) = if snap.in_battle {
                (COLOR_OK, "War Thunder: In Battle")
            } else if snap.wt_connected {
                (COLOR_OK, "War Thunder: Hangar")
            } else {
                (COLOR_WARN, "War Thunder: Waiting")
            };
            wt_status_tag(ui, wt_col, wt_txt);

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
            wt_status_tag(ui, srv_col, &srv_txt);

            let mon_label = snap
                .active_monitor_name
                .as_deref()
                .map_or_else(|| "Screen: Auto".to_owned(), |m| format!("Screen: {m}"));
            wt_status_tag(ui, COLOR_ACCENT, &mon_label);

            let (auto_col, auto_txt) = if config.startup.auto_launch_with_game {
                (COLOR_OK, "Auto-Launch: ON")
            } else {
                (COLOR_MUTED, "Auto-Launch: OFF")
            };
            wt_status_tag(ui, auto_col, auto_txt);

            let (font_col, font_txt) = if snap.wt_fonts_loaded {
                (COLOR_OK, "WT Font: Synced")
            } else {
                (COLOR_MUTED, "WT Font: Default")
            };
            wt_status_tag(ui, font_col, font_txt);
        });
    });

    // 2. Account & Squadron Sync
    card_frame().show(ui, |ui| {
        wt_section_header(ui, "SQUADRON ACCOUNT");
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
                egui::Label::new(rt_body(
                    format!(
                        "Signed in as {} [{}] · WT: {wt}",
                        member.display_name, member.clan_tag
                    ),
                    11.5,
                    COLOR_OK,
                ))
                .wrap(),
            );
            if let Some(reason) = &member.access_blocked_reason {
                ui.add(
                    egui::Label::new(rt_body(
                        format!("Room access blocked: {reason}"),
                        11.0,
                        COLOR_DANGER,
                    ))
                    .wrap(),
                );
            }
            ui.add_space(4.0);
        }

        ui.horizontal(|ui| {
            ui.label(rt_micro("SERVER", 10.5, COLOR_MUTED));
            ui.add(
                egui::TextEdit::singleline(&mut config.server.url)
                    .hint_text(DEFAULT_SERVER_URL)
                    .desired_width(332.0),
            );
            if config.server.url.trim() != DEFAULT_SERVER_URL
                && wt_small_button(ui, "Default", WtButtonTone::Standard).clicked()
            {
                DEFAULT_SERVER_URL.clone_into(&mut config.server.url);
            }
        });
        ui.add_space(5.0);

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if wt_button_enabled(
                ui,
                !snap.auth_in_progress,
                "Login via Discord",
                WtButtonTone::PrimaryGold,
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
            if wt_button_enabled(
                ui,
                !snap.auth_in_progress,
                "Link Code (/overlay link)",
                WtButtonTone::Standard,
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
            if snap.auth_in_progress && wt_button(ui, "Cancel", WtButtonTone::Standard).clicked() {
                actions.push(UiAction::CancelAuth);
            }
            if snap.member.is_some() && wt_button(ui, "Verify WT", WtButtonTone::Standard).clicked()
            {
                actions.push(UiAction::StartWtVerify);
            }
            if (snap.member.is_some() || config.session_token().is_some())
                && wt_button(ui, "Logout", WtButtonTone::DangerCrimson).clicked()
            {
                actions.push(UiAction::Logout);
            }
        });

        if let Some(code) = &snap.active_link_code {
            ui.add_space(5.0);
            ui.horizontal(|ui| {
                ui.label(rt_mono(format!("/overlay link {code}"), 11.5, COLOR_GOLD));
                if wt_small_button(ui, "Copy", WtButtonTone::Standard).clicked() {
                    ctx.copy_text(format!("/overlay link {code}"));
                }
            });
        }
        if let Some(wt_code) = &snap.active_wt_verify_code {
            ui.add_space(5.0);
            ui.horizontal(|ui| {
                ui.label(rt_mono(
                    format!("Send in War Thunder chat: {wt_code}"),
                    11.5,
                    COLOR_GOLD,
                ));
                if wt_small_button(ui, "Copy", WtButtonTone::Standard).clicked() {
                    ctx.copy_text(wt_code.clone());
                }
            });
        }
    });

    // 3. Quick Actions
    card_frame().show(ui, |ui| {
        wt_section_header(ui, "QUICK ACTIONS");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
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
            if wt_button_enabled(
                ui,
                !snap.capture_in_progress,
                cap_label,
                WtButtonTone::Standard,
            )
            .clicked()
            {
                actions.push(UiAction::ManualTabCapture {
                    force_refresh: can_force,
                });
            }
            if wt_button(ui, "Hide / Show (Alt+H)", WtButtonTone::Standard).clicked() {
                actions.push(UiAction::ToggleOverlayVisibility);
            }
            let mute_lbl = if snap.audio_muted {
                "Unmute Audio"
            } else {
                "Mute Audio"
            };
            if wt_button(ui, mute_lbl, WtButtonTone::Standard).clicked() {
                actions.push(UiAction::ToggleAudioMute);
            }
            if snap.permissions().contains(Capability::ManageRoom)
                && wt_button(ui, "Reset Room", WtButtonTone::DangerCrimson).clicked()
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
    ui.label(rt_micro(
        "Drag any HUD panel directly on screen while Options is open to reposition it.",
        10.5,
        COLOR_MUTED,
    ));

    // 1. Appearance Sliders
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(rt_accent("APPEARANCE", 11.5, COLOR_ACCENT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if wt_small_button(ui, "Reset Layout", WtButtonTone::Standard).clicked() {
                    actions.push(UiAction::ResetLayout);
                }
            });
        });
        wt_divider(ui);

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

    // 2. Visible HUD Panels
    card_frame().show(ui, |ui| {
        wt_section_header(ui, "VISIBLE HUD PANELS");
        egui::Grid::new("hud_widgets_grid")
            .num_columns(2)
            .min_col_width(210.0)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                ui.checkbox(&mut config.hud.enabled, "WTRTI Telemetry HUD");
                ui.checkbox(
                    &mut config.squadron.show_force_bar,
                    "Force Bar (Tickets / Caps)",
                );
                ui.end_row();

                ui.checkbox(&mut config.squadron.show_scout_panel, "Enemy Intel Panel");
                ui.checkbox(&mut config.squadron.show_positions, "Enemy Opening Sectors");
                ui.end_row();

                ui.checkbox(&mut config.squadron.show_ally_bar, "Squadron Roster Strip");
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
            wt_divider(ui);
            ui.horizontal_wrapped(|ui| {
                ui.label(rt_micro("TELEMETRY:", 10.5, COLOR_MUTED));
                ui.checkbox(&mut config.hud.show_speed, "Speed");
                ui.checkbox(&mut config.hud.show_altitude, "Altitude");
                ui.checkbox(&mut config.hud.show_g_load, "G-Load");
                ui.checkbox(&mut config.hud.show_engine_temps, "Temps");
                ui.checkbox(&mut config.hud.show_fuel, "Fuel");
            });
        }
    });

    // 3. Per-Vehicle Layout Presets
    card_frame().show(ui, |ui| {
        wt_section_header(ui, "VEHICLE LAYOUT PRESETS");
        ui.checkbox(
            &mut config.overlay.per_vehicle_presets,
            "Auto-switch HUD positions by vehicle type (Air / Heli / Ground)",
        );
        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(rt_micro("EDITING:", 10.5, COLOR_MUTED));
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
                if has_custom
                    && wt_small_button(ui, "Revert to Default", WtButtonTone::Standard).clicked()
                {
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
        wt_section_header(ui, "BATTLE & SCOREBOARD CAPTURE");
        ui.horizontal(|ui| {
            ui.label(rt_body("Game kill-feed language:", 11.5, COLOR_TEXT));
            ui.selectable_value(&mut config.war_thunder.locale, GameLocale::En, "English");
            ui.selectable_value(&mut config.war_thunder.locale, GameLocale::Ru, "Russian");
        });
        ui.add_space(3.0);
        ui.checkbox(
            &mut config.squadron.share_self_telemetry,
            "Share live vehicle status (altitude, fuel, damage) with squadron",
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
                ui.label(rt_micro(
                    "Status: evdev active (direct Alt+O / Alt+H / F9 / Tab).",
                    10.5,
                    COLOR_OK,
                ));
            } else {
                ui.add(
                    egui::Label::new(rt_micro(
                        "Tip: Add user to 'input' group (re-login) or bind 'pkill -USR1 wtbot-overlay' for instant Wayland Alt+O.",
                        10.5,
                        COLOR_WARN,
                    ))
                    .wrap(),
                );
            }
        }
    });

    // 2. Audio Alerts
    card_frame().show(ui, |ui| {
        wt_section_header(ui, "TACTICAL AUDIO ALERTS");
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut config.audio.enabled, "Enable tactical audio cues");
            let mute_lbl = if snap.audio_muted {
                "Unmute"
            } else {
                "Quick Mute"
            };
            if wt_small_button(ui, mute_lbl, WtButtonTone::Standard).clicked() {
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
        wt_section_header(ui, "MONITOR & PRESENTATION");

        let selected_label = if config.overlay.monitor.trim().is_empty() {
            "Auto (Follow War Thunder)".to_owned()
        } else {
            snap.available_monitors
                .iter()
                .find(|m| m.name.eq_ignore_ascii_case(config.overlay.monitor.trim()))
                .map_or_else(|| config.overlay.monitor.clone(), |m| m.label.clone())
        };

        ui.horizontal(|ui| {
            ui.label(rt_body("Target screen:", 11.5, COLOR_TEXT));
            egui::ComboBox::from_id_salt("target_monitor_combo")
                .selected_text(selected_label)
                .width(290.0)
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
        ui.label(rt_micro(
            format!("Active overlay screen: {active_txt}  ·  War Thunder screen: {wt_txt}"),
            10.5,
            COLOR_MUTED,
        ));

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(rt_body("Display mode (restart):", 11.5, COLOR_TEXT));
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

    // 2. Auto-Launch with War Thunder
    card_frame().show(ui, |ui| {
        wt_section_header(ui, "AUTO-LAUNCH WITH WAR THUNDER");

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
            wt_status_tag(ui, os_col, &format!("OS Autostart: {}", snap.autostart_status));

            let (w_col, w_txt) = if snap.watcher_active {
                (COLOR_OK, "Game Watcher: Running")
            } else {
                (COLOR_MUTED, "Game Watcher: Stopped")
            };
            wt_status_tag(ui, w_col, w_txt);

            if snap.watcher_active
                && !config.startup.auto_launch_with_game
                && wt_small_button(ui, "Stop Watcher", WtButtonTone::DangerCrimson).clicked()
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
            egui::Label::new(rt_micro(
                "Detects all War Thunder clients (Steam, Gaijin Launcher, Proton, Gamescope, Wine/Lutris, Flatpak, direct aces) via process scan + local 8111 API.",
                10.0,
                COLOR_MUTED,
            ))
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
        wt_section_header(ui, "CLIENT UPDATES");
        ui.horizontal_wrapped(|ui| {
            ui.label(rt_mono(
                format!("Installed: v{}", env!("CARGO_PKG_VERSION")),
                11.5,
                COLOR_TEXT_BRIGHT,
            ));
            ui.label(rt_micro(
                format!("({})", current_target_key()),
                10.5,
                COLOR_MUTED,
            ));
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
        wt_status_tag(ui, state_col, &state_txt);

        ui.label(rt_micro(
            format!(
                "Last checked: {}",
                format_elapsed_since(snap.last_update_check_ms)
            ),
            10.5,
            COLOR_MUTED,
        ));

        if let Some(notes) = &snap.available_update_notes
            && !notes.trim().is_empty()
        {
            ui.add_space(3.0);
            ui.add(egui::Label::new(rt_body(notes.trim(), 11.0, COLOR_MUTED)).wrap());
        }

        ui.add_space(5.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let busy = snap.update_check_in_progress || snap.update_apply_in_progress;
            if wt_button_enabled(ui, !busy, "Check Now", WtButtonTone::Standard).clicked() {
                actions.push(UiAction::CheckForUpdates);
            }
            if let Some(ver) = &snap.available_update_version {
                let install_lbl = if snap.in_battle {
                    format!("Wait for Hangar (v{ver})")
                } else {
                    format!("Install v{ver} & Restart")
                };
                if wt_button_enabled(
                    ui,
                    !busy && !snap.in_battle,
                    &install_lbl,
                    WtButtonTone::PrimaryGold,
                )
                .clicked()
                {
                    actions.push(UiAction::ApplyUpdate);
                }
            }
            if wt_small_button(ui, "Releases Page", WtButtonTone::Standard).clicked() {
                actions.push(UiAction::OpenReleasesPage);
            }
        });
    });

    // 2. Automatic Update Schedule & Policy
    card_frame().show(ui, |ui| {
        wt_section_header(ui, "AUTO-UPDATE POLICY");
        ui.checkbox(
            &mut config.updater.check_on_startup,
            "Check automatically on startup and in background",
        );

        ui.add_space(3.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(rt_micro("INTERVAL:", 10.5, COLOR_MUTED));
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
        ui.label(rt_micro(
            format!(
                "Source: {}  ·  Signed with Ed25519 + SHA-256",
                config.updater.github_repo
            ),
            10.0,
            COLOR_MUTED,
        ));
    });
}
