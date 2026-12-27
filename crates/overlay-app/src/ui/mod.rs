//! Shared OS-independent `egui` + `wgpu` renderer supporting both transparent `overlay`
//! HUD mode and dark tabbed `windowed` 2nd-monitor / commander workspace mode.

pub(crate) mod commander_bar;
pub(crate) mod edit_mode;
pub(crate) mod force_bar;
pub(crate) mod hangar_panel;
pub(crate) mod hud_wtrti;
pub(crate) mod minimap_panel;
pub(crate) mod scout_panel;
pub(crate) mod squad_panel;
pub(crate) mod tactical_toast;
pub(crate) mod theme;

use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use egui::{Color32, RichText, ViewportId};
use egui_wgpu::ScreenDescriptor;
use overlay_core::config::{ClientConfig, ConfigStore, HudLayoutPreset, OverlaySection};
use overlay_core::state::AppSnapshot;
use overlay_core::wt8111::HudVehiclePreset;

use crate::platform::InteractiveRect;
use commander_bar::CommanderBarState;
use edit_mode::{SettingsTab, UiAction};
use minimap_panel::MiniMapState;
use theme::{COLOR_ACCENT, COLOR_DANGER, COLOR_MUTED, COLOR_OK, panel_frame, tab_button};

/// Active tab inside the dark `--windowed` companion workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum WorkspaceTab {
    #[default]
    Battle,
    HangarSetup,
    TelemetryLog,
}

/// Preserved UI tab selection (survives live Wayland monitor re-anchoring seamlessly).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct UiTabState {
    pub(crate) settings_tab: SettingsTab,
    pub(crate) workspace_tab: WorkspaceTab,
}

/// Output of one rendered overlay frame (interactive hit rects, clicked UI actions,
/// egui platform output for clipboard/cursor/URL handling, and repaint schedule).
pub(crate) struct FrameResult {
    #[allow(dead_code)]
    pub(crate) interactive_rects: Vec<InteractiveRect>,
    pub(crate) actions: Vec<UiAction>,
    pub(crate) platform_output: egui::PlatformOutput,
    pub(crate) repaint_after: Duration,
    #[allow(dead_code)]
    pub(crate) presented: bool,
}

impl Default for FrameResult {
    fn default() -> Self {
        Self {
            interactive_rects: Vec::new(),
            actions: Vec::new(),
            platform_output: egui::PlatformOutput::default(),
            repaint_after: Duration::MAX,
            presented: false,
        }
    }
}

/// Shared `wgpu` + `egui` renderer bound to a transparent overlay or opaque companion window.
///
/// Field drop order is intentional: `egui_renderer` -> `surface` -> `queue` -> `device`
/// so all GPU resources release cleanly before the underlying display surface is destroyed.
pub(crate) struct OverlayRenderer {
    egui_renderer: egui_wgpu::Renderer,
    surface: wgpu::Surface<'static>,
    queue: wgpu::Queue,
    device: wgpu::Device,
    surface_config: wgpu::SurfaceConfiguration,
    egui_ctx: egui::Context,
    windowed_mode: bool,
    minimap: MiniMapState,
    commander_bar: CommanderBarState,
    tabs: UiTabState,
    pending_reset_layout: bool,
    last_active_layout_preset: Option<HudVehiclePreset>,
    draft_ui_scale: Option<f32>,
    applied_font_generation: u64,
}

impl OverlayRenderer {
    /// Initializes `wgpu` on an existing OS surface (`windowed_mode = false` for transparent
    /// click-through overlay, `true` for dark 2nd-monitor companion workspace).
    pub(crate) fn new(
        instance: &wgpu::Instance,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        initial_ui_scale: f32,
        windowed_mode: bool,
    ) -> Result<Self, String> {
        let adapter = block_on_simple(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .ok_or_else(|| "no compatible GPU adapter found for overlay".to_owned())?;

        let (device, queue) = block_on_simple(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("wtbot-overlay-device"),
                required_features: wgpu::Features::empty(),
                required_limits:
                    wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
            },
            None,
        ))
        .map_err(|err| format!("wgpu request_device failed: {err}"))?;

        let caps = surface.get_capabilities(&adapter);
        let format = egui_wgpu::preferred_framebuffer_format(&caps.formats)
            .map_err(|err| format!("surface reported no supported texture formats: {err}"))?;

        let alpha_mode = if windowed_mode {
            caps.alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto)
        } else if caps
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
        {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else if caps
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::PostMultiplied)
        {
            wgpu::CompositeAlphaMode::PostMultiplied
        } else if caps
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::Inherit)
        {
            wgpu::CompositeAlphaMode::Inherit
        } else {
            let fallback = caps
                .alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto);
            if matches!(fallback, wgpu::CompositeAlphaMode::Opaque) {
                eprintln!(
                    "[overlay] warning: GPU surface reported only Opaque alpha mode (available: {:?}); transparency may require a running compositor or --windowed",
                    caps.alpha_modes
                );
            }
            fallback
        };

        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Fifo) {
            wgpu::PresentMode::Fifo
        } else {
            caps.present_modes
                .first()
                .copied()
                .unwrap_or(wgpu::PresentMode::Fifo)
        };

        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.max(1),
            height: height.max(1),
            present_mode,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &surface_config);

        let egui_ctx = egui::Context::default();
        theme::apply_hud_visuals(&egui_ctx);
        let font_snap = crate::wt_fonts::current_snapshot();
        let applied_font_generation = if let Some(fonts) = &font_snap.fonts {
            egui_ctx.set_fonts(fonts.build_egui_font_definitions());
            font_snap.generation
        } else {
            0
        };
        egui_ctx.set_zoom_factor(initial_ui_scale.clamp(0.75, 2.0));
        let egui_renderer = egui_wgpu::Renderer::new(&device, format, None, 1, false);

        Ok(Self {
            device,
            queue,
            surface,
            surface_config,
            egui_ctx,
            egui_renderer,
            windowed_mode,
            minimap: MiniMapState::new(),
            commander_bar: CommanderBarState::default(),
            tabs: UiTabState::default(),
            pending_reset_layout: false,
            last_active_layout_preset: None,
            draft_ui_scale: None,
            applied_font_generation,
        })
    }

    #[allow(dead_code)]
    pub(crate) fn egui_ctx(&self) -> &egui::Context {
        &self.egui_ctx
    }

    #[allow(dead_code)]
    pub(crate) const fn tabs(&self) -> UiTabState {
        self.tabs
    }

    #[allow(dead_code)]
    pub(crate) fn set_tabs(&mut self, tabs: UiTabState) {
        self.tabs = tabs;
    }

    pub(crate) fn resize(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        if self.surface_config.width == w && self.surface_config.height == h {
            return;
        }
        self.surface_config.width = w;
        self.surface_config.height = h;
        self.surface.configure(&self.device, &self.surface_config);
    }

    /// Renders one frame of the overlay HUD or windowed companion workspace.
    pub(crate) fn render(
        &mut self,
        mut raw_input: egui::RawInput,
        native_pixels_per_point: f32,
        snap: &AppSnapshot,
        config_store: &ConfigStore,
    ) -> Result<FrameResult, String> {
        let font_snap = crate::wt_fonts::current_snapshot();
        if font_snap.generation != self.applied_font_generation
            && let Some(fonts) = &font_snap.fonts
        {
            self.egui_ctx.set_fonts(fonts.build_egui_font_definitions());
            self.applied_font_generation = font_snap.generation;
        }

        let mut result = FrameResult::default();
        let initial_cfg = config_store.load();
        let mut cfg = (*initial_cfg).clone();

        let native_ppp = if native_pixels_per_point.is_finite() {
            native_pixels_per_point.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let ui_scale = cfg.overlay.ui_scale.clamp(0.75, 2.0);
        let effective_ppp = native_ppp * ui_scale;

        raw_input
            .viewports
            .entry(ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(native_ppp);
        #[allow(clippy::cast_precision_loss)]
        {
            raw_input.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(
                    self.surface_config.width as f32 / effective_ppp,
                    self.surface_config.height as f32 / effective_ppp,
                ),
            ));
        }
        self.egui_ctx.set_zoom_factor(ui_scale);

        let should_hide = !self.windowed_mode
            && (snap.capture_hidden
                || !snap.overlay_visible
                || (cfg.overlay.hide_when_unfocused && !snap.edit_mode && !snap.wt_focused));
        let active_preset = if snap.edit_mode {
            snap.edit_layout_preset
        } else if cfg.overlay.per_vehicle_presets && snap.in_battle && snap.telemetry.valid {
            Some(snap.telemetry.hud_preset())
        } else {
            None
        };
        let preset_switched = active_preset != self.last_active_layout_preset;
        self.last_active_layout_preset = active_preset;
        let reset_layout = std::mem::take(&mut self.pending_reset_layout) || preset_switched;
        if !snap.edit_mode {
            self.draft_ui_scale = None;
        }

        let mut draft_scale = self.draft_ui_scale;
        let windowed_mode = self.windowed_mode;
        let minimap = &mut self.minimap;
        let commander_bar = &mut self.commander_bar;
        let tabs = &mut self.tabs;
        let full_output = self.egui_ctx.run(raw_input, |ctx| {
            if should_hide {
                return;
            }
            if windowed_mode {
                render_windowed_workspace(
                    ctx,
                    snap,
                    &mut cfg,
                    tabs,
                    &mut draft_scale,
                    minimap,
                    commander_bar,
                    &mut result,
                );
            } else {
                render_transparent_overlay(
                    ctx,
                    snap,
                    &mut cfg,
                    active_preset,
                    &mut tabs.settings_tab,
                    &mut draft_scale,
                    reset_layout,
                    &mut result,
                );
            }
        });
        self.draft_ui_scale = draft_scale;
        result.platform_output = full_output.platform_output;

        result.actions.retain(|action| match action {
            UiAction::ResetLayout => {
                let defaults = OverlaySection::default();
                if let Some(preset) = active_preset {
                    cfg.overlay.clear_preset(preset);
                } else {
                    cfg.overlay.hud_pos = defaults.hud_pos;
                    cfg.overlay.force_bar_pos = defaults.force_bar_pos;
                    cfg.overlay.scout_pos = defaults.scout_pos;
                    cfg.overlay.squad_pos = defaults.squad_pos;
                    cfg.overlay.toast_pos = defaults.toast_pos;
                    cfg.overlay.hangar_pos = defaults.hangar_pos;
                    cfg.overlay.ui_scale = defaults.ui_scale;
                    cfg.overlay.opacity = defaults.opacity;
                    self.draft_ui_scale = None;
                }
                self.pending_reset_layout = true;
                false
            }
            UiAction::ClearVehicleLayoutPreset(preset) => {
                cfg.overlay.clear_preset(*preset);
                self.pending_reset_layout = true;
                false
            }
            _ => true,
        });

        let changed = ui_config_changed(&initial_cfg, &cfg);
        if changed {
            config_store.update(|live| {
                live.server.url.clone_from(&cfg.server.url);
                live.war_thunder.locale = cfg.war_thunder.locale;
                live.overlay.display_mode = cfg.overlay.display_mode;
                live.overlay.monitor.clone_from(&cfg.overlay.monitor);
                live.overlay.hide_when_unfocused = cfg.overlay.hide_when_unfocused;
                live.overlay.ui_scale = cfg.overlay.ui_scale;
                live.overlay.opacity = cfg.overlay.opacity;
                live.overlay.hud_pos = cfg.overlay.hud_pos;
                live.overlay.force_bar_pos = cfg.overlay.force_bar_pos;
                live.overlay.scout_pos = cfg.overlay.scout_pos;
                live.overlay.squad_pos = cfg.overlay.squad_pos;
                live.overlay.toast_pos = cfg.overlay.toast_pos;
                live.overlay.hangar_pos = cfg.overlay.hangar_pos;
                live.overlay.per_vehicle_presets = cfg.overlay.per_vehicle_presets;
                live.overlay.air_preset.clone_from(&cfg.overlay.air_preset);
                live.overlay
                    .heli_preset
                    .clone_from(&cfg.overlay.heli_preset);
                live.overlay
                    .ground_preset
                    .clone_from(&cfg.overlay.ground_preset);
                live.hud = cfg.hud.clone();
                live.squadron = cfg.squadron.clone();
                live.audio = cfg.audio.clone();
                live.capture.auto_capture_tab = cfg.capture.auto_capture_tab;
                live.capture.tab_hold_ms = cfg.capture.tab_hold_ms;
                live.capture.wayland_evdev_tab = cfg.capture.wayland_evdev_tab;
                live.startup.auto_close_with_game = cfg.startup.auto_close_with_game;
                live.updater.check_on_startup = cfg.updater.check_on_startup;
                live.updater.check_interval_minutes = cfg.updater.check_interval_minutes;
                live.updater.auto_apply_in_hangar = cfg.updater.auto_apply_in_hangar;
            });
        }

        if self.pending_reset_layout {
            result.repaint_after = Duration::ZERO;
        } else if let Some(vp) = full_output.viewport_output.get(&ViewportId::ROOT) {
            result.repaint_after = vp.repaint_delay;
        }

        let clipped = self
            .egui_ctx
            .tessellate(full_output.shapes, full_output.pixels_per_point);

        let frame = match self.surface.get_current_texture() {
            Ok(tex) => tex,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.device, &self.surface_config);
                match self.surface.get_current_texture() {
                    Ok(tex) => tex,
                    Err(
                        wgpu::SurfaceError::Lost
                        | wgpu::SurfaceError::Outdated
                        | wgpu::SurfaceError::Timeout,
                    ) => {
                        result.repaint_after = Duration::ZERO;
                        return Ok(result);
                    }
                    Err(err) => {
                        return Err(format!("surface acquire failed after reconfigure: {err}"));
                    }
                }
            }
            Err(wgpu::SurfaceError::Timeout) => return Ok(result),
            Err(err) => return Err(format!("surface acquire failed: {err}")),
        };

        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("wtbot-overlay-encoder"),
            });

        let screen = ScreenDescriptor {
            size_in_pixels: [self.surface_config.width, self.surface_config.height],
            pixels_per_point: full_output.pixels_per_point,
        };

        for (id, delta) in &full_output.textures_delta.set {
            self.egui_renderer
                .update_texture(&self.device, &self.queue, *id, delta);
        }
        self.egui_renderer.update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            &clipped,
            &screen,
        );

        let clear_color = if self.windowed_mode {
            wgpu::Color {
                r: 0.043,
                g: 0.059,
                b: 0.094,
                a: 1.0,
            }
        } else {
            wgpu::Color::TRANSPARENT
        };

        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("wtbot-overlay-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear_color),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            let mut pass = pass.forget_lifetime();
            self.egui_renderer.render(&mut pass, &clipped, &screen);
        }

        self.queue.submit(std::iter::once(encoder.finish()));
        for id in &full_output.textures_delta.free {
            self.egui_renderer.free_texture(id);
        }
        frame.present();
        result.presented = true;
        Ok(result)
    }
}

#[allow(clippy::too_many_arguments)]
fn render_windowed_workspace(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    cfg: &mut ClientConfig,
    tabs: &mut UiTabState,
    draft_scale: &mut Option<f32>,
    minimap: &mut MiniMapState,
    commander_bar: &mut CommanderBarState,
    result: &mut FrameResult,
) {
    let dark_panel = egui::Frame::new()
        .fill(Color32::from_rgb(13, 18, 28))
        .inner_margin(egui::Margin::symmetric(10, 8));

    egui::TopBottomPanel::top("windowed_top_bar")
        .frame(dark_panel)
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("wtbot-overlay")
                        .color(COLOR_ACCENT)
                        .strong()
                        .size(14.0),
                );
                ui.separator();

                if tab_button(
                    ui,
                    tabs.workspace_tab == WorkspaceTab::Battle,
                    "Battle",
                    snap.in_battle.then_some(COLOR_OK),
                ) {
                    tabs.workspace_tab = WorkspaceTab::Battle;
                }
                if tab_button(
                    ui,
                    tabs.workspace_tab == WorkspaceTab::HangarSetup,
                    "Hangar & Setup",
                    None,
                ) {
                    tabs.workspace_tab = WorkspaceTab::HangarSetup;
                }
                if tab_button(
                    ui,
                    tabs.workspace_tab == WorkspaceTab::TelemetryLog,
                    "Telemetry & Feed",
                    None,
                ) {
                    tabs.workspace_tab = WorkspaceTab::TelemetryLog;
                }

                ui.separator();
                force_bar::render_force_bar_contents(ui, snap);

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let settings_lbl = if snap.edit_mode {
                        "Hide Settings"
                    } else {
                        "Settings"
                    };
                    if ui.button(settings_lbl).clicked() {
                        result.actions.push(UiAction::ToggleEditMode);
                    }
                    if let Some(ver) = &snap.available_update_version {
                        let upd_lbl = if snap.in_battle {
                            format!("v{ver} (in hangar)")
                        } else if snap.update_required {
                            format!("Update Required: v{ver}")
                        } else {
                            format!("Update v{ver}")
                        };
                        let upd_col = if snap.update_required {
                            COLOR_DANGER
                        } else {
                            COLOR_ACCENT
                        };
                        if ui
                            .add_enabled(
                                !snap.in_battle,
                                egui::Button::new(RichText::new(upd_lbl).color(upd_col)),
                            )
                            .clicked()
                        {
                            result.actions.push(UiAction::ApplyUpdate);
                        }
                    }
                    let mute_lbl = if snap.audio_muted {
                        "Audio: MUTED"
                    } else if cfg.audio.enabled {
                        "Audio: ON"
                    } else {
                        "Audio: OFF"
                    };
                    let mute_col = if snap.audio_muted {
                        COLOR_DANGER
                    } else if cfg.audio.enabled {
                        COLOR_OK
                    } else {
                        COLOR_MUTED
                    };
                    if ui.button(RichText::new(mute_lbl).color(mute_col)).clicked() {
                        result.actions.push(UiAction::ToggleAudioMute);
                    }
                });
            });
            commander_bar.render(ui, snap, &mut result.actions);
        });

    egui::CentralPanel::default()
        .frame(dark_panel)
        .show(ctx, |ui| match tabs.workspace_tab {
            WorkspaceTab::Battle => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.columns(2, |cols| {
                        cols[0].vertical(|ui| {
                            panel_frame(0.92).show(ui, |ui| {
                                minimap.render(ui, snap, cfg);
                            });
                            ui.add_space(8.0);
                            panel_frame(0.92).show(ui, |ui| {
                                squad_panel::render_squad_panel_contents(ui, snap);
                            });
                        });
                        cols[1].vertical(|ui| {
                            panel_frame(0.92).show(ui, |ui| {
                                scout_panel::render_scout_panel_contents(ui, snap, cfg);
                            });
                            ui.add_space(8.0);
                            tactical_toast::render_tactical_toast_contents(ui, snap, 0.94, true);
                        });
                    });
                });
            }
            WorkspaceTab::HangarSetup => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    panel_frame(0.92).show(ui, |ui| {
                        hangar_panel::render_hangar_panel_contents(
                            ui,
                            snap,
                            &mut result.actions,
                            true,
                        );
                    });
                });
            }
            WorkspaceTab::TelemetryLog => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.columns(2, |cols| {
                        panel_frame(0.92).show(&mut cols[0], |ui| {
                            hud_wtrti::render_hud_contents(ui, snap, cfg);
                        });
                        panel_frame(0.92).show(&mut cols[1], |ui| {
                            ui.label(
                                RichText::new("BATTLE FEED (/hudmsg)")
                                    .color(COLOR_ACCENT)
                                    .strong()
                                    .size(11.5),
                            );
                            ui.add_space(4.0);
                            if snap.recent_hud_lines.is_empty() {
                                ui.label(
                                    RichText::new("No kill-feed / battle messages yet.")
                                        .color(COLOR_MUTED)
                                        .size(11.0),
                                );
                            } else {
                                for line in &snap.recent_hud_lines {
                                    ui.add(egui::Label::new(RichText::new(line).size(11.0)).wrap());
                                }
                            }
                        });
                    });
                });
            }
        });

    if snap.edit_mode {
        let _ = edit_mode::render_edit_mode(
            ctx,
            snap,
            cfg,
            &mut tabs.settings_tab,
            draft_scale,
            &mut result.actions,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_transparent_overlay(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    cfg: &mut ClientConfig,
    active_preset: Option<HudVehiclePreset>,
    settings_tab: &mut SettingsTab,
    draft_scale: &mut Option<f32>,
    reset_layout: bool,
    result: &mut FrameResult,
) {
    let ui_scale = cfg.overlay.ui_scale.clamp(0.75, 2.0);
    let base_layout = cfg.overlay.layout_for(active_preset);
    let mut working_cfg = cfg.clone();
    working_cfg.overlay.hud_pos = base_layout.hud_pos;
    working_cfg.overlay.force_bar_pos = base_layout.force_bar_pos;
    working_cfg.overlay.scout_pos = base_layout.scout_pos;
    working_cfg.overlay.squad_pos = base_layout.squad_pos;
    working_cfg.overlay.toast_pos = base_layout.toast_pos;

    let mut next_layout = base_layout.clone();
    if let Some(r) = hud_wtrti::render_hud(ctx, snap, &working_cfg, reset_layout) {
        next_layout.hud_pos = [r.min.x, r.min.y];
        if snap.edit_mode {
            result.interactive_rects.push(to_logical_rect(r, ui_scale));
        }
    }
    if let Some(r) = force_bar::render_force_bar(ctx, snap, &working_cfg, reset_layout) {
        next_layout.force_bar_pos = [r.min.x, r.min.y];
        if snap.edit_mode {
            result.interactive_rects.push(to_logical_rect(r, ui_scale));
        }
    }
    if let Some(r) = scout_panel::render_scout_panel(ctx, snap, &working_cfg, reset_layout) {
        next_layout.scout_pos = [r.min.x, r.min.y];
        if snap.edit_mode {
            result.interactive_rects.push(to_logical_rect(r, ui_scale));
        }
    }
    if let Some(r) = squad_panel::render_squad_panel(ctx, snap, &working_cfg, reset_layout) {
        next_layout.squad_pos = [r.min.x, r.min.y];
        if snap.edit_mode {
            result.interactive_rects.push(to_logical_rect(r, ui_scale));
        }
    }
    if let Some(r) = tactical_toast::render_tactical_toasts(ctx, snap, &working_cfg, reset_layout) {
        next_layout.toast_pos = [r.min.x, r.min.y];
        if snap.edit_mode {
            result.interactive_rects.push(to_logical_rect(r, ui_scale));
        }
    }
    if snap.edit_mode && layout_changed(&base_layout, &next_layout) {
        cfg.overlay.set_layout_for(active_preset, next_layout);
    }
    if let Some(r) =
        hangar_panel::render_hangar_panel(ctx, snap, cfg, reset_layout, &mut result.actions)
    {
        cfg.overlay.hangar_pos = [r.min.x, r.min.y];
        if snap.edit_mode {
            result.interactive_rects.push(to_logical_rect(r, ui_scale));
        }
    }
    if !snap.edit_mode
        && !snap.in_battle
        && let Some(ver) = &snap.available_update_version
    {
        let text = if snap.update_required {
            format!("Required update v{ver} ready — press Alt+O -> Updates")
        } else {
            format!("Update v{ver} available — press Alt+O -> Updates")
        };
        let color = if snap.update_required {
            COLOR_DANGER
        } else {
            COLOR_ACCENT
        };
        egui::Area::new(egui::Id::new("update_notice_banner"))
            .anchor(egui::Align2::CENTER_TOP, [0.0, 12.0])
            .interactable(false)
            .show(ctx, |ui| {
                panel_frame(cfg.overlay.opacity.max(0.82)).show(ui, |ui| {
                    ui.label(RichText::new(text).color(color).strong().size(12.0));
                });
            });
    }
    if let Some(r) = edit_mode::render_edit_mode(
        ctx,
        snap,
        cfg,
        settings_tab,
        draft_scale,
        &mut result.actions,
    ) {
        result.interactive_rects.push(to_logical_rect(r, ui_scale));
    }
}

fn layout_changed(a: &HudLayoutPreset, b: &HudLayoutPreset) -> bool {
    pos_changed(a.hud_pos, b.hud_pos)
        || pos_changed(a.force_bar_pos, b.force_bar_pos)
        || pos_changed(a.scout_pos, b.scout_pos)
        || pos_changed(a.squad_pos, b.squad_pos)
        || pos_changed(a.toast_pos, b.toast_pos)
}

fn opt_layout_changed(a: Option<&HudLayoutPreset>, b: Option<&HudLayoutPreset>) -> bool {
    match (a, b) {
        (None, None) => false,
        (Some(x), Some(y)) => layout_changed(x, y),
        _ => true,
    }
}

fn pos_changed(a: [f32; 2], b: [f32; 2]) -> bool {
    (a[0] - b[0]).abs() > 0.01 || (a[1] - b[1]).abs() > 0.01
}

fn ui_config_changed(a: &ClientConfig, b: &ClientConfig) -> bool {
    a.server.url != b.server.url
        || a.war_thunder.locale != b.war_thunder.locale
        || a.overlay.display_mode != b.overlay.display_mode
        || a.overlay.monitor != b.overlay.monitor
        || a.overlay.hide_when_unfocused != b.overlay.hide_when_unfocused
        || (a.overlay.ui_scale - b.overlay.ui_scale).abs() > f32::EPSILON
        || (a.overlay.opacity - b.overlay.opacity).abs() > f32::EPSILON
        || pos_changed(a.overlay.hud_pos, b.overlay.hud_pos)
        || pos_changed(a.overlay.force_bar_pos, b.overlay.force_bar_pos)
        || pos_changed(a.overlay.scout_pos, b.overlay.scout_pos)
        || pos_changed(a.overlay.squad_pos, b.overlay.squad_pos)
        || pos_changed(a.overlay.toast_pos, b.overlay.toast_pos)
        || pos_changed(a.overlay.hangar_pos, b.overlay.hangar_pos)
        || a.overlay.per_vehicle_presets != b.overlay.per_vehicle_presets
        || opt_layout_changed(a.overlay.air_preset.as_ref(), b.overlay.air_preset.as_ref())
        || opt_layout_changed(
            a.overlay.heli_preset.as_ref(),
            b.overlay.heli_preset.as_ref(),
        )
        || opt_layout_changed(
            a.overlay.ground_preset.as_ref(),
            b.overlay.ground_preset.as_ref(),
        )
        || a.hud.enabled != b.hud.enabled
        || a.hud.show_speed != b.hud.show_speed
        || a.hud.show_altitude != b.hud.show_altitude
        || a.hud.show_g_load != b.hud.show_g_load
        || a.hud.show_engine_temps != b.hud.show_engine_temps
        || a.hud.show_fuel != b.hud.show_fuel
        || a.squadron.show_force_bar != b.squadron.show_force_bar
        || a.squadron.show_scout_panel != b.squadron.show_scout_panel
        || a.squadron.show_positions != b.squadron.show_positions
        || a.squadron.show_ally_bar != b.squadron.show_ally_bar
        || a.squadron.show_tactical_toasts != b.squadron.show_tactical_toasts
        || a.squadron.show_hangar_panel != b.squadron.show_hangar_panel
        || a.squadron.share_self_telemetry != b.squadron.share_self_telemetry
        || a.audio.enabled != b.audio.enabled
        || (a.audio.volume - b.audio.volume).abs() > f32::EPSILON
        || a.audio.alert_critical != b.audio.alert_critical
        || a.audio.alert_action != b.audio.alert_action
        || a.audio.alert_commander_ping != b.audio.alert_commander_ping
        || a.capture.auto_capture_tab != b.capture.auto_capture_tab
        || a.capture.tab_hold_ms != b.capture.tab_hold_ms
        || a.capture.wayland_evdev_tab != b.capture.wayland_evdev_tab
        || a.startup.auto_close_with_game != b.startup.auto_close_with_game
        || a.updater.check_on_startup != b.updater.check_on_startup
        || a.updater.check_interval_minutes != b.updater.check_interval_minutes
        || a.updater.auto_apply_in_hangar != b.updater.auto_apply_in_hangar
}

fn to_logical_rect(r: egui::Rect, ui_scale: f32) -> InteractiveRect {
    InteractiveRect {
        x: r.min.x * ui_scale,
        y: r.min.y * ui_scale,
        width: r.width() * ui_scale,
        height: r.height() * ui_scale,
    }
}

struct ThreadWaker(std::thread::Thread);

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

/// Zero-overhead synchronous future executor used strictly during one-shot `wgpu` setup.
fn block_on_simple<F: std::future::Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let waker = Waker::from(Arc::new(ThreadWaker(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(val) => return val,
            Poll::Pending => std::thread::park(),
        }
    }
}
