//! Complete, human-readable War Thunder Localhost API (`http://127.0.0.1:{8111,9222,10333}`)
//! Live Monitor rendered inside both Settings (`Local API (8111)`) and the windowed workspace
//! (`Telemetry & Feed`).
//!
//! Strictly local: displays every documented War Thunder `WebUI` endpoint (`/state`, `/indicators`,
//! `/map_info.json`, `/map_obj.json`, `/map.img`, `/mission.json`, `/hudmsg`, `/gamechat`,
//! `/replay/status`, `/replay/start`, `/loc/<key>`, `/weblog`, `/dm_log`, `/editor/fm_*`,
//! and `POST /rpc`) in clear, scannable, fair-play-compliant cards (never renders enemy positions).

use std::collections::BTreeMap;

use egui::{Color32, CornerRadius, Pos2, Rect, Stroke, Vec2};
use overlay_core::i18n::UiLanguage;
use overlay_core::state::AppSnapshot;
use overlay_core::tactical_map::MapViewZoom;
use overlay_core::wt_identity::LocalWtIdentitySource;
use overlay_core::wt8111::{
    CaptureZoneSide, GameChatChannel, HudMsgKind, HudVehiclePreset, LOCAL_FM_EDITOR_ROUTES,
    LOCAL_WEB_RPC_CATALOG, LocalVehicleTelemetry, ModuleDamageSeverity, classify_hud_message,
    cruise_control_label, drive_mode_label, explain_raw_api_key, hud_type_label, rpc_handler_info,
};

use super::edit_mode::UiAction;
use super::minimap_panel::active_projection;
use super::theme::{
    BG_BADGE_SUBTLE, BG_WELL, BORDER_WELL_SUBTLE, COLOR_ACCENT, COLOR_DANGER, COLOR_DIM,
    COLOR_ENEMY, COLOR_FRIENDLY, COLOR_GOLD, COLOR_LABEL, COLOR_MUTED, COLOR_OK, COLOR_SQUAD,
    COLOR_TEXT, COLOR_TEXT_BRIGHT, COLOR_WARN, format_duration_mmss,
};
use super::wt_widgets::{
    WtButtonTone, paint_hud_micro_pill, paint_micro_gauge, wt_clip_ui_x, wt_divider,
    wt_group_header, wt_small_button, wt_text_input, wt_toggle_chip,
};

/// Filter tab for the Local API Live Monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum LocalApiFilter {
    #[default]
    All,
    Vehicle,
    MapMission,
    FeedsChat,
    ToolsLogs,
}

/// Chat channel filter inside the `/gamechat` card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum LocalChatFilter {
    #[default]
    All,
    TeamAndSquad,
    SquadOnly,
}

/// Category filter inside the `/hudmsg` combat feed card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum LocalFeedFilter {
    #[default]
    All,
    KillsOnly,
    CritsAndFires,
    AwardsOnly,
}

/// Persistent transient UI state for interactive `/loc`, `/rpc`, raw key inspector, and filters.
#[derive(Debug, Clone)]
pub(crate) struct LocalApiPanelState {
    pub(crate) filter: LocalApiFilter,
    pub(crate) chat_filter: LocalChatFilter,
    pub(crate) feed_filter: LocalFeedFilter,
    pub(crate) loc_key_input: String,
    pub(crate) loc_fmt_js: bool,
    pub(crate) rpc_unit_input: String,
    pub(crate) show_rpc_directory: bool,
    pub(crate) show_fm_routes: bool,
    pub(crate) show_raw_state: bool,
    pub(crate) show_raw_indicators: bool,
    pub(crate) raw_key_filter: String,
}

impl Default for LocalApiPanelState {
    fn default() -> Self {
        Self {
            filter: LocalApiFilter::All,
            chat_filter: LocalChatFilter::All,
            feed_filter: LocalFeedFilter::All,
            loc_key_input: "map/primary_objectives".to_owned(),
            loc_fmt_js: false,
            rpc_unit_input: String::new(),
            show_rpc_directory: false,
            show_fm_routes: false,
            show_raw_state: false,
            show_raw_indicators: false,
            raw_key_filter: String::new(),
        }
    }
}

fn thermal_color(temp_c: f32) -> Color32 {
    if temp_c >= 115.0 {
        COLOR_DANGER
    } else if temp_c >= 100.0 {
        COLOR_WARN
    } else {
        COLOR_TEXT_BRIGHT
    }
}

fn kv_row_tip(ui: &mut egui::Ui, label: &str, value: &str, val_color: Color32, tip: Option<&str>) {
    let lbl_resp = ui.label(super::theme::rt_ui(label, 11.5, COLOR_LABEL));
    let val_resp = ui.label(super::theme::rt_mono(value, 11.5, val_color));
    if let Some(hint) = tip {
        let _ = lbl_resp.on_hover_text(hint);
        let _ = val_resp.on_hover_text(hint);
    }
    ui.end_row();
}

fn kv_row(ui: &mut egui::Ui, label: &str, value: &str, val_color: Color32) {
    kv_row_tip(ui, label, value, val_color, None);
}

/// Paints a centered bidirectional bar for control surfaces (`-100%..+100%`).
fn paint_bidir_bar(ui: &mut egui::Ui, width: f32, height: f32, pct_signed: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(1), BG_WELL);
    p.rect_stroke(
        rect,
        CornerRadius::same(1),
        Stroke::new(1.0_f32, BORDER_WELL_SUBTLE),
        egui::StrokeKind::Inside,
    );
    let mid_x = rect.center().x;
    p.line_segment(
        [Pos2::new(mid_x, rect.min.y), Pos2::new(mid_x, rect.max.y)],
        Stroke::new(1.0_f32, COLOR_DIM),
    );
    let frac = (pct_signed / 100.0).clamp(-1.0, 1.0);
    let half_w = rect.width() * 0.5;
    let fill_rect = if frac >= 0.0 {
        Rect::from_min_max(
            Pos2::new(mid_x, rect.min.y + 1.0),
            Pos2::new(mid_x + half_w * frac, rect.max.y - 1.0),
        )
    } else {
        Rect::from_min_max(
            Pos2::new(mid_x + half_w * frac, rect.min.y + 1.0),
            Pos2::new(mid_x, rect.max.y - 1.0),
        )
    };
    if fill_rect.width() >= 1.0 {
        p.rect_filled(fill_rect, CornerRadius::ZERO, color);
    }
}

fn card_frame(
    ui: &mut egui::Ui,
    title: &str,
    endpoint_tag: &str,
    status_label: &str,
    status_color: Color32,
    body: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::new()
        .fill(BG_BADGE_SUBTLE)
        .stroke(Stroke::new(1.0_f32, BORDER_WELL_SUBTLE))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            wt_clip_ui_x(ui);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                ui.label(super::theme::rt_accent(title, 12.5, COLOR_TEXT_BRIGHT));
                paint_hud_micro_pill(ui, endpoint_tag, COLOR_ACCENT, 0.92);
                paint_hud_micro_pill(ui, status_label, status_color, 0.95);
            });
            wt_divider(ui);
            body(ui);
        });
    ui.add_space(8.0);
}

fn format_gear_human(gear: i32) -> String {
    match gear.cmp(&0) {
        std::cmp::Ordering::Equal => "N".to_owned(),
        std::cmp::Ordering::Less => format!("R{}", gear.unsigned_abs()),
        std::cmp::Ordering::Greater => format!("G{gear}"),
    }
}

fn tristate_label_color(
    val: Option<bool>,
    is_ru: bool,
    active_col: Color32,
) -> (&'static str, Color32) {
    match val {
        None => (
            if is_ru {
                "Нет на технике (-1)"
            } else {
                "Not equipped (-1)"
            },
            COLOR_DIM,
        ),
        Some(false) => (
            if is_ru {
                "Готов / ожидание (0)"
            } else {
                "Equipped / idle (0)"
            },
            COLOR_MUTED,
        ),
        Some(true) => (
            if is_ru {
                "АКТИВНО (1)"
            } else {
                "ACTIVE (1)"
            },
            active_col,
        ),
    }
}

fn identity_source_label(src: LocalWtIdentitySource, is_ru: bool) -> &'static str {
    match (src, is_ru) {
        (LocalWtIdentitySource::LiveOracle, true) => "живой оракул /replay/start",
        (LocalWtIdentitySource::LiveOracle, false) => "live /replay/start oracle",
        (LocalWtIdentitySource::SavesLastLogin, _) => "Saves/lastlogin.blk",
        (LocalWtIdentitySource::SavesLastUid, _) => "Saves/last/lastUid",
        (LocalWtIdentitySource::SavesDirMtime, true) => "папка Saves/<UID>",
        (LocalWtIdentitySource::SavesDirMtime, false) => "Saves/<UID> folder",
        (LocalWtIdentitySource::ClientReplay, true) => "заголовок .wrpl повтора",
        (LocalWtIdentitySource::ClientReplay, false) => ".wrpl replay header",
    }
}

/// Expandable searchable raw-key table displaying 100% of numeric keys emitted by `/state` or `/indicators`.
fn render_raw_key_table(
    ui: &mut egui::Ui,
    salt: &str,
    map: &BTreeMap<String, f32>,
    filter_text: &mut String,
    is_ru: bool,
) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(super::theme::rt_micro(
            if is_ru {
                "Фильтр ключей:"
            } else {
                "Filter keys:"
            },
            10.5,
            COLOR_LABEL,
        ));
        wt_text_input(
            ui,
            filter_text,
            if is_ru {
                "поиск ключа..."
            } else {
                "search key..."
            },
            170.0,
        );
    });
    let needle = filter_text.trim().to_ascii_lowercase();
    let rows: Vec<_> = map
        .iter()
        .filter(|(k, _)| needle.is_empty() || k.to_ascii_lowercase().contains(&needle))
        .collect();
    if rows.is_empty() {
        ui.label(super::theme::rt_micro(
            if is_ru {
                "Нет совпадающих ключей в текущем кадре."
            } else {
                "No matching raw keys in the current frame."
            },
            10.5,
            COLOR_MUTED,
        ));
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt(salt)
        .max_height(160.0)
        .show(ui, |ui| {
            egui::Grid::new((salt, "grid"))
                .num_columns(3)
                .spacing([10.0, 2.0])
                .show(ui, |ui| {
                    for (k, v) in rows {
                        ui.label(super::theme::rt_mono(k, 10.5, COLOR_TEXT_BRIGHT));
                        ui.label(super::theme::rt_mono(
                            if (v.fract()).abs() < 0.005 {
                                format!("{v:.0}")
                            } else {
                                format!("{v:.2}")
                            },
                            10.5,
                            COLOR_ACCENT,
                        ));
                        let hint = explain_raw_api_key(k, is_ru).unwrap_or("");
                        ui.add(
                            egui::Label::new(super::theme::rt_micro(hint, 10.0, COLOR_MUTED))
                                .wrap(),
                        );
                        ui.end_row();
                    }
                });
        });
}

/// Renders the complete human-readable War Thunder Localhost API (`8111/9222/10333`) live view.
pub(crate) fn render_local_api_panel(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    lang: UiLanguage,
    state: &mut LocalApiPanelState,
    actions: &mut Vec<UiAction>,
) {
    let is_ru = lang == UiLanguage::Ru;
    let h = &snap.local_api_health;
    let t = &snap.telemetry;

    wt_group_header(
        ui,
        if is_ru {
            "Локальный API War Thunder (127.0.0.1:8111 / 9222 / 10333)"
        } else {
            "War Thunder Localhost API (127.0.0.1:8111 / 9222 / 10333)"
        },
        0.0,
    );

    render_health_header(ui, snap, h, t, is_ru);

    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
        let filters: [(LocalApiFilter, &str, &str); 5] = [
            (LocalApiFilter::All, "All Endpoints", "Все разделы"),
            (LocalApiFilter::Vehicle, "Flight & Tank", "Техника и полёт"),
            (
                LocalApiFilter::MapMission,
                "Map & Mission",
                "Карта и миссия",
            ),
            (
                LocalApiFilter::FeedsChat,
                "HUD Feed & Chat",
                "События и чат",
            ),
            (
                LocalApiFilter::ToolsLogs,
                "Replay, /loc, Logs & RPC",
                "Повтор, /loc, логи и RPC",
            ),
        ];
        for (f, en, ru) in filters {
            let mut active = state.filter == f;
            if wt_toggle_chip(ui, &mut active, if is_ru { ru } else { en }) {
                state.filter = f;
            }
        }
    });
    ui.add_space(8.0);

    let show_vehicle = matches!(state.filter, LocalApiFilter::All | LocalApiFilter::Vehicle);
    let show_map = matches!(
        state.filter,
        LocalApiFilter::All | LocalApiFilter::MapMission
    );
    let show_feeds = matches!(
        state.filter,
        LocalApiFilter::All | LocalApiFilter::FeedsChat
    );
    let show_tools = matches!(
        state.filter,
        LocalApiFilter::All | LocalApiFilter::ToolsLogs
    );

    if show_vehicle {
        render_state_card(ui, snap, t, state, is_ru);
        render_indicators_card(ui, t, lang, state, is_ru);
    }
    if show_map {
        render_map_card(ui, snap, lang, is_ru);
        render_mission_card(ui, snap, is_ru);
    }
    if show_feeds {
        render_hudmsg_card(ui, snap, state, is_ru);
        render_gamechat_card(ui, snap, state, is_ru);
    }
    if show_tools {
        render_blk_profile_card(ui, snap, is_ru);
        render_replay_and_loc_card(ui, snap, state, actions, is_ru);
        render_logs_card(ui, snap, actions, is_ru);
        render_fm_and_rpc_card(ui, snap, state, actions, is_ru);
    }
}

fn render_blk_profile_card(ui: &mut egui::Ui, snap: &AppSnapshot, is_ru: bool) {
    let title = if is_ru {
        "Локальный профиль (.blk) и фильтры очереди"
    } else {
        "Local Profile (.blk) & Queue Toggles"
    };
    let (status_lbl, status_col) = match snap.local_wt_identity.as_ref() {
        Some(id) if id.not_logged_in => (
            if is_ru {
                "ЭКРАН ВХОДА"
            } else {
                "LOGIN SCREEN"
            },
            COLOR_WARN,
        ),
        Some(id) if id.verified_live => (
            if is_ru {
                "ПОДТВЕРЖДЁН 8111"
            } else {
                "VERIFIED 8111"
            },
            COLOR_OK,
        ),
        Some(_) => (
            if is_ru {
                "ДИСК (SAVES)"
            } else {
                "DISK (SAVES)"
            },
            COLOR_ACCENT,
        ),
        None => (
            if is_ru {
                "НЕ НАЙДЕН"
            } else {
                "NOT FOUND"
            },
            COLOR_DIM,
        ),
    };

    card_frame(
        ui,
        title,
        "Saves/{global,machine}.blk",
        status_lbl,
        status_col,
        |ui| {
            let Some(id) = snap.local_wt_identity.as_ref() else {
                ui.label(super::theme::rt_ui(
                    if is_ru {
                        "Локальные файлы профиля Saves/<uid>/production/*.blk ещё не обнаружены."
                    } else {
                        "Local War Thunder profile files Saves/<uid>/production/*.blk not detected yet."
                    },
                    11.5,
                    COLOR_MUTED,
                ));
                return;
            };

            let prof = &id.hangar_profile;
            egui::Grid::new("local_api_blk_profile_grid")
                .num_columns(2)
                .spacing([14.0, 4.0])
                .show(ui, |ui| {
                    let uid_val = if id.wt_user_id.is_empty() {
                        "—".to_owned()
                    } else {
                        format!("{} ({})", id.display_label(), id.source.label())
                    };
                    kv_row(
                        ui,
                        if is_ru {
                            "Аккаунт WT"
                        } else {
                            "WT Account"
                        },
                        &uid_val,
                        COLOR_TEXT_BRIGHT,
                    );

                    let lang_str = match id.game_locale {
                        Some(overlay_core::config::GameLocale::Ru) => "Russian (ru)",
                        Some(overlay_core::config::GameLocale::En) => "English (en)",
                        None => "—",
                    };
                    kv_row(
                        ui,
                        if is_ru {
                            "Язык клиента (machine.blk)"
                        } else {
                            "Client Language (machine.blk)"
                        },
                        lang_str,
                        if id.game_locale.is_some() {
                            COLOR_OK
                        } else {
                            COLOR_DIM
                        },
                    );

                    let mode_str = match (id.hangar_game_mode, id.hangar_game_mode_raw.as_deref()) {
                        (Some(m), Some(raw)) => format!("{} ({raw})", m.display_label(is_ru)),
                        (Some(m), None) => m.display_label(is_ru).to_owned(),
                        (None, Some(raw)) => format!("? ({raw})"),
                        (None, None) => "—".to_owned(),
                    };
                    kv_row(
                        ui,
                        if is_ru {
                            "Режим ангара (global.blk)"
                        } else {
                            "Hangar Mode (global.blk)"
                        },
                        &mode_str,
                        if id.hangar_game_mode.is_some() {
                            COLOR_ACCENT
                        } else {
                            COLOR_DIM
                        },
                    );

                    let nation_str = match (prof.country_slug.as_deref(), prof.country_id) {
                        (Some(slug), Some(cid)) => format!("{} (#{cid})", slug.to_uppercase()),
                        (Some(slug), None) => slug.to_uppercase(),
                        (None, Some(cid)) => format!("#{cid}"),
                        (None, None) => "—".to_owned(),
                    };
                    kv_row(
                        ui,
                        if is_ru { "Нация" } else { "Nation" },
                        &nation_str,
                        COLOR_TEXT,
                    );

                    if let Some(veh) = prof.selected_vehicle.as_deref() {
                        kv_row(
                            ui,
                            if is_ru {
                                "Техника в ангаре"
                            } else {
                                "Hangar Vehicle"
                            },
                            veh,
                            COLOR_TEXT_BRIGHT,
                        );
                    }

                    if prof.active_preset_name.is_some() || !prof.active_preset_units.is_empty() {
                        let preset_lbl = prof.active_preset_name.as_deref().unwrap_or("—");
                        let lineup = if prof.active_preset_units.is_empty() {
                            preset_lbl.to_owned()
                        } else {
                            format!(
                                "{preset_lbl} [{}]: {}",
                                prof.active_preset_units.len(),
                                prof.active_preset_units.join(", ")
                            )
                        };
                        kv_row(
                            ui,
                            if is_ru {
                                "Активный набор"
                            } else {
                                "Active Preset"
                            },
                            &lineup,
                            COLOR_TEXT,
                        );
                    }

                    let (streamer_lbl, streamer_col) = match id.streamer_mode {
                        Some(true) => (
                            if is_ru {
                                "ВКЛ (ник скрыт)"
                            } else {
                                "ON (nick hidden)"
                            },
                            COLOR_WARN,
                        ),
                        Some(false) => (if is_ru { "ВЫКЛ" } else { "OFF" }, COLOR_OK),
                        None => ("—", COLOR_DIM),
                    };
                    kv_row(
                        ui,
                        if is_ru {
                            "Режим стримера"
                        } else {
                            "Streamer Mode"
                        },
                        streamer_lbl,
                        streamer_col,
                    );

                    let hues_str = format!(
                        "Sq:{}  Ally:{}  Enemy:{}",
                        id.squad_hues
                            .squad_hue_deg
                            .map_or_else(|| "def".to_owned(), |d| format!("{d}°")),
                        id.squad_hues
                            .ally_hue_deg
                            .map_or_else(|| "def".to_owned(), |d| format!("{d}°")),
                        id.squad_hues
                            .enemy_hue_deg
                            .map_or_else(|| "def".to_owned(), |d| format!("{d}°")),
                    );
                    kv_row(
                        ui,
                        if is_ru {
                            "Палитра HUD (hue*)"
                        } else {
                            "HUD Hues (hue*)"
                        },
                        &hues_str,
                        COLOR_TEXT,
                    );
                });

            let q = &prof.queue_options;
            if !q.is_empty() {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                    let toggles: [(&str, &str, Option<bool>); 7] = [
                        ("Classic Air RB", "Классика АРБ", q.air_rb_classic),
                        (
                            "Nuclear Escalation",
                            "Ядерная эскалация",
                            q.air_rb_nuclear_escalation,
                        ),
                        ("Small Teams", "Такт. простор", q.small_teams),
                        ("Bullet Hell", "Bullet Hell", q.bullet_hell),
                        ("Night Battles", "Ночные бои", q.night_battles),
                        ("Auto-Squad", "Авто-отряд", q.auto_squad),
                        (
                            "Killlog Tags",
                            "Теги полков",
                            q.show_squadron_names_in_killlog,
                        ),
                    ];
                    for (en, ru, val) in toggles {
                        let Some(on) = val else { continue };
                        let name = if is_ru { ru } else { en };
                        let pill_txt = format!(
                            "{name}: {}",
                            if on {
                                if is_ru { "ВКЛ" } else { "ON" }
                            } else if is_ru {
                                "ВЫКЛ"
                            } else {
                                "OFF"
                            }
                        );
                        let col = if on { COLOR_OK } else { COLOR_DIM };
                        paint_hud_micro_pill(ui, &pill_txt, col, 0.92);
                    }
                });
            }
        },
    );
}

fn render_health_header(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    h: &overlay_core::wt8111::LocalApiHealth,
    t: &LocalVehicleTelemetry,
    is_ru: bool,
) {
    egui::Frame::new()
        .fill(BG_BADGE_SUBTLE)
        .stroke(Stroke::new(1.0_f32, BORDER_WELL_SUBTLE))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            wt_clip_ui_x(ui);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
                let url = snap
                    .wt_active_url
                    .as_deref()
                    .unwrap_or("http://127.0.0.1:8111");
                let (conn_lbl, conn_col) = if !snap.wt_connected {
                    (
                        if is_ru {
                            "Ожидание клиента War Thunder (пре-прогрев 2.5 Гц)"
                        } else {
                            "Waiting for War Thunder (2.5 Hz pre-warmer active)"
                        },
                        COLOR_WARN,
                    )
                } else if snap.webui_hud_degraded {
                    (
                        if is_ru {
                            "WebUIHud деградировал (гонка обновления webUi.vromfs.bin)"
                        } else {
                            "WebUIHud degraded (webUi.vromfs.bin reload race)"
                        },
                        COLOR_DANGER,
                    )
                } else if snap.is_replay_or_test_drive {
                    (
                        if is_ru {
                            "Подключено · Повтор / Пробный выезд"
                        } else {
                            "Connected · Replay / Test Drive"
                        },
                        COLOR_GOLD,
                    )
                } else if snap.in_battle {
                    (
                        if is_ru {
                            "Подключено · Активный бой (20 Гц)"
                        } else {
                            "Connected · Active Battle (20 Hz)"
                        },
                        COLOR_OK,
                    )
                } else {
                    (
                        if is_ru {
                            "Подключено · Ангар (1 Гц)"
                        } else {
                            "Connected · Hangar (1 Hz)"
                        },
                        COLOR_ACCENT,
                    )
                };
                ui.label(super::theme::rt_mono(url, 11.5, COLOR_TEXT_BRIGHT));
                paint_hud_micro_pill(ui, conn_lbl, conn_col, 0.96);
                if let Some(name) = t.display_vehicle_name() {
                    let raw_suffix = t
                        .raw_unit_id()
                        .filter(|raw| !raw.eq_ignore_ascii_case(&name))
                        .map_or_else(String::new, |raw| format!(" ({raw})"));
                    ui.label(super::theme::rt_accent(
                        format!("{name}{raw_suffix}"),
                        12.0,
                        COLOR_GOLD,
                    ));
                }
            });

            if snap.webui_hud_degraded {
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(super::theme::rt_micro(
                        if is_ru {
                            "Восстановление без перезапуска игры: откройте в игре QR-код тактической карты WT Assistant — это вызовет WebUIHud::init() и сразу восстановит /map_obj.json и /indicators. Никогда не включайте testWebUI:b=yes в config.blk!"
                        } else {
                            "Fix without restarting War Thunder: open the in-game WT Assistant Tactical Map QR — it triggers WebUIHud::init() and immediately restores /map_obj.json and /indicators. Never set testWebUI:b=yes in config.blk!"
                        },
                        10.5,
                        COLOR_WARN,
                    ))
                    .wrap(),
                );
            }

            ui.add_space(5.0);
            let pills: [(&str, bool); 15] = [
                ("GET /state", h.state_ok),
                ("GET /indicators", h.indicators_ok),
                ("GET /map_info.json", h.map_info_ok),
                ("GET /map_obj.json", h.map_obj_ok),
                ("GET /map.img", h.map_img_ok),
                ("GET /mission.json", h.mission_ok),
                ("GET /hudmsg", h.hudmsg_ok),
                ("GET /gamechat", h.gamechat_ok),
                ("GET /replay/status", h.replay_status_ok),
                ("GET /replay/start", h.replay_oracle_ok),
                ("GET /loc/<key>", h.loc_ok),
                ("GET /weblog", h.weblog_ok),
                ("GET /dm_log", h.dm_log_enabled),
                ("GET /editor/fm_*", h.fm_commands_ok || h.fm_log_ok),
                ("POST /rpc", h.rpc_ok),
            ];
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                for (name, active) in pills {
                    let col = if active { COLOR_OK } else { COLOR_DIM };
                    paint_hud_micro_pill(ui, name, col, if active { 0.96 } else { 0.65 });
                }
            });
        });
}

#[allow(clippy::too_many_lines)]
fn render_state_card(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    t: &LocalVehicleTelemetry,
    state: &mut LocalApiPanelState,
    is_ru: bool,
) {
    let active = snap.local_api_health.state_ok || t.ias_kmh.is_some() || !t.engines.is_empty();
    let (st_lbl, st_col) = if active {
        (if is_ru { "АКТИВЕН" } else { "LIVE" }, COLOR_OK)
    } else if snap.in_battle && matches!(t.hud_preset(), HudVehiclePreset::Ground) {
        (
            if is_ru {
                "ТОЛЬКО АВИА / ВЕРТ"
            } else {
                "AIR / HELI ONLY"
            },
            COLOR_MUTED,
        )
    } else {
        (if is_ru { "ОЖИДАНИЕ" } else { "IDLE" }, COLOR_DIM)
    };

    card_frame(
        ui,
        if is_ru {
            "Физика полёта, энергия, рули и двигатели"
        } else {
            "Flight Model, Energy, Controls & Powerplant"
        },
        "GET /state",
        st_lbl,
        st_col,
        |ui| {
            if !active {
                ui.add(
                    egui::Label::new(super::theme::rt_micro(
                        if is_ru {
                            "WebUIFM (/state) возвращает valid: false в ангаре и на наземной технике. При вылете на самолёте или вертолёте здесь появятся IAS/TAS/Мах, энергия (SEP/He), перегрузки (тек/мин/макс), радиус виража, рули, топливо (вкл. ПТБ), каждый двигатель (E1..E8) и РУД (MEC)."
                        } else {
                            "WebUIFM (/state) returns valid: false in Hangar and ground vehicles. Spawn an aircraft or helicopter to see IAS/TAS/Mach, energy (SEP/He), G-load (live/min/max), turn radius, control surfaces, fuel & aux tanks, per-engine rows (E1..E8), and MEC controls."
                        },
                        11.0,
                        COLOR_MUTED,
                    ))
                    .wrap(),
                );
                return;
            }

            ui.columns(2, |cols| {
                egui::Grid::new("local_api_state_kinematics")
                    .num_columns(2)
                    .spacing([10.0, 3.0])
                    .show(&mut cols[0], |ui| {
                        if let Some(v) = t.ias_kmh {
                            let peak = t
                                .peak_ias_kmh
                                .filter(|p| *p > v + 5.0)
                                .map_or_else(String::new, |p| format!(" (max {p:.0})"));
                            kv_row_tip(
                                ui,
                                if is_ru { "Приборная (IAS)" } else { "Indicated (IAS)" },
                                &format!("{v:.0} km/h{peak}"),
                                if t.has_speed_warning == Some(true) {
                                    COLOR_DANGER
                                } else {
                                    COLOR_TEXT_BRIGHT
                                },
                                Some(if is_ru {
                                    "Приборная скорость определяет флаттер крыла, скорость сваливания и эффективность рулей."
                                } else {
                                    "Indicated Airspeed governs stall speed, wing-rip limits, and control authority."
                                }),
                            );
                        }
                        if let Some(v) = t.tas_kmh {
                            kv_row_tip(
                                ui,
                                if is_ru { "Истинная (TAS)" } else { "True Airspeed (TAS)" },
                                &format!("{v:.0} km/h"),
                                COLOR_TEXT,
                                Some(if is_ru {
                                    "Реальная скорость сквозь воздух — на высоте выше приборной IAS."
                                } else {
                                    "Actual speed through the air mass — higher than IAS at altitude."
                                }),
                            );
                        }
                        if let Some(v) = t.mach {
                            kv_row(ui, "Mach (M)", &format!("M{v:.2}"), COLOR_ACCENT);
                        }
                        if let Some(v) = t.altitude_m {
                            let agl = t
                                .radio_altitude_m
                                .map_or_else(String::new, |a| format!(" · AGL {a:.0} m"));
                            kv_row(
                                ui,
                                if is_ru { "Высота (H / AGL)" } else { "Altitude (H / AGL)" },
                                &format!("{v:.0} m{agl}"),
                                COLOR_TEXT_BRIGHT,
                            );
                        }
                        if let Some(v) = t.climb_ms {
                            let col = if v >= 5.0 {
                                COLOR_OK
                            } else if v <= -12.0 {
                                COLOR_WARN
                            } else {
                                COLOR_TEXT
                            };
                            kv_row(
                                ui,
                                if is_ru { "Скороподъёмн. (Vy)" } else { "Climb Rate (Vy)" },
                                &format!("{v:+.1} m/s"),
                                col,
                            );
                        }
                        if let Some(v) = t.specific_excess_power_ms {
                            let state_hint = if v >= 10.0 {
                                if is_ru { " (набор энергии)" } else { " (gaining)" }
                            } else if v <= -10.0 {
                                if is_ru { " (потеря энергии)" } else { " (bleeding)" }
                            } else {
                                ""
                            };
                            let col = if v >= 10.0 {
                                COLOR_OK
                            } else if v <= -10.0 {
                                COLOR_WARN
                            } else {
                                COLOR_TEXT
                            };
                            kv_row_tip(
                                ui,
                                if is_ru { "Изб. мощность (SEP)" } else { "Excess Power (SEP)" },
                                &format!("{v:+.1} m/s{state_hint}"),
                                col,
                                Some(if is_ru {
                                    "Es = Vy + V·a/g: положительное значение означает, что самолёт накапливает энергию, отрицательное — теряет её в манёвре."
                                } else {
                                    "Es = Vy + V*a/g: positive means gaining total energy; negative means bleeding energy in maneuvers."
                                }),
                            );
                        }
                        if let Some(v) = t.specific_energy_m {
                            kv_row_tip(
                                ui,
                                if is_ru { "Полн. энергия (He)" } else { "Specific Energy (He)" },
                                &format!("{v:.0} m"),
                                COLOR_TEXT,
                                Some(if is_ru {
                                    "He = H + V²/(2g): высота, на которую самолёт может забраться, полностью переведя скорость в высоту."
                                } else {
                                    "He = H + V^2/(2g): equivalent altitude if all kinetic speed were converted into height."
                                }),
                            );
                        }
                        if let Some(v) = t.time_to_ground_sec() {
                            kv_row(
                                ui,
                                if is_ru { "До земли (GPWS)" } else { "Time To Ground (GPWS)" },
                                &format!("{v:.1} s"),
                                if v < 8.0 { COLOR_DANGER } else { COLOR_WARN },
                            );
                        }
                        if let Some(twr) = t.twr {
                            kv_row(
                                ui,
                                if is_ru { "Тяговооруж. (TWR)" } else { "Thrust/Weight (TWR)" },
                                &format!("{twr:.2}"),
                                COLOR_OK,
                            );
                        } else if let Some(hpt) = t.hp_per_ton {
                            kv_row(
                                ui,
                                if is_ru { "Уд. мощность" } else { "Power/Weight" },
                                &format!("{hpt:.0} hp/t"),
                                COLOR_OK,
                            );
                        }
                    });

                egui::Grid::new("local_api_state_aero")
                    .num_columns(2)
                    .spacing([10.0, 3.0])
                    .show(&mut cols[1], |ui| {
                        if let Some(v) = t.g_load {
                            let peaks = match (t.g_min, t.g_max) {
                                (Some(lo), Some(hi)) => format!(" [{lo:+.1}..{hi:+.1}]"),
                                _ => String::new(),
                            };
                            let col = if v.abs() >= 8.0 {
                                COLOR_DANGER
                            } else if v.abs() >= 5.5 {
                                COLOR_WARN
                            } else {
                                COLOR_TEXT_BRIGHT
                            };
                            kv_row(
                                ui,
                                if is_ru { "Перегрузка (Ny)" } else { "G-Load (Ny)" },
                                &format!("{v:+.2} G{peaks}"),
                                col,
                            );
                        }
                        if let Some(v) = t.aoa_deg {
                            kv_row_tip(
                                ui,
                                if is_ru { "Угол атаки (AoA)" } else { "Angle of Attack (AoA)" },
                                &format!("{v:+.1}°"),
                                if v.abs() >= 18.0 {
                                    COLOR_WARN
                                } else {
                                    COLOR_TEXT
                                },
                                Some(if is_ru {
                                    "Угол между крылом и потоком воздуха. Слишком большой УА ведёт к срыву потока и сваливанию."
                                } else {
                                    "Angle between wing chord and airflow. Excessive AoA causes stall and heavy energy bleed."
                                }),
                            );
                        }
                        if let Some(v) = t.aos_deg {
                            kv_row(
                                ui,
                                if is_ru { "Скольжение (AoS)" } else { "Sideslip (AoS)" },
                                &format!("{v:+.1}°"),
                                COLOR_TEXT,
                            );
                        }
                        if let Some(v) = t.roll_rate_deg_s {
                            kv_row(
                                ui,
                                if is_ru { "Скорость крена (Wx)" } else { "Roll Rate (Wx)" },
                                &format!("{v:+.0} °/s"),
                                COLOR_TEXT,
                            );
                        }
                        if let Some(v) = t.turn_rate_deg_s {
                            let rad = t
                                .turn_radius_m
                                .map_or_else(String::new, |r| format!(" · R {r:.0} m"));
                            kv_row(
                                ui,
                                if is_ru { "Вираж / Радиус" } else { "Turn Rate / Radius" },
                                &format!("{v:+.1} °/s{rad}"),
                                COLOR_ACCENT,
                            );
                        }
                        if let Some(v) = t.accel_ms2 {
                            kv_row(
                                ui,
                                if is_ru { "Ускорение" } else { "Longitudinal Accel" },
                                &format!("{v:+.1} m/s²"),
                                COLOR_TEXT,
                            );
                        }
                        if let (Some(fuel), Some(max_fuel)) = (t.fuel_kg, t.max_fuel_kg) {
                            let pct = t.fuel_pct().unwrap_or(0);
                            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                            let rtb = t.fuel_remaining_sec.map_or_else(String::new, |s| {
                                format!(" · {}", format_duration_mmss(s.round() as u32))
                            });
                            let col = if pct <= 12 {
                                COLOR_DANGER
                            } else if pct <= 25 {
                                COLOR_WARN
                            } else {
                                COLOR_OK
                            };
                            kv_row(
                                ui,
                                if is_ru { "Топливо (основн.)" } else { "Main Fuel" },
                                &format!("{fuel:.0}/{max_fuel:.0} kg ({pct}%{rtb})"),
                                col,
                            );
                        }
                        if let Some(aux) = t.fuel_aux_kg.filter(|v| *v > 0.5) {
                            kv_row(
                                ui,
                                if is_ru { "Доп. / ПТБ бак" } else { "Aux / Drop Tank" },
                                &format!("{aux:.0} kg"),
                                COLOR_ACCENT,
                            );
                        }
                        if let Some(burn) = t.fuel_burn_kg_per_sec {
                            kv_row(
                                ui,
                                if is_ru { "Расход топлива" } else { "Fuel Burn Rate" },
                                &format!("{burn:.2} kg/s"),
                                COLOR_MUTED,
                            );
                        }
                    });
            });

            // Control Surfaces bidirectional visual bars
            if t.aileron_pct.is_some()
                || t.elevator_pct.is_some()
                || t.rudder_pct.is_some()
                || t.flaps_pct.is_some()
                || t.airbrake_pct.is_some()
                || t.gear_pct.is_some()
            {
                ui.add_space(5.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(10.0, 4.0);
                    for (lbl, val) in [
                        (if is_ru { "Элер." } else { "AIL" }, t.aileron_pct),
                        (if is_ru { "РВ" } else { "ELV" }, t.elevator_pct),
                        (if is_ru { "РН" } else { "RUD" }, t.rudder_pct),
                    ] {
                        if let Some(v) = val {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                ui.label(super::theme::rt_micro(lbl, 10.5, COLOR_LABEL));
                                paint_bidir_bar(ui, 44.0, 6.0, v, COLOR_ACCENT);
                                ui.label(super::theme::rt_mono(
                                    format!("{v:+.0}%"),
                                    10.5,
                                    COLOR_TEXT,
                                ));
                            });
                        }
                    }
                    for (lbl, val, col) in [
                        (
                            if is_ru { "Закр." } else { "Flaps" },
                            t.flaps_pct,
                            COLOR_GOLD,
                        ),
                        (
                            if is_ru { "Тормоз" } else { "Airbrake" },
                            t.airbrake_pct,
                            COLOR_WARN,
                        ),
                        (
                            if is_ru { "Шасси" } else { "Gear" },
                            t.gear_pct,
                            COLOR_TEXT_BRIGHT,
                        ),
                    ] {
                        if let Some(v) = val {
                            ui.label(super::theme::rt_mono(
                                format!("{lbl} {v:.0}%"),
                                10.5,
                                if v > 0.5 { col } else { COLOR_MUTED },
                            ));
                        }
                    }
                });
            }

            // Per-Engine table (`E1..E8`)
            if !t.engines.is_empty() {
                ui.add_space(6.0);
                ui.label(super::theme::rt_accent(
                    if is_ru {
                        "Двигатели (по каждому E1..E8)"
                    } else {
                        "Per-Engine Telemetry (E1..E8)"
                    },
                    11.0,
                    COLOR_GOLD,
                ));
                egui::Grid::new("local_api_engines_grid")
                    .num_columns(7)
                    .spacing([10.0, 2.0])
                    .show(ui, |ui| {
                        for hdr in [
                            "#",
                            if is_ru { "Тяга" } else { "Thr" },
                            "RPM",
                            if is_ru {
                                "Мощн./Тяга"
                            } else {
                                "Power/Thrust"
                            },
                            if is_ru { "Вода" } else { "H2O" },
                            if is_ru { "Масло" } else { "OIL" },
                            if is_ru {
                                "РУД / Сопло"
                            } else {
                                "MEC / Nozzle"
                            },
                        ] {
                            ui.label(super::theme::rt_micro(hdr, 10.0, COLOR_LABEL));
                        }
                        ui.end_row();
                        for eng in &t.engines {
                            ui.label(super::theme::rt_mono(
                                format!("E{}", eng.index),
                                11.0,
                                COLOR_GOLD,
                            ));
                            if let Some(thr) = eng.throttle_pct {
                                let is_wep = thr > 100.5;
                                ui.label(super::theme::rt_mono(
                                    if is_wep {
                                        format!("{thr:.0}% {}", if is_ru { "ФОРС" } else { "WEP" })
                                    } else {
                                        format!("{thr:.0}%")
                                    },
                                    11.0,
                                    if is_wep {
                                        COLOR_DANGER
                                    } else {
                                        COLOR_TEXT_BRIGHT
                                    },
                                ));
                            } else {
                                ui.label(super::theme::rt_mono("-", 11.0, COLOR_DIM));
                            }
                            ui.label(super::theme::rt_mono(
                                eng.rpm
                                    .map_or_else(|| "-".to_owned(), |r| format!("{r:.0}")),
                                11.0,
                                COLOR_TEXT,
                            ));
                            let output = match (eng.thrust_kgs, eng.power_hp) {
                                (Some(kgf), _) => {
                                    format!("{kgf:.0} {}", if is_ru { "кгс" } else { "kgf" })
                                }
                                (None, Some(hp)) => {
                                    format!("{hp:.0} {}", if is_ru { "л.с." } else { "hp" })
                                }
                                _ => "-".to_owned(),
                            };
                            ui.label(super::theme::rt_mono(output, 11.0, COLOR_TEXT_BRIGHT));
                            ui.label(super::theme::rt_mono(
                                eng.water_temp_c
                                    .map_or_else(|| "-".to_owned(), |w| format!("{w:.0}°C")),
                                11.0,
                                eng.water_temp_c.map_or(COLOR_DIM, thermal_color),
                            ));
                            ui.label(super::theme::rt_mono(
                                eng.oil_temp_c
                                    .map_or_else(|| "-".to_owned(), |o| format!("{o:.0}°C")),
                                11.0,
                                eng.oil_temp_c.map_or(COLOR_DIM, thermal_color),
                            ));
                            let mut mec = Vec::new();
                            if let Some(rt) = eng.rpm_throttle_pct {
                                mec.push(format!("RPMThr:{rt:.0}%"));
                            }
                            if let Some(r) = eng.radiator_pct {
                                mec.push(format!("R:{r:.0}%"));
                            }
                            if let Some(or) = eng.oil_radiator_pct {
                                mec.push(format!("OR:{or:.0}%"));
                            }
                            if let Some(m) = eng.mixture_pct {
                                mec.push(format!("M:{m:.0}%"));
                            }
                            if let Some(st) = eng.compressor_stage {
                                mec.push(format!("S{st}"));
                            }
                            if let Some(mag) = eng.magneto {
                                mec.push(format!("Mag:{mag}"));
                            }
                            if let Some(n) = eng.nozzle_pct {
                                mec.push(format!("Noz:{n:.0}%"));
                            }
                            if let Some(mp) = eng.manifold_pressure_atm {
                                mec.push(format!("{mp:.2}a"));
                            }
                            if let Some(eff) = eng.prop_efficiency_pct {
                                mec.push(format!("Eff:{eff:.0}%"));
                            }
                            if let Some(pp) = eng.prop_pitch_deg {
                                mec.push(format!("PP:{pp:.0}°"));
                            }
                            ui.label(super::theme::rt_micro(
                                if mec.is_empty() {
                                    "-".to_owned()
                                } else {
                                    mec.join(" ")
                                },
                                10.0,
                                COLOR_ACCENT,
                            ));
                            ui.end_row();
                        }
                    });
            }

            // Expandable 100% Raw `/state` Key Inspector
            if !t.raw_state.is_empty() {
                ui.add_space(5.0);
                wt_toggle_chip(
                    ui,
                    &mut state.show_raw_state,
                    &if is_ru {
                        format!("Все сырые ключи /state ({})", t.raw_state.len())
                    } else {
                        format!("All Raw /state Keys ({})", t.raw_state.len())
                    },
                );
                if state.show_raw_state {
                    render_raw_key_table(
                        ui,
                        "raw_state_keys",
                        &t.raw_state,
                        &mut state.raw_key_filter,
                        is_ru,
                    );
                }
            }
        },
    );
}

#[allow(clippy::too_many_lines)]
fn render_indicators_card(
    ui: &mut egui::Ui,
    t: &LocalVehicleTelemetry,
    lang: UiLanguage,
    state: &mut LocalApiPanelState,
    is_ru: bool,
) {
    let (st_lbl, st_col) = if t.valid {
        let kind_lbl = match t.resolved_vehicle_kind() {
            "ship" => {
                if is_ru {
                    "ФЛОТ / КОРАБЛЬ"
                } else {
                    "NAVAL VESSEL"
                }
            }
            "tank" => {
                if is_ru {
                    "ТАНК / НАЗЕМНАЯ"
                } else {
                    "GROUND VEHICLE"
                }
            }
            "heli" => {
                if is_ru {
                    "ВЕРТОЛЁТ"
                } else {
                    "HELICOPTER"
                }
            }
            _ => {
                if is_ru {
                    "АВИАЦИЯ"
                } else {
                    "AIRCRAFT"
                }
            }
        };
        (kind_lbl, COLOR_OK)
    } else if t.in_spawn_screen {
        (
            if is_ru {
                "ЭКРАН ВОЗРОЖДЕНИЯ"
            } else {
                "RESPAWN SCREEN"
            },
            COLOR_GOLD,
        )
    } else {
        (
            if is_ru {
                "НЕТ ДАННЫХ"
            } else {
                "INACTIVE"
            },
            COLOR_DIM,
        )
    };

    card_frame(
        ui,
        if is_ru {
            "Приборы кабины, экипаж, сенсоры и модули"
        } else {
            "Cockpit Instruments, Crew, Sensors & Modules"
        },
        "GET /indicators",
        st_lbl,
        st_col,
        |ui| {
            if !t.valid {
                ui.add(
                    egui::Label::new(super::theme::rt_micro(
                        if is_ru {
                            "Ожидание активной техники в бою. В танках /indicators передаёт все 45 ключей (передача со смещением neutral, 3-состояния ЛПО/СОЭП, экипаж, таймеры наводчика/мехвода и живые повреждения модулей даже в онлайн-РБ!)."
                        } else {
                            "Waiting for an active vehicle in battle. In tanks, /indicators exposes all 45 compiled keys (neutral-offset gear, tristate LWS/IRCM, crew timers, and live online RB module damage & fire alerts)."
                        },
                        11.0,
                        COLOR_MUTED,
                    ))
                    .wrap(),
                );
                return;
            }

            if matches!(t.hud_preset(), HudVehiclePreset::Ground) {
                render_ground_indicators(ui, t, lang, is_ru);
            } else {
                render_air_indicators(ui, t, lang, is_ru);
            }

            if !t.raw_indicators.is_empty() {
                ui.add_space(5.0);
                wt_toggle_chip(
                    ui,
                    &mut state.show_raw_indicators,
                    &if is_ru {
                        format!("Все сырые ключи /indicators ({})", t.raw_indicators.len())
                    } else {
                        format!("All Raw /indicators Keys ({})", t.raw_indicators.len())
                    },
                );
                if state.show_raw_indicators {
                    render_raw_key_table(
                        ui,
                        "raw_indicators_keys",
                        &t.raw_indicators,
                        &mut state.raw_key_filter,
                        is_ru,
                    );
                }
            }
        },
    );
}

#[allow(clippy::too_many_lines)]
fn render_ground_indicators(
    ui: &mut egui::Ui,
    t: &LocalVehicleTelemetry,
    lang: UiLanguage,
    is_ru: bool,
) {
    ui.columns(2, |cols| {
        egui::Grid::new("local_api_tank_mobility")
            .num_columns(2)
            .spacing([10.0, 3.0])
            .show(&mut cols[0], |ui| {
                if let Some(spd) = t.ground_speed_kmh {
                    let warn_s = if t.has_speed_warning == Some(true) {
                        if is_ru { " (ПРЕВЫШ.!)" } else { " (WARN!)" }
                    } else {
                        ""
                    };
                    kv_row(
                        ui,
                        if is_ru { "Скорость" } else { "Ground Speed" },
                        &format!("{spd:.0} km/h{warn_s}"),
                        if t.has_speed_warning == Some(true) {
                            COLOR_DANGER
                        } else {
                            COLOR_TEXT_BRIGHT
                        },
                    );
                }
                if let Some(g) = t.gear {
                    let raw_hint = match (t.gear_raw, t.gear_neutral) {
                        (Some(r), Some(n)) => format!(" (raw {r} − N{n})"),
                        _ => String::new(),
                    };
                    kv_row_tip(
                        ui,
                        if is_ru { "Передача" } else { "Effective Gear" },
                        &format!("{}{raw_hint}", format_gear_human(g)),
                        if g < 0 { COLOR_WARN } else { COLOR_TEXT_BRIGHT },
                        Some(if is_ru {
                            "Реальная передача вычисляется как gear − gear_neutral (0 = N, <0 = задний ход R, >0 = вперёд G)."
                        } else {
                            "Effective gear equals gear - gear_neutral (0 = Neutral, <0 = Reverse, >0 = Forward)."
                        }),
                    );
                }
                if let Some(rpm) = t.rpm {
                    kv_row(ui, "RPM", &format!("{rpm:.0}"), COLOR_TEXT);
                }
                if let Some(cc) = t.cruise_control {
                    kv_row(
                        ui,
                        if is_ru { "Круиз-контроль" } else { "Cruise Control" },
                        &cruise_control_label(cc, is_ru),
                        if cc != 0 { COLOR_GOLD } else { COLOR_MUTED },
                    );
                }
                if let Some(dm) = t.driving_direction_mode {
                    kv_row(
                        ui,
                        if is_ru { "Режим движения" } else { "Drive Mode" },
                        drive_mode_label(dm, is_ru),
                        COLOR_MUTED,
                    );
                }
                if let Some(ammo) = t.first_stage_ammo {
                    kv_row(
                        ui,
                        if is_ru { "БК 1-й очереди" } else { "1st-Stage Ammo" },
                        &format!("{ammo}"),
                        if ammo == 0 {
                            COLOR_DANGER
                        } else if ammo <= 3 {
                            COLOR_WARN
                        } else {
                            COLOR_TEXT_BRIGHT
                        },
                    );
                }
                if let Some(w) = t.water_temp_c {
                    kv_row(
                        ui,
                        if is_ru { "Вода / ОЖ" } else { "Coolant Temp" },
                        &format!("{w:.0}°C"),
                        thermal_color(w),
                    );
                }
                if let Some(o) = t.oil_temp_c {
                    kv_row(
                        ui,
                        if is_ru { "Масло" } else { "Oil Temp" },
                        &format!("{o:.0}°C"),
                        thermal_color(o),
                    );
                }
            });

        egui::Grid::new("local_api_tank_systems")
            .num_columns(2)
            .spacing([10.0, 3.0])
            .show(&mut cols[1], |ui| {
                let (stab_l, stab_c) = tristate_label_color(t.stabilizer, is_ru, COLOR_OK);
                kv_row(
                    ui,
                    if is_ru { "Стабилизатор" } else { "Stabilizer" },
                    stab_l,
                    stab_c,
                );
                let (lws_l, lws_c) = tristate_label_color(t.lws, is_ru, COLOR_DANGER);
                kv_row_tip(
                    ui,
                    if is_ru { "ЛПО (лазер)" } else { "LWS Laser Warning" },
                    lws_l,
                    lws_c,
                    Some(if is_ru {
                        "Три состояния: -1 нет на технике, 0 установлен и ждёт, 1 активное лазерное облучение!"
                    } else {
                        "Tristate sensor: -1 not equipped, 0 idle/ready, 1 active laser warning!"
                    }),
                );
                let (ircm_l, ircm_c) = tristate_label_color(t.ircm, is_ru, COLOR_ACCENT);
                kv_row(
                    ui,
                    if is_ru { "СОЭП (IRCM)" } else { "IRCM Jammer" },
                    ircm_l,
                    ircm_c,
                );
                if let (Some(c), Some(tot)) = (t.crew_current, t.crew_total) {
                    let heal = t
                        .crew_heal_sec
                        .map_or_else(String::new, |s| format!(" · heal {s:.1}s"));
                    kv_row(
                        ui,
                        if is_ru { "Экипаж" } else { "Crew" },
                        &format!("{c} / {tot}{heal}"),
                        if c <= 1 {
                            COLOR_DANGER
                        } else if c < tot {
                            COLOR_WARN
                        } else {
                            COLOR_OK
                        },
                    );
                }
                if let Some(dist) = t.crew_distance {
                    kv_row(
                        ui,
                        if is_ru { "Пополнение экип." } else { "Crew Replenish" },
                        &format!("{:.0}%", dist * 100.0),
                        if dist < 0.99 { COLOR_WARN } else { COLOR_MUTED },
                    );
                }
                if t.gunner_down
                    || t.gunner_time_sec.is_some()
                    || t.gunner_time_to_available_sec.is_some()
                    || t.gunner_heal_sec.is_some()
                {
                    let txt = format!(
                        "{}{}{}{}",
                        if t.gunner_down {
                            if is_ru { "Замена" } else { "Replacing" }
                        } else if is_ru {
                            "Ранен"
                        } else {
                            "Healing"
                        },
                        t.gunner_time_sec
                            .map_or_else(String::new, |s| format!(" {s:.1}s")),
                        t.gunner_time_to_available_sec
                            .filter(|a| t.gunner_time_sec.is_none_or(|b| (a - b).abs() > 0.2))
                            .map_or_else(String::new, |s| format!(" (avail {s:.1}s)")),
                        t.gunner_heal_sec
                            .map_or_else(String::new, |s| format!(" (heal {s:.1}s)")),
                    );
                    kv_row(
                        ui,
                        if is_ru { "Наводчик" } else { "Gunner" },
                        &txt,
                        COLOR_DANGER,
                    );
                }
                if t.driver_down || t.driver_time_sec.is_some() || t.driver_heal_sec.is_some() {
                    let txt = format!(
                        "{}{}{}",
                        if t.driver_down {
                            if is_ru { "Замена" } else { "Replacing" }
                        } else if is_ru {
                            "Ранен"
                        } else {
                            "Healing"
                        },
                        t.driver_time_sec
                            .map_or_else(String::new, |s| format!(" {s:.1}s")),
                        t.driver_heal_sec
                            .map_or_else(String::new, |s| format!(" (heal {s:.1}s)")),
                    );
                    kv_row(
                        ui,
                        if is_ru { "Мехвод" } else { "Driver" },
                        &txt,
                        COLOR_WARN,
                    );
                }
                if let Some(ang) = t.roll_indicator_angle {
                    let vis = match (t.roll_indicator_available, t.roll_indicator_visible) {
                        (Some(true), Some(true)) => if is_ru { " · видим" } else { " · visible" },
                        (Some(true), Some(false)) => if is_ru { " · скрыт" } else { " · hidden" },
                        _ => "",
                    };
                    kv_row(
                        ui,
                        if is_ru { "Крен корпуса" } else { "Hull Tilt" },
                        &format!(
                            "{ang:.1}°{}{vis}",
                            if t.roll_indicator_critical { " (CRIT!)" } else { "" }
                        ),
                        if t.roll_indicator_critical {
                            COLOR_DANGER
                        } else {
                            COLOR_TEXT
                        },
                    );
                }
            });
    });

    // Visual 8-Module Health Matrix (3-stage severity: OK / DMG / BROKEN / DEAD) + Fire & Repair
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
        if t.burns {
            paint_hud_micro_pill(
                ui,
                if is_ru { "ПОЖАР!" } else { "ON FIRE!" },
                COLOR_DANGER,
                1.0,
            );
        }
        if t.is_repairing {
            let mode = if t.is_repairing_auto {
                if is_ru {
                    "АВТО-РЕМОНТ"
                } else {
                    "AUTO-REPAIR"
                }
            } else if is_ru {
                "РЕМОНТ"
            } else {
                "REPAIRING"
            };
            let txt = t
                .repair_time_sec
                .map_or_else(|| mode.to_owned(), |s| format!("{mode} {s:.1}s"));
            paint_hud_micro_pill(ui, &txt, COLOR_WARN, 0.96);
        }
        for (code, sev) in t.module_states.as_array() {
            let name = lang.damage_module_label(code);
            let (suffix, col, alpha) = match sev {
                ModuleDamageSeverity::Ok => ("OK", COLOR_OK, 0.65),
                ModuleDamageSeverity::Damaged => {
                    (if is_ru { "ПОВР" } else { "DMG" }, COLOR_WARN, 0.96)
                }
                ModuleDamageSeverity::Broken => {
                    (if is_ru { "ВЫБИТ" } else { "BROKEN" }, COLOR_DANGER, 0.98)
                }
                ModuleDamageSeverity::Dead => {
                    (if is_ru { "УНИЧТ" } else { "DEAD" }, COLOR_DANGER, 1.0)
                }
            };
            paint_hud_micro_pill(ui, &format!("{name}: {suffix}"), col, alpha);
        }
    });
}

#[allow(clippy::too_many_lines)]
fn render_air_indicators(
    ui: &mut egui::Ui,
    t: &LocalVehicleTelemetry,
    lang: UiLanguage,
    is_ru: bool,
) {
    ui.columns(2, |cols| {
        egui::Grid::new("local_api_air_ind_1")
            .num_columns(2)
            .spacing([10.0, 3.0])
            .show(&mut cols[0], |ui| {
                if let Some(hdg) = t.compass_deg {
                    kv_row(
                        ui,
                        if is_ru { "Компас" } else { "Compass" },
                        &lang.format_compass(hdg),
                        COLOR_TEXT_BRIGHT,
                    );
                }
                if let Some(p) = t.pitch_deg {
                    kv_row(
                        ui,
                        if is_ru { "Тангаж" } else { "Pitch" },
                        &format!("{p:+.1}°"),
                        COLOR_TEXT,
                    );
                }
                if let Some(r) = t.roll_deg {
                    kv_row(
                        ui,
                        if is_ru { "Крен" } else { "Roll / Bank" },
                        &format!("{r:+.1}°"),
                        COLOR_TEXT,
                    );
                }
                if let Some(b) = t.bank_deg {
                    kv_row(
                        ui,
                        if is_ru {
                            "Указатель скольж."
                        } else {
                            "Slip Ball"
                        },
                        &format!("{b:+.2}"),
                        COLOR_TEXT,
                    );
                }
                if let Some(tr) = t.turn_deg {
                    kv_row(
                        ui,
                        if is_ru {
                            "Указатель поворота"
                        } else {
                            "Turn Coord."
                        },
                        &format!("{tr:+.2}"),
                        COLOR_TEXT,
                    );
                }
                if let Some(agl) = t.radio_altitude_m {
                    kv_row(
                        ui,
                        if is_ru {
                            "Радиовысота (AGL)"
                        } else {
                            "Radar Alt (AGL)"
                        },
                        &format!("{agl:.0} m"),
                        COLOR_GOLD,
                    );
                }
                if let Some(rr) = t.rotor_rpm {
                    kv_row(
                        ui,
                        if is_ru {
                            "Обороты винта"
                        } else {
                            "Rotor RPM"
                        },
                        &format!("{rr:.0} rpm"),
                        COLOR_TEXT_BRIGHT,
                    );
                }
                if let Some((hh, mm, ss)) = t.cockpit_clock_hms {
                    kv_row(
                        ui,
                        if is_ru {
                            "Часы кабины"
                        } else {
                            "Cockpit Clock"
                        },
                        &format!("{hh:02}:{mm:02}:{ss:02}"),
                        COLOR_MUTED,
                    );
                }
            });

        egui::Grid::new("local_api_air_ind_2")
            .num_columns(2)
            .spacing([10.0, 3.0])
            .show(&mut cols[1], |ui| {
                if let Some(sw) = t.wing_sweep_pct {
                    kv_row(
                        ui,
                        if is_ru {
                            "Стреловидность"
                        } else {
                            "Wing Sweep"
                        },
                        &format!("{sw:.0}%"),
                        COLOR_ACCENT,
                    );
                }
                if let Some(vtol) = t.vtol_nozzle_deg {
                    kv_row(
                        ui,
                        if is_ru {
                            "Сопло СВВП (VTOL)"
                        } else {
                            "VTOL Nozzle"
                        },
                        &format!("{vtol:.0}°"),
                        COLOR_GOLD,
                    );
                }
                if let Some(bl) = t.blister_open {
                    kv_row(
                        ui,
                        if is_ru {
                            "Фонарь кабины"
                        } else {
                            "Canopy / Blister"
                        },
                        if bl > 0.05 {
                            if is_ru { "ОТКРЫТ" } else { "OPEN" }
                        } else if is_ru {
                            "Закрыт"
                        } else {
                            "Closed"
                        },
                        if bl > 0.05 { COLOR_WARN } else { COLOR_OK },
                    );
                }
                if let Some(cht) = t.head_temp_c {
                    kv_row(
                        ui,
                        if is_ru {
                            "Темп. головок (CHT)"
                        } else {
                            "Cylinder Head Temp"
                        },
                        &format!("{cht:.0}°C"),
                        thermal_color(cht),
                    );
                }
                if let Some(carb) = t.carb_temp_c {
                    kv_row(
                        ui,
                        if is_ru {
                            "Карбюратор"
                        } else {
                            "Carburetor Temp"
                        },
                        &format!("{carb:.0}°C"),
                        COLOR_TEXT,
                    );
                }
                if let Some(op) = t.oil_pressure {
                    kv_row(
                        ui,
                        if is_ru {
                            "Давление масла"
                        } else {
                            "Oil Pressure"
                        },
                        &format!("{op:.2}"),
                        COLOR_TEXT,
                    );
                }
                if let Some(fp) = t.fuel_pressure {
                    kv_row(
                        ui,
                        if is_ru {
                            "Давление топлива"
                        } else {
                            "Fuel Pressure"
                        },
                        &format!("{fp:.2}"),
                        COLOR_TEXT,
                    );
                }
                if let Some(fc) = t.fuel_consume {
                    kv_row(
                        ui,
                        if is_ru {
                            "Расход (прибор)"
                        } else {
                            "Fuel Flow Gauge"
                        },
                        &format!("{fc:.2}"),
                        COLOR_MUTED,
                    );
                }
                if let Some(o2) = t.oxygen_pct {
                    kv_row(
                        ui,
                        if is_ru {
                            "Кислород (O2)"
                        } else {
                            "Oxygen (O2)"
                        },
                        &format!("{o2:.0}%"),
                        if o2 < 25.0 { COLOR_WARN } else { COLOR_ACCENT },
                    );
                }
                if let Some(tr) = t.trimmer_pct {
                    kv_row(
                        ui,
                        if is_ru {
                            "Триммер РВ"
                        } else {
                            "Elevator Trim"
                        },
                        &format!("{tr:+.1}%"),
                        COLOR_TEXT,
                    );
                }
                if t.gear_l_down.is_some()
                    || t.gear_c_down.is_some()
                    || t.gear_r_down.is_some()
                    || t.gears_lamp.is_some()
                {
                    let sym = |o: Option<bool>| match o {
                        Some(true) => "●",
                        Some(false) => "○",
                        None => "-",
                    };
                    let txt = if t.gear_l_down.is_some()
                        || t.gear_c_down.is_some()
                        || t.gear_r_down.is_some()
                    {
                        format!(
                            "L{} C{} R{}",
                            sym(t.gear_l_down),
                            sym(t.gear_c_down),
                            sym(t.gear_r_down)
                        )
                    } else if t.gears_lamp == Some(true) {
                        "ON".to_owned()
                    } else {
                        "OFF".to_owned()
                    };
                    let any_down = t.gear_l_down == Some(true)
                        || t.gear_c_down == Some(true)
                        || t.gear_r_down == Some(true)
                        || t.gears_lamp == Some(true);
                    kv_row(
                        ui,
                        if is_ru {
                            "Лампы шасси"
                        } else {
                            "Gear Lamps (L/C/R)"
                        },
                        &txt,
                        if any_down { COLOR_OK } else { COLOR_MUTED },
                    );
                }
            });
    });

    // Cockpit stick & rudder pedals visual bars (from `/indicators`)
    if t.stick_ailerons.is_some() || t.stick_elevator.is_some() || t.pedals.is_some() {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(10.0, 4.0);
            for (lbl, val) in [
                (if is_ru { "РУС крен" } else { "Stick X" }, t.stick_ailerons),
                (
                    if is_ru { "РУС танг." } else { "Stick Y" },
                    t.stick_elevator,
                ),
                (if is_ru { "Педали" } else { "Pedals" }, t.pedals),
            ] {
                if let Some(v) = val {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.label(super::theme::rt_micro(lbl, 10.5, COLOR_LABEL));
                        paint_bidir_bar(ui, 40.0, 6.0, v * 100.0, COLOR_GOLD);
                        ui.label(super::theme::rt_mono(format!("{v:+.2}"), 10.5, COLOR_TEXT));
                    });
                }
            }
        });
    }

    // Weapon groups & cockpit ammo counters (`W1..W8`)
    let has_weapons =
        t.weapons_active.iter().any(|&a| a) || t.ammo_counters.iter().any(Option::is_some);
    if has_weapons {
        ui.add_space(5.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            ui.label(super::theme::rt_micro(
                if is_ru {
                    "Вооружение:"
                } else {
                    "Weapons:"
                },
                11.0,
                COLOR_LABEL,
            ));
            for i in 0..8 {
                if t.weapons_active[i] || t.ammo_counters[i].is_some() {
                    let txt = match t.ammo_counters[i] {
                        Some(n) => format!(
                            "W{}{}: {n}",
                            i + 1,
                            if t.weapons_active[i] { " FIRE" } else { "" }
                        ),
                        None => format!("W{} FIRE", i + 1),
                    };
                    paint_hud_micro_pill(
                        ui,
                        &txt,
                        if t.weapons_active[i] {
                            COLOR_DANGER
                        } else {
                            COLOR_GOLD
                        },
                        0.95,
                    );
                }
            }
        });
    }
}

#[allow(clippy::too_many_lines)]
fn render_map_card(ui: &mut egui::Ui, snap: &AppSnapshot, lang: UiLanguage, is_ru: bool) {
    let active = snap.map_info.is_some();
    let sum = &snap.map_objects_summary;
    card_frame(
        ui,
        if is_ru {
            "Тактическая карта, точки захвата и ближайший аэродром"
        } else {
            "Tactical Map, Capture Zones & Nearest Airfield (RTB)"
        },
        "/map_info.json · /map_obj.json · /map.img",
        if active {
            if is_ru { "В БОЮ" } else { "ACTIVE" }
        } else if is_ru {
            "ОЖИДАНИЕ"
        } else {
            "IDLE"
        },
        if active { COLOR_OK } else { COLOR_DIM },
        |ui| {
            let Some(info) = &snap.map_info else {
                ui.add(
                    egui::Label::new(super::theme::rt_micro(
                        if is_ru {
                            "Ожидание начала боя — здесь появятся размеры карты и танковой зоны, квадрат игрока, курс/дистанция/ETA до союзного аэродрома, дистанция и прогресс захвата точек (0–100%), ближайшая база бомбардировки и сводка союзных сил."
                        } else {
                            "Waiting for battle — shows full world & battle-area dimensions, player grid & meters, nearest friendly airfield RTB bearing/ETA, continuous 0–100% zone capture bars with distance/bearing, nearest bombing base, and fair-play friendly unit counts."
                        },
                        11.0,
                        COLOR_MUTED,
                    ))
                    .wrap(),
                );
                return;
            };

            let (w_m, h_m) = info.world_size_m();
            let (cell_x, _) = info.cell_size_m();
            ui.columns(2, |cols| {
                egui::Grid::new("local_api_map_meta")
                    .num_columns(2)
                    .spacing([10.0, 3.0])
                    .show(&mut cols[0], |ui| {
                        kv_row(
                            ui,
                            if is_ru {
                                "Вся карта (авиа)"
                            } else {
                                "Full World Map"
                            },
                            &format!("{:.1} × {:.1} km", w_m / 1000.0, h_m / 1000.0),
                            COLOR_TEXT_BRIGHT,
                        );
                        kv_row(
                            ui,
                            if is_ru {
                                "Зона боя (сетка)"
                            } else {
                                "Battle Area (grid)"
                            },
                            &format!(
                                "{:.1} × {:.1} km · {cell_x:.0} m/sq",
                                info.grid_size.0 / 1000.0,
                                info.grid_size.1 / 1000.0,
                            ),
                            COLOR_TEXT,
                        );
                        kv_row(
                            ui,
                            if is_ru {
                                "Поколение / Режим"
                            } else {
                                "Generation / HUD"
                            },
                            &format!(
                                "#{} · {}",
                                info.map_generation,
                                snap.local_api_health.hud_type.map_or_else(
                                    || "-".to_owned(),
                                    |v| hud_type_label(v, is_ru).to_owned(),
                                )
                            ),
                            COLOR_MUTED,
                        );
                        let img_lbl = snap.map_image_bytes.as_ref().map_or_else(
                            || {
                                if is_ru {
                                    "не загружена".to_owned()
                                } else {
                                    "not loaded".to_owned()
                                }
                            },
                            |b| format!("JPEG {} KiB", b.len() / 1024),
                        );
                        kv_row(
                            ui,
                            "/map.img",
                            &img_lbl,
                            if snap.map_image_bytes.is_some() {
                                COLOR_OK
                            } else {
                                COLOR_MUTED
                            },
                        );
                    });

                egui::Grid::new("local_api_map_player")
                    .num_columns(2)
                    .spacing([10.0, 3.0])
                    .show(&mut cols[1], |ui| {
                        if let Some(pos) = snap.telemetry.map_pos {
                            let (wx, wz) = info.norm_to_world_m(f64::from(pos.x), f64::from(pos.y));
                            let grid = active_projection(snap, MapViewZoom::BattleArea)
                                .and_then(|proj| proj.grid_cell_for_map_pos(pos))
                                .unwrap_or_else(|| "-".to_owned());
                            kv_row(
                                ui,
                                if is_ru {
                                    "Позиция игрока"
                                } else {
                                    "Player Position"
                                },
                                &format!(
                                    "{grid} ({wx:.0}, {wz:.0} {})",
                                    if is_ru { "м" } else { "m" }
                                ),
                                COLOR_GOLD,
                            );
                        }
                        if let Some(af) = &sum.nearest_friendly_airfield {
                            let rwy_lbl = if is_ru { "ВПП" } else { "RWY" };
                            let eta_lbl = if is_ru { "Подлёт" } else { "ETA" };
                            let rwy = af
                                .runway_heading_deg
                                .map_or_else(String::new, |h| format!(" · {rwy_lbl} {h:03}°"));
                            let eta = snap
                                .telemetry
                                .tas_kmh
                                .or(snap.telemetry.ias_kmh)
                                .filter(|&v| v > 60.0)
                                .map_or_else(String::new, |kmh| {
                                    #[allow(
                                        clippy::cast_possible_truncation,
                                        clippy::cast_sign_loss
                                    )]
                                    let sec =
                                        ((af.distance_m / (kmh / 3.6)).round() as u32).min(3599);
                                    format!(" · {eta_lbl} {}", format_duration_mmss(sec))
                                });
                            kv_row(
                                ui,
                                if is_ru {
                                    "Ближ. союзн. аэр."
                                } else {
                                    "Nearest Friendly AF"
                                },
                                &format!(
                                    "{:.1} {} · {}{rwy}{eta}",
                                    af.distance_m / 1000.0,
                                    if is_ru { "км" } else { "km" },
                                    lang.format_compass(f32::from(af.bearing_deg)),
                                ),
                                COLOR_OK,
                            );
                        }
                        if let Some(bp) = &sum.nearest_bombing_point {
                            kv_row(
                                ui,
                                if is_ru {
                                    "Ближ. база бомб."
                                } else {
                                    "Nearest Bomb Base"
                                },
                                &format!(
                                    "{:.1} km · {}",
                                    bp.distance_m / 1000.0,
                                    lang.format_compass(f32::from(bp.bearing_deg)),
                                ),
                                COLOR_GOLD,
                            );
                        }
                        kv_row(
                            ui,
                            if is_ru {
                                "Союзники на карте"
                            } else {
                                "Friendly Units"
                            },
                            &format!(
                                "{} {} · {} {} · {} AF · {} {}",
                                sum.friendly_air_count,
                                if is_ru { "авиа" } else { "air" },
                                sum.friendly_ground_count,
                                if is_ru { "наз." } else { "gnd" },
                                sum.friendly_airfield_count,
                                snap.squadmate_dots.len(),
                                if is_ru { "отр." } else { "sqd" },
                            ),
                            COLOR_FRIENDLY,
                        );
                        let oob = if sum.has_out_of_bounds_spawns {
                            if is_ru {
                                " · авиаспавн вне [0..1]"
                            } else {
                                " · OOB air spawns"
                            }
                        } else {
                            ""
                        };
                        kv_row(
                            ui,
                            if is_ru {
                                "Цели и спавны"
                            } else {
                                "Targets & Spawns"
                            },
                            &format!(
                                "{} {} · {} {} · {} POI · {} {}{oob}",
                                sum.bombing_point_count,
                                if is_ru { "баз" } else { "bases" },
                                sum.defending_point_count,
                                if is_ru { "обор." } else { "def" },
                                sum.poi_count,
                                sum.friendly_spawn_count,
                                if is_ru { "спавн." } else { "spawns" },
                            ),
                            COLOR_TEXT,
                        );
                    });
            });

            // Capture Zones continuous RGB progress bars + distance & bearing
            if !snap.capture_zones.is_empty() {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(10.0, 4.0);
                    for (idx, z) in snap.capture_zones.iter().enumerate() {
                        let lbl = z.label.clone().unwrap_or_else(|| {
                            format!("{}", (b'A' + u8::try_from(idx).unwrap_or(0)) as char)
                        });
                        let side_col = match z.side {
                            CaptureZoneSide::Friendly => COLOR_FRIENDLY,
                            CaptureZoneSide::Enemy => COLOR_ENEMY,
                            CaptureZoneSide::Unknown => match z.capturing_side {
                                CaptureZoneSide::Friendly => COLOR_FRIENDLY,
                                CaptureZoneSide::Enemy => COLOR_ENEMY,
                                CaptureZoneSide::Unknown => COLOR_MUTED,
                            },
                        };
                        let pct = (z.capture_progress * 100.0).round();
                        let state_tag = if z.blink >= 2 {
                            if is_ru { "спор" } else { "contested" }
                        } else if z.blink == 1 {
                            if is_ru { "захват" } else { "capturing" }
                        } else {
                            ""
                        };
                        let nav_tag = match (z.distance_m, z.bearing_deg) {
                            (Some(d), Some(b)) if d >= 1000.0 => {
                                format!(
                                    " · {:.1}km {}",
                                    d / 1000.0,
                                    lang.format_compass(f32::from(b))
                                )
                            }
                            (Some(d), Some(b)) => {
                                format!(" · {d:.0}m {}", lang.format_compass(f32::from(b)))
                            }
                            _ => String::new(),
                        };
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(super::theme::rt_accent(format!("[{lbl}]"), 11.5, side_col));
                            paint_micro_gauge(ui, 56.0, 5.0, z.capture_progress, side_col);
                            ui.label(super::theme::rt_mono(
                                if state_tag.is_empty() {
                                    format!("{pct:.0}%{nav_tag}")
                                } else {
                                    format!("{pct:.0}% {state_tag}{nav_tag}")
                                },
                                10.5,
                                side_col,
                            ));
                        });
                    }
                });
            }

            ui.add_space(4.0);
            ui.label(super::theme::rt_micro(
                if is_ru {
                    "Честная игра: координаты вражеской техники из /map_obj.json намеренно не отображаются."
                } else {
                    "Fair-play rule: live enemy unit positions from /map_obj.json are strictly excluded."
                },
                10.0,
                COLOR_DIM,
            ));
        },
    );
}

fn render_mission_card(ui: &mut egui::Ui, snap: &AppSnapshot, is_ru: bool) {
    let has_mission = snap.mission_summary.is_some() || snap.mission_objective.is_some();
    let (st_lbl, st_col) = match snap
        .mission_summary
        .as_ref()
        .map(|m| m.status.to_ascii_lowercase())
        .as_deref()
    {
        Some("success") => (if is_ru { "ПОБЕДА" } else { "SUCCESS" }, COLOR_OK),
        Some("fail") => (if is_ru { "ПОРАЖЕНИЕ" } else { "FAIL" }, COLOR_DANGER),
        Some(_) => (if is_ru { "ИДЁТ БОЙ" } else { "RUNNING" }, COLOR_ACCENT),
        None => (
            if is_ru {
                "НЕТ МИССИИ"
            } else {
                "NO MISSION"
            },
            COLOR_DIM,
        ),
    };

    card_frame(
        ui,
        if is_ru {
            "Статус и задачи миссии"
        } else {
            "Mission Status & Objectives"
        },
        "GET /mission.json",
        st_lbl,
        st_col,
        |ui| {
            if !has_mission {
                ui.label(super::theme::rt_micro(
                    if is_ru {
                        "Задачи миссии появятся автоматически после входа в бой."
                    } else {
                        "Mission status and primary/secondary objectives appear automatically in battle."
                    },
                    11.0,
                    COLOR_MUTED,
                ));
                return;
            }
            if let Some(ms) = &snap.mission_summary
                && !ms.objectives.is_empty()
            {
                let done_n = ms
                    .objectives
                    .iter()
                    .filter(|o| {
                        matches!(
                            o.status.to_ascii_lowercase().as_str(),
                            "completed" | "success"
                        )
                    })
                    .count();
                ui.label(super::theme::rt_micro(
                    if is_ru {
                        format!("Выполнено: {done_n} из {}", ms.objectives.len())
                    } else {
                        format!("Completed: {done_n} / {}", ms.objectives.len())
                    },
                    10.5,
                    COLOR_LABEL,
                ));
                for obj in &ms.objectives {
                    let (icon, col, st_txt) = match obj.status.to_ascii_lowercase().as_str() {
                        "completed" | "success" => {
                            ("✓", COLOR_OK, if is_ru { "выполнено" } else { "done" })
                        }
                        "failed" | "fail" => (
                            "✕",
                            COLOR_DANGER,
                            if is_ru {
                                "провалено"
                            } else {
                                "failed"
                            },
                        ),
                        _ => (
                            if obj.primary { "★" } else { "•" },
                            if obj.primary {
                                COLOR_TEXT_BRIGHT
                            } else {
                                COLOR_TEXT
                            },
                            if obj.primary {
                                if is_ru { "основная" } else { "primary" }
                            } else if is_ru {
                                "доп."
                            } else {
                                "secondary"
                            },
                        ),
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(super::theme::rt_accent(icon, 12.0, col));
                        paint_hud_micro_pill(ui, st_txt, col, 0.9);
                        ui.add(
                            egui::Label::new(super::theme::rt_body(&obj.text, 12.0, col)).wrap(),
                        );
                    });
                }
            } else if let Some(obj) = &snap.mission_objective {
                ui.add(
                    egui::Label::new(super::theme::rt_body(
                        format!("★ {obj}"),
                        12.0,
                        COLOR_TEXT_BRIGHT,
                    ))
                    .wrap(),
                );
            }
        },
    );
}

#[allow(clippy::too_many_lines)]
fn render_hudmsg_card(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    state: &mut LocalApiPanelState,
    is_ru: bool,
) {
    let st = &snap.battle_feed_stats;
    let total = snap.recent_hud_events.len() + snap.recent_hud_damage.len();
    card_frame(
        ui,
        if is_ru {
            "Лента HUD-событий: статистика боя, сигналы техники и лог"
        } else {
            "HUD Messages: Battle Feed Stats, Vehicle Alerts & Combat Log"
        },
        "GET /hudmsg?lastEvt&lastDmg",
        &format!("{total}"),
        if total > 0 { COLOR_OK } else { COLOR_DIM },
        |ui| {
            // Cumulative live battle feed statistics pills
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 3.0);
                paint_hud_micro_pill(
                    ui,
                    &format!("{} {}", if is_ru { "Фраги:" } else { "Kills:" }, st.kills),
                    if st.kills > 0 {
                        COLOR_TEXT_BRIGHT
                    } else {
                        COLOR_DIM
                    },
                    0.92,
                );
                paint_hud_micro_pill(
                    ui,
                    &format!("{} {}", if is_ru { "Криты:" } else { "Crits:" }, st.crits),
                    if st.crits > 0 { COLOR_GOLD } else { COLOR_DIM },
                    0.92,
                );
                paint_hud_micro_pill(
                    ui,
                    &format!("{} {}", if is_ru { "Поджоги:" } else { "Fires:" }, st.fires),
                    if st.fires > 0 { COLOR_WARN } else { COLOR_DIM },
                    0.92,
                );
                paint_hud_micro_pill(
                    ui,
                    &format!(
                        "{} {}",
                        if is_ru { "Награды:" } else { "Awards:" },
                        st.awards
                    ),
                    if st.awards > 0 {
                        COLOR_ACCENT
                    } else {
                        COLOR_DIM
                    },
                    0.92,
                );
                paint_hud_micro_pill(
                    ui,
                    &format!(
                        "{} {}",
                        if is_ru { "Сигналы:" } else { "Alerts:" },
                        st.vehicle_alerts
                    ),
                    if st.vehicle_alerts > 0 {
                        COLOR_DANGER
                    } else {
                        COLOR_DIM
                    },
                    0.92,
                );
                if st.crashes > 0 || st.disconnects > 0 {
                    paint_hud_micro_pill(
                        ui,
                        &format!(
                            "{} {} · {} {}",
                            if is_ru { "Круш:" } else { "Crash:" },
                            st.crashes,
                            if is_ru { "Вых:" } else { "Disc:" },
                            st.disconnects,
                        ),
                        COLOR_MUTED,
                        0.88,
                    );
                }
            });
            ui.add_space(4.0);

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                for (f, en, ru) in [
                    (LocalFeedFilter::All, "All", "Все события"),
                    (LocalFeedFilter::KillsOnly, "Kills", "Только фраги"),
                    (
                        LocalFeedFilter::CritsAndFires,
                        "Crits & Fires",
                        "Криты и пожары",
                    ),
                    (LocalFeedFilter::AwardsOnly, "Awards", "Награды (разведка)"),
                ] {
                    let mut active = state.feed_filter == f;
                    if wt_toggle_chip(ui, &mut active, if is_ru { ru } else { en }) {
                        state.feed_filter = f;
                    }
                }
            });
            ui.add_space(4.0);

            ui.columns(2, |cols| {
                cols[0].label(super::theme::rt_accent(
                    if is_ru {
                        "Личные сигналы техники (events[])"
                    } else {
                        "Personal Vehicle Alerts (events[])"
                    },
                    11.0,
                    COLOR_WARN,
                ));
                if snap.recent_hud_events.is_empty() {
                    cols[0].add(
                        egui::Label::new(super::theme::rt_micro(
                            if is_ru {
                                "Пусто. В events[] клиент направляет только HUD_MSG_EVENT (9): перегрев, утечка масла/воды, перегрузка крыла, пожар."
                            } else {
                                "Empty. events[] only carries HUD_MSG_EVENT (9): engine overheat, oil/water leak, wing overload, fire."
                            },
                            10.5,
                            COLOR_MUTED,
                        ))
                        .wrap(),
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("local_api_hud_events")
                        .max_height(150.0)
                        .show(&mut cols[0], |ui| {
                            for ev in snap.recent_hud_events.iter().rev() {
                                let ts = ev.time_sec.map_or_else(String::new, |s| {
                                    format!("[{}] ", format_duration_mmss(s))
                                });
                                ui.add(
                                    egui::Label::new(super::theme::rt_body(
                                        format!("! {ts}{}", ev.msg),
                                        11.5,
                                        COLOR_WARN,
                                    ))
                                    .wrap(),
                                );
                            }
                        });
                }

                cols[1].label(super::theme::rt_accent(
                    if is_ru {
                        "Боевой лог: фраги, криты, награды (damage[])"
                    } else {
                        "Combat Log: Kills, Crits & Awards (damage[])"
                    },
                    11.0,
                    COLOR_ACCENT,
                ));
                let filtered: Vec<_> = snap
                    .recent_hud_damage
                    .iter()
                    .rev()
                    .filter(|m| {
                        let kind = classify_hud_message(m);
                        match state.feed_filter {
                            LocalFeedFilter::All => true,
                            LocalFeedFilter::KillsOnly => kind == HudMsgKind::Kill,
                            LocalFeedFilter::CritsAndFires => {
                                matches!(kind, HudMsgKind::Crit | HudMsgKind::Fire)
                            }
                            LocalFeedFilter::AwardsOnly => kind == HudMsgKind::Award,
                        }
                    })
                    .collect();
                if filtered.is_empty() {
                    cols[1].label(super::theme::rt_micro(
                        if is_ru {
                            "Нет записей для выбранного фильтра."
                        } else {
                            "No combat feed entries match this filter."
                        },
                        10.5,
                        COLOR_MUTED,
                    ));
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("local_api_hud_damage")
                        .max_height(150.0)
                        .show(&mut cols[1], |ui| {
                            for entry in filtered {
                                let kind = classify_hud_message(entry);
                                let (badge, col) = match kind {
                                    HudMsgKind::Kill => (
                                        "KILL",
                                        if entry.enemy {
                                            COLOR_ENEMY
                                        } else {
                                            COLOR_TEXT_BRIGHT
                                        },
                                    ),
                                    HudMsgKind::Fire => ("FIRE", COLOR_WARN),
                                    HudMsgKind::Crit => ("CRIT", COLOR_GOLD),
                                    HudMsgKind::Award => ("AWARD", COLOR_ACCENT),
                                    HudMsgKind::Crash => ("CRASH", COLOR_MUTED),
                                    HudMsgKind::Disconnect => ("DISC", COLOR_DIM),
                                    _ => ("INFO", COLOR_TEXT),
                                };
                                let ts = entry.time_sec.map_or_else(String::new, |s| {
                                    format!("[{}] ", format_duration_mmss(s))
                                });
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    paint_hud_micro_pill(ui, badge, col, 0.92);
                                    ui.add(
                                        egui::Label::new(super::theme::rt_body(
                                            format!("{ts}{}", entry.msg),
                                            11.0,
                                            col,
                                        ))
                                        .wrap(),
                                    );
                                });
                            }
                        });
                }
            });
        },
    );
}

fn render_gamechat_card(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    state: &mut LocalApiPanelState,
    is_ru: bool,
) {
    let count = snap.recent_chat_messages.len();
    let st = &snap.battle_feed_stats;
    card_frame(
        ui,
        if is_ru {
            "Внутриигровой чат (строго локально)"
        } else {
            "In-Battle Chat (Strictly Local)"
        },
        "GET /gamechat?lastId",
        &format!(
            "{count} (A:{} T:{} S:{})",
            st.chat_all, st.chat_team, st.chat_squad
        ),
        if count > 0 { COLOR_OK } else { COLOR_DIM },
        |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                for (f, en, ru) in [
                    (LocalChatFilter::All, "All", "Все каналы"),
                    (
                        LocalChatFilter::TeamAndSquad,
                        "Team & Squad",
                        "Команда и отряд",
                    ),
                    (LocalChatFilter::SquadOnly, "Squad Only", "Только отряд"),
                ] {
                    let mut active = state.chat_filter == f;
                    if wt_toggle_chip(ui, &mut active, if is_ru { ru } else { en }) {
                        state.chat_filter = f;
                    }
                }
            });
            ui.add_space(4.0);
            let msgs: Vec<_> = snap
                .recent_chat_messages
                .iter()
                .rev()
                .filter(|m| match state.chat_filter {
                    LocalChatFilter::All => true,
                    LocalChatFilter::TeamAndSquad => {
                        matches!(m.channel(), GameChatChannel::Team | GameChatChannel::Squad)
                    }
                    LocalChatFilter::SquadOnly => m.channel() == GameChatChannel::Squad,
                })
                .collect();
            if msgs.is_empty() {
                ui.label(super::theme::rt_micro(
                    if is_ru {
                        "Сообщений в чате пока нет. Текст чата никогда не покидает ваш ПК."
                    } else {
                        "No battle chat messages yet. Chat message bodies stay strictly on localhost."
                    },
                    11.0,
                    COLOR_MUTED,
                ));
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("local_api_gamechat_scroll")
                    .max_height(140.0)
                    .show(ui, |ui| {
                        for msg in msgs {
                            let (tag, col) = match msg.channel() {
                                GameChatChannel::Squad => {
                                    (if is_ru { "ОТРЯД" } else { "SQUAD" }, COLOR_SQUAD)
                                }
                                GameChatChannel::Team => {
                                    (if is_ru { "КОМАНДА" } else { "TEAM" }, COLOR_FRIENDLY)
                                }
                                GameChatChannel::All => {
                                    (if is_ru { "ВСЕМ" } else { "ALL" }, COLOR_TEXT)
                                }
                                GameChatChannel::Other => ("CHAT", COLOR_MUTED),
                            };
                            let sender_col = if msg.enemy { COLOR_ENEMY } else { col };
                            let ts = msg.time_sec.map_or_else(String::new, |s| {
                                format!("[{}] ", format_duration_mmss(s))
                            });
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                paint_hud_micro_pill(ui, tag, col, 0.92);
                                ui.label(super::theme::rt_accent(
                                    format!("{ts}{}:", msg.raw_sender),
                                    11.5,
                                    sender_col,
                                ));
                                ui.add(
                                    egui::Label::new(super::theme::rt_body(
                                        &msg.msg,
                                        11.5,
                                        COLOR_TEXT_BRIGHT,
                                    ))
                                    .wrap(),
                                );
                            });
                        }
                    });
            }
        },
    );
}

#[allow(clippy::too_many_lines)]
fn render_replay_and_loc_card(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    state: &mut LocalApiPanelState,
    actions: &mut Vec<UiAction>,
    is_ru: bool,
) {
    card_frame(
        ui,
        if is_ru {
            "Повторы, UID-оракул и словарь клиента (/loc)"
        } else {
            "Replay Engine, UID Oracle & Client Localization (/loc)"
        },
        "GET /replay/status · /replay/start · /loc/<key>",
        if snap.replay_status.is_some() || snap.local_api_health.loc_ok {
            if is_ru { "ДОСТУПЕН" } else { "READY" }
        } else if is_ru {
            "ОЖИДАНИЕ"
        } else {
            "IDLE"
        },
        if snap.replay_status.is_some() {
            COLOR_OK
        } else {
            COLOR_DIM
        },
        |ui| {
            ui.columns(2, |cols| {
                cols[0].label(super::theme::rt_accent(
                    if is_ru {
                        "Статус повторов и UID-оракул (/replay/*)"
                    } else {
                        "Replay Status & UID Oracle (/replay/*)"
                    },
                    11.5,
                    COLOR_GOLD,
                ));
                egui::Grid::new("local_api_replay_grid")
                    .num_columns(2)
                    .spacing([8.0, 3.0])
                    .show(&mut cols[0], |ui| {
                        if let Some(rs) = &snap.replay_status {
                            kv_row(
                                ui,
                                if is_ru { "Статус" } else { "Status" },
                                &rs.status,
                                if rs.replay_active {
                                    COLOR_GOLD
                                } else {
                                    COLOR_OK
                                },
                            );
                            kv_row(
                                ui,
                                if is_ru { "Версия протокола" } else { "Protocol Version" },
                                &rs.version.map_or_else(|| "-".to_owned(), |v| v.to_string()),
                                COLOR_ACCENT,
                            );
                            kv_row(
                                ui,
                                if is_ru { "Идёт повтор" } else { "Replay Playing" },
                                if rs.replay_active {
                                    if is_ru { "Да" } else { "Yes" }
                                } else if is_ru {
                                    "Нет"
                                } else {
                                    "No"
                                },
                                if rs.replay_active {
                                    COLOR_GOLD
                                } else {
                                    COLOR_MUTED
                                },
                            );
                        } else {
                            kv_row(
                                ui,
                                if is_ru { "Статус" } else { "Status" },
                                if is_ru { "не опрошен" } else { "not queried yet" },
                                COLOR_MUTED,
                            );
                        }
                        let (uid_lbl, uid_col) = if snap.wt_identity_unknown_live {
                            (
                                if is_ru {
                                    "Неизвестный аккаунт (403 invalid user)".to_owned()
                                } else {
                                    "Unknown alt account (403 invalid user)".to_owned()
                                },
                                COLOR_WARN,
                            )
                        } else if let Some(id) = &snap.local_wt_identity {
                            (
                                format!(
                                    "UID {} · {}{}",
                                    id.wt_user_id,
                                    identity_source_label(id.source, is_ru),
                                    if id.verified_live {
                                        if is_ru { " · подтверждён" } else { " · live verified" }
                                    } else {
                                        ""
                                    }
                                ),
                                if id.verified_live { COLOR_OK } else { COLOR_TEXT },
                            )
                        } else {
                            (
                                if is_ru {
                                    "не подтверждён".to_owned()
                                } else {
                                    "unverified".to_owned()
                                },
                                COLOR_MUTED,
                            )
                        };
                        kv_row_tip(
                            ui,
                            if is_ru { "UID-оракул" } else { "UID Oracle" },
                            &uid_lbl,
                            uid_col,
                            Some(if is_ru {
                                "GET /replay/start?uid=<UID>&position=99999 проверяет активный аккаунт без запуска повтора (400 = совпадение, 403 = другой аккаунт, 503 = клиент в бою)."
                            } else {
                                "GET /replay/start?uid=<UID>&position=99999 verifies active userId with zero side effects (400 = match, 403 = mismatch, 503 = busy in battle)."
                            }),
                        );
                    });
                cols[0].add_space(4.0);
                if wt_small_button(
                    &mut cols[0],
                    if is_ru {
                        "Проверить /replay/status"
                    } else {
                        "Check /replay/status"
                    },
                    WtButtonTone::Standard,
                )
                .clicked()
                {
                    actions.push(UiAction::RefreshLocalReplayStatus);
                }

                // /loc/<key> lookup section
                cols[1].label(super::theme::rt_accent(
                    if is_ru {
                        "Словарь клиента (/loc/<key>?fmt=text|js)"
                    } else {
                        "Client Localization (/loc/<key>?fmt=text|js)"
                    },
                    11.5,
                    COLOR_ACCENT,
                ));
                if let Some(lbl) = &snap.local_api_health.client_loc_primary_label {
                    cols[1].label(super::theme::rt_micro(
                        format!("map/primary_objectives -> {lbl}"),
                        10.5,
                        COLOR_OK,
                    ));
                }
                if let Some(vname) = &snap.telemetry.localized_vehicle_name {
                    cols[1].label(super::theme::rt_micro(
                        format!(
                            "{} -> {vname}",
                            if is_ru {
                                "Текущая техника (/loc)"
                            } else {
                                "Active vehicle (/loc)"
                            }
                        ),
                        10.5,
                        COLOR_GOLD,
                    ));
                }
                cols[1].add_space(4.0);
                cols[1].horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    wt_text_input(
                        ui,
                        &mut state.loc_key_input,
                        "map/primary_objectives",
                        175.0,
                    );
                    wt_toggle_chip(ui, &mut state.loc_fmt_js, "fmt=js");
                    if wt_small_button(
                        ui,
                        if is_ru { "Найти" } else { "Lookup" },
                        WtButtonTone::PrimaryBlue,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::QueryLocalLoc {
                            key: state.loc_key_input.clone(),
                            fmt_js: state.loc_fmt_js,
                        });
                    }
                });
                cols[1].horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
                    for (lbl, key) in [
                        ("primary_obj", "map/primary_objectives"),
                        ("secondary_obj", "map/secondary_objectives"),
                    ] {
                        if wt_small_button(ui, lbl, WtButtonTone::Standard).clicked() {
                            key.clone_into(&mut state.loc_key_input);
                            actions.push(UiAction::QueryLocalLoc {
                                key: state.loc_key_input.clone(),
                                fmt_js: state.loc_fmt_js,
                            });
                        }
                    }
                    if let Some(uid) = snap.telemetry.raw_unit_id() {
                        for suffix in ["_short", "_shop", "_0"] {
                            let k = format!("{uid}{suffix}");
                            if wt_small_button(ui, &k, WtButtonTone::Standard).clicked() {
                                state.loc_key_input.clone_from(&k);
                                actions.push(UiAction::QueryLocalLoc {
                                    key: k,
                                    fmt_js: state.loc_fmt_js,
                                });
                            }
                        }
                    }
                });
                if let Some(res) = &snap.last_loc_lookup {
                    cols[1].add_space(3.0);
                    if let Some(val) = &res.value {
                        cols[1].add(
                            egui::Label::new(super::theme::rt_mono(
                                format!("{} => {val}", res.key),
                                11.0,
                                COLOR_OK,
                            ))
                            .wrap(),
                        );
                    } else if let Some(err) = &res.error {
                        cols[1].add(
                            egui::Label::new(super::theme::rt_micro(
                                format!("{} => {err}", res.key),
                                10.5,
                                COLOR_DANGER,
                            ))
                            .wrap(),
                        );
                    } else {
                        cols[1].label(super::theme::rt_micro(
                            format!(
                                "{} => {}",
                                res.key,
                                if is_ru { "ключ не найден" } else { "not found" }
                            ),
                            10.5,
                            COLOR_MUTED,
                        ));
                    }
                }
            });
        },
    );
}

fn render_logs_card(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    actions: &mut Vec<UiAction>,
    is_ru: bool,
) {
    card_frame(
        ui,
        if is_ru {
            "Анализ защищённости (/weblog) и локальный DM-лог (/dm_log)"
        } else {
            "Protection Analysis (/weblog) & Local DM Log (/dm_log)"
        },
        "WebUIDM",
        &format!(
            "web:{} · dm:{}",
            snap.weblog.total_seen, snap.dm_log.total_seen
        ),
        if !snap.weblog.entries.is_empty() || snap.dm_log.enabled {
            COLOR_OK
        } else {
            COLOR_MUTED
        },
        |ui| {
            ui.columns(2, |cols| {
                cols[0].horizontal(|ui| {
                    ui.label(super::theme::rt_accent(
                        if is_ru {
                            "Анализ защищённости (/weblog)"
                        } else {
                            "Protection Analysis (/weblog)"
                        },
                        11.5,
                        COLOR_ACCENT,
                    ));
                    if wt_small_button(
                        ui,
                        if is_ru { "Обновить" } else { "Refresh" },
                        WtButtonTone::Standard,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::RefreshLocalWebLog);
                    }
                    if wt_small_button(
                        ui,
                        if is_ru { "Очистить" } else { "Clear" },
                        WtButtonTone::Standard,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ClearLocalWebLog);
                    }
                });
                if snap.weblog.entries.is_empty() {
                    cols[0].add(
                        egui::Label::new(super::theme::rt_micro(
                            if is_ru {
                                "Сделайте выстрел в ангарном «Анализе защищённости» — сюда автоматически попадут расчёты пробития брони (dm: hangar shot ...) и daScript weblog_print."
                            } else {
                                "Fire a test shot in Hangar Protection Analysis — detailed armor penetration diagnostics (dm: hangar shot ...) and daScript weblog_print entries appear here."
                            },
                            10.5,
                            COLOR_MUTED,
                        ))
                        .wrap(),
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("local_api_weblog_scroll")
                        .max_height(130.0)
                        .show(&mut cols[0], |ui| {
                            for entry in snap.weblog.entries.iter().rev() {
                                let clean = entry
                                    .msg
                                    .strip_prefix("dm: hangar shot ")
                                    .unwrap_or(&entry.msg);
                                ui.add(
                                    egui::Label::new(super::theme::rt_mono(
                                        format!("• {clean}"),
                                        10.5,
                                        COLOR_TEXT_BRIGHT,
                                    ))
                                    .wrap(),
                                );
                            }
                        });
                }

                cols[1].horizontal(|ui| {
                    ui.label(super::theme::rt_accent(
                        if is_ru {
                            "Локальный DM-лог (/dm_log)"
                        } else {
                            "Local Damage Log (/dm_log)"
                        },
                        11.5,
                        COLOR_WARN,
                    ));
                    if wt_small_button(
                        ui,
                        if is_ru { "Обновить" } else { "Refresh" },
                        WtButtonTone::Standard,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::RefreshLocalDmLog);
                    }
                    if wt_small_button(
                        ui,
                        if is_ru { "Очистить" } else { "Clear" },
                        WtButtonTone::Standard,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::ClearLocalDmLog);
                    }
                });
                if !snap.dm_log.enabled && snap.dm_log.entries.is_empty() {
                    cols[1].add(
                        egui::Label::new(super::theme::rt_micro(
                            if is_ru {
                                "Отключён (клиент вернул {\"clear\": true}). Для активации в пробном выезде/повторе добавьте debug { enableDamageLog:b=yes } в config.blk. В онлайн-РБ повреждения модулей приходят через /indicators."
                            } else {
                                "Inactive (client returned {\"clear\": true}). Add debug { enableDamageLog:b=yes } to config.blk for Test Drive/SP/Replay logs. Live online RB damage is displayed via /indicators above."
                            },
                            10.5,
                            COLOR_MUTED,
                        ))
                        .wrap(),
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("local_api_dmlog_scroll")
                        .max_height(130.0)
                        .show(&mut cols[1], |ui| {
                            for entry in snap.dm_log.entries.iter().rev() {
                                let ts = entry.time_sec.map_or_else(String::new, |s| {
                                    format!("[{}] ", format_duration_mmss(s))
                                });
                                ui.add(
                                    egui::Label::new(super::theme::rt_mono(
                                        format!("{ts}{}", entry.msg),
                                        10.5,
                                        COLOR_TEXT,
                                    ))
                                    .wrap(),
                                );
                            }
                        });
                }
            });
        },
    );
}

#[allow(clippy::too_many_lines)]
fn render_fm_and_rpc_card(
    ui: &mut egui::Ui,
    snap: &AppSnapshot,
    state: &mut LocalApiPanelState,
    actions: &mut Vec<UiAction>,
    is_ru: bool,
) {
    let fm_active = snap.local_api_health.fm_commands_ok || snap.local_api_health.fm_log_ok;
    card_frame(
        ui,
        if is_ru {
            "Стенд ФМ (/editor/fm_*) и Squirrel RPC (POST /rpc)"
        } else {
            "Flight-Model Bench (/editor/fm_*) & Squirrel RPC (POST /rpc)"
        },
        "WebUIFM · WebUIRPC",
        if fm_active || snap.local_api_health.rpc_ok {
            if is_ru { "ДОСТУПЕН" } else { "READY" }
        } else if is_ru {
            "ПО ЗАПРОСУ"
        } else {
            "ON DEMAND"
        },
        if fm_active || snap.local_api_health.rpc_ok {
            COLOR_OK
        } else {
            COLOR_MUTED
        },
        |ui| {
            ui.columns(2, |cols| {
                cols[0].horizontal_wrapped(|ui| {
                    ui.label(super::theme::rt_accent(
                        if is_ru {
                            "Стенд ФМ (/editor/fm_*)"
                        } else {
                            "FM Bench (/editor/fm_*)"
                        },
                        11.5,
                        COLOR_GOLD,
                    ));
                    if wt_small_button(
                        ui,
                        if is_ru { "Свойства" } else { "Properties" },
                        WtButtonTone::Standard,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::RefreshLocalFmProperties);
                    }
                    if wt_small_button(
                        ui,
                        if is_ru { "FM-логи" } else { "FM Logs" },
                        WtButtonTone::Standard,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::RefreshLocalFmLog);
                    }
                    wt_toggle_chip(
                        ui,
                        &mut state.show_fm_routes,
                        if is_ru { "7 маршрутов" } else { "7 Routes" },
                    );
                });
                if let Some(fm) = &snap.fm_properties
                    && fm.available
                {
                    egui::Grid::new("local_api_fm_grid")
                        .num_columns(2)
                        .spacing([8.0, 3.0])
                        .show(&mut cols[0], |ui| {
                            if let Some(ft) = &fm.fm_type {
                                kv_row(ui, "FM Type", ft, COLOR_TEXT_BRIGHT);
                            }
                            if let Some(ff) = &fm.fm_file {
                                kv_row(ui, "FM File", ff, COLOR_MUTED);
                            }
                            if let Some(m) = fm.mass_no_fuel_kg {
                                kv_row(
                                    ui,
                                    if is_ru { "Пустая масса" } else { "Empty Mass" },
                                    &format!("{m:.0} kg"),
                                    COLOR_TEXT,
                                );
                            }
                            if let Some(m) = fm.mass_max_fuel_kg {
                                kv_row(
                                    ui,
                                    if is_ru { "Макс. топливо" } else { "Max Fuel" },
                                    &format!("{m:.0} kg"),
                                    COLOR_TEXT,
                                );
                            }
                            if let Some(m) = snap.telemetry.live_mass_kg.or(fm.mass_total_kg) {
                                kv_row(
                                    ui,
                                    if is_ru { "Текущая масса" } else { "Live Total Mass" },
                                    &format!("{m:.0} kg"),
                                    COLOR_ACCENT,
                                );
                            }
                            if let Some(twr) = snap.telemetry.twr {
                                kv_row(
                                    ui,
                                    if is_ru {
                                        "Тяговооруж. (TWR)"
                                    } else {
                                        "Thrust/Weight (TWR)"
                                    },
                                    &format!("{twr:.2}"),
                                    COLOR_OK,
                                );
                            }
                            if let Some(hpt) = snap.telemetry.hp_per_ton {
                                kv_row(
                                    ui,
                                    if is_ru { "Уд. мощность" } else { "Power/Weight" },
                                    &format!("{hpt:.0} hp/t"),
                                    COLOR_OK,
                                );
                            }
                        });
                } else {
                    cols[0].add(
                        egui::Label::new(super::theme::rt_micro(
                            if is_ru {
                                "Доступно в Пробном вылете с debug { enableFMCommands:b=yes; enableFMEditor:b=yes } в config.blk (в онлайн-боях 403/404). Даёт точную пустую/текущую массу и живой расчёт TWR и л.с./т."
                            } else {
                                "Available in Test Flight with debug { enableFMCommands:b=yes; enableFMEditor:b=yes } in config.blk (403/404 online). Provides dry/live mass for continuous TWR and hp/t."
                            },
                            10.5,
                            COLOR_MUTED,
                        ))
                        .wrap(),
                    );
                }
                if !snap.fm_log.entries.is_empty() {
                    cols[0].add_space(4.0);
                    egui::ScrollArea::vertical()
                        .id_salt("local_api_fmlog_scroll")
                        .max_height(80.0)
                        .show(&mut cols[0], |ui| {
                            for entry in snap.fm_log.entries.iter().rev() {
                                ui.add(
                                    egui::Label::new(super::theme::rt_mono(
                                        &entry.msg,
                                        10.0,
                                        COLOR_TEXT,
                                    ))
                                    .wrap(),
                                );
                            }
                        });
                }

                // Squirrel WebRPC (`POST /rpc`)
                cols[1].label(super::theme::rt_accent(
                    if is_ru {
                        "Squirrel WebRPC (POST /rpc · 19 обработчиков)"
                    } else {
                        "Squirrel WebRPC (POST /rpc · 19 handlers)"
                    },
                    11.5,
                    COLOR_ACCENT,
                ));
                cols[1].horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    if wt_small_button(
                        ui,
                        if is_ru {
                            "Тест replay_status (чтение)"
                        } else {
                            "Test replay_status (read-only)"
                        },
                        WtButtonTone::PrimaryBlue,
                    )
                    .clicked()
                    {
                        actions.push(UiAction::InvokeLocalRpc {
                            func: "replay_status".to_owned(),
                            params_json: "{}".to_owned(),
                        });
                    }
                    wt_toggle_chip(
                        ui,
                        &mut state.show_rpc_directory,
                        if is_ru { "Список 19 RPC" } else { "19 RPC Catalog" },
                    );
                });
                cols[1].horizontal(|ui| {
                    wt_text_input(
                        ui,
                        &mut state.rpc_unit_input,
                        if is_ru {
                            "unitId для ангара (напр. us_hstv_l)"
                        } else {
                            "unitId to preview (e.g. us_hstv_l)"
                        },
                        195.0,
                    );
                    if wt_small_button(
                        ui,
                        if is_ru { "Просмотр" } else { "Preview" },
                        WtButtonTone::Standard,
                    )
                    .clicked()
                        && !state.rpc_unit_input.trim().is_empty()
                    {
                        let params = serde_json::json!({
                            "unitId": state.rpc_unit_input.trim()
                        });
                        actions.push(UiAction::InvokeLocalRpc {
                            func: "request_view_unit".to_owned(),
                            params_json: params.to_string(),
                        });
                    }
                });
                if let Some(res) = &snap.last_rpc_result {
                    cols[1].add_space(3.0);
                    let col = if res.ok { COLOR_OK } else { COLOR_DANGER };
                    cols[1].add(
                        egui::Label::new(super::theme::rt_mono(
                            format!("{} [HTTP {}] -> {}", res.func, res.http_status, res.summary),
                            10.5,
                            col,
                        ))
                        .wrap(),
                    );
                }
            });

            if state.show_fm_routes {
                ui.add_space(6.0);
                wt_divider(ui);
                egui::Grid::new("local_api_fm_routes_grid")
                    .num_columns(3)
                    .spacing([10.0, 2.0])
                    .show(ui, |ui| {
                        for &(route, flag, desc_en, desc_ru) in LOCAL_FM_EDITOR_ROUTES {
                            ui.label(super::theme::rt_mono(route, 10.5, COLOR_TEXT_BRIGHT));
                            paint_hud_micro_pill(ui, flag, COLOR_GOLD, 0.86);
                            ui.add(
                                egui::Label::new(super::theme::rt_micro(
                                    if is_ru { desc_ru } else { desc_en },
                                    10.5,
                                    COLOR_MUTED,
                                ))
                                .wrap(),
                            );
                            ui.end_row();
                        }
                    });
                ui.label(super::theme::rt_micro(
                    if is_ru {
                        "Примечание: WebUIEditor (/editor/view, /editor/mission/*, /editor/unit/*) вырезан в релизных сборках клиента."
                    } else {
                        "Note: WebUIEditor (/editor/view, /editor/mission/*, /editor/unit/*) is compiled out (stub) in release builds."
                    },
                    10.0,
                    COLOR_DIM,
                ));
            }

            if state.show_rpc_directory {
                ui.add_space(6.0);
                wt_divider(ui);
                egui::Grid::new("local_api_rpc_catalog_grid")
                    .num_columns(3)
                    .spacing([10.0, 2.0])
                    .show(ui, |ui| {
                        for &(name, _desc_en, read_only) in LOCAL_WEB_RPC_CATALOG {
                            let (cat_lbl, desc) = rpc_handler_info(name, is_ru);
                            let badge_col = if read_only {
                                COLOR_OK
                            } else if name.starts_with("export") {
                                COLOR_ACCENT
                            } else {
                                COLOR_GOLD
                            };
                            ui.label(super::theme::rt_mono(name, 10.5, COLOR_TEXT_BRIGHT));
                            paint_hud_micro_pill(ui, cat_lbl, badge_col, 0.88);
                            ui.add(
                                egui::Label::new(super::theme::rt_micro(desc, 10.5, COLOR_MUTED))
                                    .wrap(),
                            );
                            ui.end_row();
                        }
                    });
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::atomic_renderer::{
        AtomicHudRuntime, AtomicRenderOptions, render_atomic_profile,
    };
    use crate::ui::hud_studio::build_studio_preview_snapshot;
    use crate::ui::minimap_panel::MiniMapState;
    use crate::ui::telemetry_ctx::StudioPreviewMode;
    use overlay_core::config::ClientConfig;
    use overlay_core::hud_presets::preset_local_api_complete;

    #[test]
    fn renders_local_api_panel_and_complete_8111_hud_template_in_en_and_ru() {
        let ctx = egui::Context::default();
        crate::ui::theme::apply_hud_visuals(&ctx);
        ctx.set_fonts(crate::wt_fonts::default_egui_font_definitions());
        let cfg = ClientConfig::default();
        let profile = preset_local_api_complete();

        for lang in [UiLanguage::En, UiLanguage::Ru] {
            for mode in [
                StudioPreviewMode::Air,
                StudioPreviewMode::Ground,
                StudioPreviewMode::Hangar,
            ] {
                let mut snap = build_studio_preview_snapshot(&AppSnapshot::default(), mode, lang);
                snap.weblog
                    .entries
                    .push(overlay_core::wt8111::LocalLogEntry {
                        id: 1,
                        msg: "dm: hangar shot 3BM60 pen 580mm".to_owned(),
                        time_sec: None,
                    });
                let mut panel_state = LocalApiPanelState {
                    show_rpc_directory: true,
                    show_fm_routes: true,
                    show_raw_state: true,
                    show_raw_indicators: true,
                    ..LocalApiPanelState::default()
                };
                let mut actions = Vec::new();
                let mut minimap = MiniMapState::default();
                let mut runtime = AtomicHudRuntime::default();

                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    ..egui::RawInput::default()
                };
                let _ = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        render_local_api_panel(ui, &snap, lang, &mut panel_state, &mut actions);
                    });
                    let opts = AtomicRenderOptions {
                        studio_mode: true,
                        studio_show_hidden: true,
                        interactive_widgets: false,
                        simulator: None,
                    };
                    let hit = render_atomic_profile(
                        ctx,
                        &profile,
                        &snap,
                        &cfg,
                        &mut minimap,
                        &mut runtime,
                        lang,
                        &opts,
                        &mut actions,
                    );
                    assert!(
                        hit.rects.len() >= 15,
                        "all Local API Complete template widgets should render rects"
                    );
                });
            }
        }
    }
}
