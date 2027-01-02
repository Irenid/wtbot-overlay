//! Shared OS-independent `egui` + `wgpu` renderer supporting both transparent `overlay`
//! HUD mode and dark tabbed `windowed` 2nd-monitor / commander workspace mode.

pub(crate) mod atomic_renderer;
pub(crate) mod backup_tab;
pub(crate) mod commander_bar;
pub(crate) mod edit_mode;
pub(crate) mod force_bar;
pub(crate) mod hangar_panel;
pub(crate) mod hotkeys_tab;
pub(crate) mod hud_studio;
pub(crate) mod hud_wtrti;
pub(crate) mod local_api_panel;
pub(crate) mod minimap_panel;
pub(crate) mod scout_panel;
pub(crate) mod squad_panel;
pub(crate) mod tactical_toast;
pub(crate) mod telemetry_ctx;
pub(crate) mod theme;
pub(crate) mod wt_widgets;

use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use egui::{Stroke, ViewportId};
use egui_wgpu::ScreenDescriptor;
use overlay_core::config::{ClientConfig, ConfigStore, HudLayoutPreset, OverlaySection};
use overlay_core::hud_schema::{HudWorkspace, NodeContent, WidgetKind};
#[cfg(test)]
use overlay_core::i18n::UiLanguage;
use overlay_core::permissions::Capability;
use overlay_core::state::{AppSnapshot, SettingsTab, WorkspaceTab};
use overlay_core::wt8111::HudVehiclePreset;

use crate::platform::InteractiveRect;
use atomic_renderer::{AtomicHudRuntime, AtomicRenderOptions, render_atomic_profile_stack};
use commander_bar::CommanderBarState;
use edit_mode::{EditModeState, UiAction};
use hud_studio::{HudStudioState, build_studio_preview_snapshot_with_sim, render_hud_studio};
use minimap_panel::MiniMapState;
use theme::{
    BG_HEADER, BG_OBSIDIAN, BORDER_RULE, COLOR_DANGER, COLOR_GOLD, COLOR_MUTED, COLOR_OK,
    COLOR_TEXT_BRIGHT, COLOR_UI_ACCENT, panel_frame, rt_accent, rt_body, rt_micro, rt_mono,
    workspace_panel_frame,
};
use wt_widgets::{
    WtButtonTone, paint_brand_insignia, paint_panel_chrome, wt_clip_ui_x, wt_clipped_frame,
    wt_keycap_badge, wt_panel_header,
};

/// Preserved UI tab selection (survives live Wayland monitor re-anchoring seamlessly).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct UiTabState {
    pub(crate) settings_tab: SettingsTab,
    pub(crate) workspace_tab: WorkspaceTab,
    pub(crate) layout_editor: bool,
}

/// Complete non-GPU renderer UI state preserved across Wayland monitor re-anchoring
/// so HUD Studio edits, undo/redo stacks, minimap trails, and sparklines survive seamlessly.
#[allow(dead_code)]
pub(crate) struct PreservedRendererState {
    tabs: UiTabState,
    studio: HudStudioState,
    edit_state: EditModeState,
    commander_bar: CommanderBarState,
    atomic_runtime: AtomicHudRuntime,
    minimap: MiniMapState,
    last_active_layout_preset: Option<HudVehiclePreset>,
    last_studio_toggle_seq: u64,
    pending_autosave_at: Option<Instant>,
    pending_hud_autosave_at: Option<Instant>,
    prev_edit_mode: bool,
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
    #[allow(dead_code)]
    pub(crate) wants_keyboard_input: bool,
}

impl Default for FrameResult {
    fn default() -> Self {
        Self {
            interactive_rects: Vec::new(),
            actions: Vec::new(),
            platform_output: egui::PlatformOutput::default(),
            repaint_after: Duration::MAX,
            presented: false,
            wants_keyboard_input: false,
        }
    }
}

enum RenderOutput {
    WgpuSurface {
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
    },
    #[cfg(target_os = "windows")]
    Win32DirectComp(crate::platform::win32_dcomp::DirectCompPresenter),
}

impl RenderOutput {
    const fn width(&self) -> u32 {
        match self {
            Self::WgpuSurface { config, .. } => config.width,
            #[cfg(target_os = "windows")]
            Self::Win32DirectComp(dcomp) => dcomp.width(),
        }
    }

    const fn height(&self) -> u32 {
        match self {
            Self::WgpuSurface { config, .. } => config.height,
            #[cfg(target_os = "windows")]
            Self::Win32DirectComp(dcomp) => dcomp.height(),
        }
    }
}

/// Shared `wgpu` + `egui` renderer bound to a transparent overlay or opaque companion window.
///
/// Field drop order is intentional: `egui_renderer` -> `output` -> `queue` -> `device`
/// so all GPU resources and swapchains release cleanly before the underlying device is destroyed.
pub(crate) struct OverlayRenderer {
    egui_renderer: egui_wgpu::Renderer,
    output: RenderOutput,
    queue: wgpu::Queue,
    device: wgpu::Device,
    egui_ctx: egui::Context,
    windowed_mode: bool,
    minimap: MiniMapState,
    commander_bar: CommanderBarState,
    atomic_runtime: AtomicHudRuntime,
    studio: HudStudioState,
    tabs: UiTabState,
    pending_reset_layout: bool,
    last_active_layout_preset: Option<HudVehiclePreset>,
    edit_state: EditModeState,
    last_studio_toggle_seq: u64,
    pending_autosave_at: Option<Instant>,
    pending_hud_autosave_at: Option<Instant>,
    prev_edit_mode: bool,
    tabs_synced_from_snapshot: bool,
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
        let adapter = request_best_adapter(instance, Some(&surface))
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

        Ok(Self::from_parts(
            device,
            queue,
            RenderOutput::WgpuSurface {
                surface,
                config: surface_config,
            },
            format,
            initial_ui_scale,
            windowed_mode,
        ))
    }

    /// Initializes a Windows DX12 + DirectComposition transparent overlay renderer using
    /// `DXGI_ALPHA_MODE_PREMULTIPLIED` so DWM composites per-pixel alpha cleanly with zero
    /// black-screen fallback.
    #[cfg(target_os = "windows")]
    pub(crate) fn new_win32_direct_comp(
        hwnd: windows::Win32::Foundation::HWND,
        width: u32,
        height: u32,
        initial_ui_scale: f32,
    ) -> Result<Self, String> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..Default::default()
        });
        let adapter = request_best_adapter(&instance, None).ok_or_else(|| {
            "no DirectX 12 GPU adapter (hardware or WARP) found for transparent overlay".to_owned()
        })?;
        let (device, queue) = block_on_simple(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("wtbot-overlay-dx12-device"),
                required_features: wgpu::Features::empty(),
                required_limits:
                    wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
            },
            None,
        ))
        .map_err(|err| format!("DX12 wgpu request_device failed: {err}"))?;

        // SAFETY: `device` is a live DX12 wgpu device; cloning `ID3D12CommandQueue` increments
        // its COM refcount safely.
        let raw_queue = unsafe {
            device.as_hal::<wgpu::hal::api::Dx12, _, _>(|hal_dev| {
                hal_dev.map(|d| d.raw_queue().clone())
            })
        }
        .ok_or_else(|| "wgpu DX12 HAL device was unavailable".to_owned())?;

        let presenter = crate::platform::win32_dcomp::DirectCompPresenter::new(
            hwnd,
            &raw_queue,
            width.max(1),
            height.max(1),
        )?;

        Ok(Self::from_parts(
            device,
            queue,
            RenderOutput::Win32DirectComp(presenter),
            wgpu::TextureFormat::Bgra8Unorm,
            initial_ui_scale,
            false,
        ))
    }

    fn from_parts(
        device: wgpu::Device,
        queue: wgpu::Queue,
        output: RenderOutput,
        format: wgpu::TextureFormat,
        initial_ui_scale: f32,
        windowed_mode: bool,
    ) -> Self {
        let egui_ctx = egui::Context::default();
        theme::apply_hud_visuals(&egui_ctx);
        let font_snap = crate::wt_fonts::current_snapshot();
        let applied_font_generation = if let Some(fonts) = &font_snap.fonts {
            egui_ctx.set_fonts(fonts.build_egui_font_definitions());
            font_snap.generation
        } else {
            egui_ctx.set_fonts(crate::wt_fonts::default_egui_font_definitions());
            0
        };
        crate::wt_icons::sync_egui_texture(&egui_ctx);
        egui_ctx.set_zoom_factor(initial_ui_scale.clamp(0.75, 2.0));
        let egui_renderer = egui_wgpu::Renderer::new(&device, format, None, 1, false);

        Self {
            device,
            queue,
            output,
            egui_ctx,
            egui_renderer,
            windowed_mode,
            minimap: MiniMapState::new(),
            commander_bar: CommanderBarState::default(),
            atomic_runtime: AtomicHudRuntime::default(),
            studio: HudStudioState::default(),
            tabs: UiTabState::default(),
            pending_reset_layout: false,
            last_active_layout_preset: None,
            edit_state: EditModeState::default(),
            last_studio_toggle_seq: 0,
            pending_autosave_at: None,
            pending_hud_autosave_at: None,
            prev_edit_mode: false,
            tabs_synced_from_snapshot: false,
            applied_font_generation,
        }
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

    /// Extracts all non-GPU UI state before dropping a Wayland surface during monitor re-anchoring.
    #[allow(dead_code)]
    pub(crate) fn take_preserved_state(&mut self) -> PreservedRendererState {
        let mut minimap = std::mem::take(&mut self.minimap);
        minimap.invalidate_texture();
        PreservedRendererState {
            tabs: self.tabs,
            studio: std::mem::take(&mut self.studio),
            edit_state: std::mem::take(&mut self.edit_state),
            commander_bar: std::mem::take(&mut self.commander_bar),
            atomic_runtime: std::mem::take(&mut self.atomic_runtime),
            minimap,
            last_active_layout_preset: self.last_active_layout_preset,
            last_studio_toggle_seq: self.last_studio_toggle_seq,
            pending_autosave_at: self.pending_autosave_at,
            pending_hud_autosave_at: self.pending_hud_autosave_at,
            prev_edit_mode: self.prev_edit_mode,
        }
    }

    /// Restores preserved UI state onto a freshly created `OverlayRenderer`.
    #[allow(dead_code)]
    pub(crate) fn restore_preserved_state(&mut self, state: PreservedRendererState) {
        self.tabs = state.tabs;
        self.studio = state.studio;
        self.edit_state = state.edit_state;
        self.commander_bar = state.commander_bar;
        self.atomic_runtime = state.atomic_runtime;
        self.minimap = state.minimap;
        self.last_active_layout_preset = state.last_active_layout_preset;
        self.last_studio_toggle_seq = state.last_studio_toggle_seq;
        self.pending_autosave_at = state.pending_autosave_at;
        self.pending_hud_autosave_at = state.pending_hud_autosave_at;
        self.prev_edit_mode = state.prev_edit_mode;
        self.tabs_synced_from_snapshot = true;
    }

    pub(crate) fn resize(&mut self, width: u32, height: u32) {
        let w = width.max(1);
        let h = height.max(1);
        match &mut self.output {
            RenderOutput::WgpuSurface { surface, config } => {
                if config.width == w && config.height == h {
                    return;
                }
                config.width = w;
                config.height = h;
                surface.configure(&self.device, config);
            }
            #[cfg(target_os = "windows")]
            RenderOutput::Win32DirectComp(dcomp) => {
                if let Err(err) = dcomp.resize(&self.device, w, h) {
                    eprintln!("[win32] DirectComposition resize error: {err}");
                }
            }
        }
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
        crate::wt_icons::sync_egui_texture(&self.egui_ctx);

        let mut result = FrameResult::default();
        if !self.tabs_synced_from_snapshot {
            self.tabs_synced_from_snapshot = true;
            self.tabs.settings_tab = snap.ui_settings_tab;
            self.tabs.workspace_tab = snap.ui_workspace_tab;
            self.tabs.layout_editor = snap.edit_mode && snap.ui_hud_studio && !self.windowed_mode;
        }
        let initial_cfg = config_store.load();
        let initial_hud_ws = config_store.hud_workspace().load();
        let mutable_ui_frame = self.windowed_mode || snap.edit_mode;
        let mut cfg_edit = mutable_ui_frame.then(|| (*initial_cfg).clone());
        let mut hud_ws_edit = mutable_ui_frame.then(|| (*initial_hud_ws).clone());

        let native_ppp = if native_pixels_per_point.is_finite() {
            native_pixels_per_point.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let ui_scale = initial_cfg.overlay.ui_scale.clamp(0.75, 2.0);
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
                    self.output.width() as f32 / effective_ppp,
                    self.output.height() as f32 / effective_ppp,
                ),
            ));
        }
        self.egui_ctx.set_zoom_factor(ui_scale);

        let should_hide = !self.windowed_mode
            && (snap.capture_hidden
                || !snap.overlay_visible
                || (initial_cfg.overlay.hide_when_unfocused
                    && !snap.edit_mode
                    && !snap.wt_focused));
        let active_preset = if snap.edit_mode {
            snap.edit_layout_preset
        } else if initial_cfg.overlay.per_vehicle_presets && snap.in_battle && snap.telemetry.valid
        {
            Some(snap.telemetry.hud_preset())
        } else {
            None
        };
        self.last_active_layout_preset = active_preset;
        self.pending_reset_layout = false;
        if snap.hud_studio_toggle_seq != self.last_studio_toggle_seq {
            self.last_studio_toggle_seq = snap.hud_studio_toggle_seq;
            if self.windowed_mode {
                if self.prev_edit_mode && snap.edit_mode {
                    result.actions.push(UiAction::CloseEditMode);
                }
            } else if snap.edit_mode {
                self.tabs.layout_editor = !self.tabs.layout_editor;
            }
        }
        self.prev_edit_mode = snap.edit_mode;
        if !snap.edit_mode {
            self.edit_state.draft_ui_scale = None;
            self.edit_state.clear_settings_baseline();
            self.tabs.layout_editor = false;
        }
        if (!snap.edit_mode || !snap.overlay_visible)
            && (self.edit_state.hotkeys.recording_binding_id.is_some()
                || self.edit_state.hotkeys.renaming.is_some())
        {
            let was_rec = self.edit_state.hotkeys.recording_binding_id.is_some();
            self.edit_state.hotkeys.cancel_transient_modes();
            if was_rec {
                result.actions.push(UiAction::SetHotkeyRecording(false));
            }
        }

        let windowed_mode = self.windowed_mode;
        let minimap = &mut self.minimap;
        let commander_bar = &mut self.commander_bar;
        let atomic_runtime = &mut self.atomic_runtime;
        let studio = &mut self.studio;
        let tabs = &mut self.tabs;
        let edit_state = &mut self.edit_state;
        let mut needs_settle_repaint = false;
        let mut animated_repaint = false;
        let mut min_ttl_repaint_ms: Option<u64> = None;
        let full_output = self.egui_ctx.run(raw_input, |ctx| {
            if should_hide {
                return;
            }
            if windowed_mode {
                if let (Some(cfg), Some(hud_ws)) = (cfg_edit.as_mut(), hud_ws_edit.as_mut()) {
                    render_windowed_workspace(
                        ctx,
                        snap,
                        cfg,
                        hud_ws,
                        tabs,
                        edit_state,
                        minimap,
                        commander_bar,
                        &mut result,
                    );
                }
            } else {
                let frame_meta = render_transparent_overlay_inner(
                    ctx,
                    snap,
                    &initial_cfg,
                    &initial_hud_ws,
                    cfg_edit.as_mut(),
                    hud_ws_edit.as_mut(),
                    tabs,
                    edit_state,
                    minimap,
                    atomic_runtime,
                    studio,
                    &mut result,
                );
                needs_settle_repaint = frame_meta.needs_layout_settle;
                animated_repaint = frame_meta.any_animated;
                min_ttl_repaint_ms = frame_meta.next_ttl_repaint_ms;
            }
        });
        result.platform_output = full_output.platform_output;

        let mut explicit_save_or_close = false;
        let mut sync_reset_hud_ws = false;
        result.actions.retain(|action| match action {
            UiAction::ResetLayout => {
                if let Some(cfg) = cfg_edit.as_mut() {
                    let defaults = OverlaySection::default();
                    if let Some(preset) = active_preset {
                        cfg.overlay.clear_preset(preset);
                    } else {
                        cfg.overlay.hud_pos = defaults.hud_pos;
                        cfg.overlay.force_bar_pos = defaults.force_bar_pos;
                        cfg.overlay.scout_pos = defaults.scout_pos;
                        cfg.overlay.squad_pos = defaults.squad_pos;
                        cfg.overlay.toast_pos = defaults.toast_pos;
                        cfg.overlay.minimap_pos = defaults.minimap_pos;
                        cfg.overlay.minimap_size = defaults.minimap_size;
                        cfg.overlay.hangar_pos = defaults.hangar_pos;
                        cfg.overlay.ui_scale = defaults.ui_scale;
                        cfg.overlay.opacity = defaults.opacity;
                        self.edit_state.draft_ui_scale = None;
                    }
                }
                sync_reset_hud_ws = true;
                self.pending_reset_layout = true;
                true
            }
            UiAction::ClearVehicleLayoutPreset(preset) => {
                if let Some(cfg) = cfg_edit.as_mut() {
                    cfg.overlay.clear_preset(*preset);
                }
                if let Some(hud_ws) = hud_ws_edit.as_mut() {
                    match preset {
                        HudVehiclePreset::Air => hud_ws.bindings.air_profile_id = None,
                        HudVehiclePreset::Heli => hud_ws.bindings.heli_profile_id = None,
                        HudVehiclePreset::Ground => hud_ws.bindings.ground_profile_id = None,
                        HudVehiclePreset::Naval => hud_ws.bindings.naval_profile_id = None,
                    }
                }
                self.pending_reset_layout = true;
                true
            }
            UiAction::SaveConfig | UiAction::CloseEditMode => {
                explicit_save_or_close = true;
                true
            }
            _ => true,
        });

        let effective_hud_studio = snap.edit_mode && self.tabs.layout_editor && !self.windowed_mode;
        if snap.ui_hud_studio != effective_hud_studio
            || snap.ui_settings_tab != self.tabs.settings_tab
            || snap.ui_workspace_tab != self.tabs.workspace_tab
        {
            // Insert first so the coordinator updates `StateStore` before handling any
            // `ApplyUpdate` click emitted on the same frame.
            result.actions.insert(
                0,
                UiAction::SyncUiMode {
                    hud_studio: effective_hud_studio,
                    settings_tab: self.tabs.settings_tab,
                    workspace_tab: self.tabs.workspace_tab,
                },
            );
        }

        if sync_reset_hud_ws && let Some(hud_ws) = hud_ws_edit.as_mut() {
            let _ = hud_ws.reset_active_profile_to_factory();
        }

        if let Some(cfg) = cfg_edit {
            let server_url_changed = initial_cfg.server.url != cfg.server.url;
            let language_changed = initial_cfg.overlay.language != cfg.overlay.language;
            let non_url_changed = ui_non_url_config_changed(&initial_cfg, &cfg);
            let changed = server_url_changed || non_url_changed;
            if language_changed {
                self.studio.on_language_changed();
                self.atomic_runtime.last_measured_sizes.clear();
                self.egui_ctx.request_repaint();
                needs_settle_repaint = true;
            }
            if changed {
                config_store.update(|live| {
                    live.server.url.clone_from(&cfg.server.url);
                    live.war_thunder
                        .local_api_url
                        .clone_from(&cfg.war_thunder.local_api_url);
                    live.war_thunder.locale = cfg.war_thunder.locale;
                    live.war_thunder.battle_poll_ms = cfg.war_thunder.battle_poll_ms;
                    live.war_thunder.hangar_poll_ms = cfg.war_thunder.hangar_poll_ms;
                    live.overlay.language = cfg.overlay.language;
                    live.overlay.backend = cfg.overlay.backend;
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
                    live.overlay.minimap_pos = cfg.overlay.minimap_pos;
                    live.overlay.minimap_size = cfg.overlay.minimap_size;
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
                    live.hotkeys = cfg.hotkeys.clone();
                    live.capture.auto_capture_tab = cfg.capture.auto_capture_tab;
                    live.capture.tab_hold_ms = cfg.capture.tab_hold_ms;
                    live.capture.wayland_evdev_tab = cfg.capture.wayland_evdev_tab;
                    live.startup.auto_launch_with_game = cfg.startup.auto_launch_with_game;
                    live.startup.auto_close_with_game = cfg.startup.auto_close_with_game;
                    live.updater
                        .github_repo
                        .clone_from(&cfg.updater.github_repo);
                    live.updater.check_on_startup = cfg.updater.check_on_startup;
                    live.updater.check_interval_minutes = cfg.updater.check_interval_minutes;
                    live.updater.auto_apply_in_hangar = cfg.updater.auto_apply_in_hangar;
                    live.backup = cfg.backup.clone();
                    live.privacy = cfg.privacy.clone();
                    if let Some(policy) = live.privacy.update_policy {
                        live.updater.set_policy(policy);
                    }
                });
                if non_url_changed {
                    self.pending_autosave_at = Some(Instant::now() + Duration::from_millis(350));
                }
            }
        }

        if let Some(hud_ws) = hud_ws_edit
            && *initial_hud_ws != hud_ws
        {
            config_store.hud_workspace().replace(hud_ws);
            self.pending_hud_autosave_at = Some(Instant::now() + Duration::from_millis(350));
        }

        if explicit_save_or_close {
            self.pending_autosave_at = None;
            self.pending_hud_autosave_at = None;
            self.edit_state.last_saved_at = Some(Instant::now());
        } else {
            if let Some(due) = self.pending_autosave_at {
                let now = Instant::now();
                if now >= due {
                    self.pending_autosave_at = None;
                    self.edit_state.last_saved_at = Some(now);
                    result.actions.push(UiAction::SaveConfigQuiet);
                }
            }
            if let Some(due) = self.pending_hud_autosave_at {
                let now = Instant::now();
                if now >= due {
                    self.pending_hud_autosave_at = None;
                    self.edit_state.last_saved_at = Some(now);
                    result.actions.push(UiAction::SaveHudWorkspaceQuiet);
                }
            }
        }

        if self.pending_reset_layout || needs_settle_repaint {
            result.repaint_after = Duration::ZERO;
        } else if let Some(vp) = full_output.viewport_output.get(&ViewportId::ROOT) {
            result.repaint_after = vp.repaint_delay;
        }
        if animated_repaint {
            result.repaint_after = result.repaint_after.min(Duration::from_millis(33));
        }
        if let Some(ttl_ms) = min_ttl_repaint_ms {
            result.repaint_after = result
                .repaint_after
                .min(Duration::from_millis(ttl_ms.clamp(100, 250)));
        }
        if squad_panel::any_ally_has_active_countdown(snap) {
            result.repaint_after = result.repaint_after.min(Duration::from_millis(100));
        } else if snap.in_battle && snap.battle_state.is_some() {
            result.repaint_after = result.repaint_after.min(Duration::from_secs(1));
        }
        if let Some(due) = self.pending_autosave_at {
            let rem = due.saturating_duration_since(Instant::now());
            result.repaint_after = result.repaint_after.min(rem);
        }
        if let Some(due) = self.pending_hud_autosave_at {
            let rem = due.saturating_duration_since(Instant::now());
            result.repaint_after = result.repaint_after.min(rem);
        }
        result.wants_keyboard_input = self.egui_ctx.wants_keyboard_input();

        let clipped = self
            .egui_ctx
            .tessellate(full_output.shapes, full_output.pixels_per_point);

        // Apply egui texture uploads unconditionally BEFORE acquiring the swapchain surface so a
        // transient `Timeout`/`Lost`/`Outdated` frame never drops font-atlas or minimap deltas
        // (which egui will not re-emit on the next frame).
        for (id, delta) in &full_output.textures_delta.set {
            self.egui_renderer
                .update_texture(&self.device, &self.queue, *id, delta);
        }

        let screen = ScreenDescriptor {
            size_in_pixels: [self.output.width(), self.output.height()],
            pixels_per_point: full_output.pixels_per_point,
        };

        let clear_color = if self.windowed_mode {
            wgpu::Color {
                r: 0.063,
                g: 0.082,
                b: 0.106,
                a: 1.0,
            }
        } else {
            wgpu::Color::TRANSPARENT
        };

        match &mut self.output {
            RenderOutput::WgpuSurface { surface, config } => {
                let frame = match surface.get_current_texture() {
                    Ok(tex) => tex,
                    Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                        surface.configure(&self.device, config);
                        match surface.get_current_texture() {
                            Ok(tex) => tex,
                            Err(
                                wgpu::SurfaceError::Lost
                                | wgpu::SurfaceError::Outdated
                                | wgpu::SurfaceError::Timeout,
                            ) => {
                                for id in &full_output.textures_delta.free {
                                    self.egui_renderer.free_texture(id);
                                }
                                result.repaint_after = Duration::ZERO;
                                return Ok(result);
                            }
                            Err(err) => {
                                for id in &full_output.textures_delta.free {
                                    self.egui_renderer.free_texture(id);
                                }
                                return Err(format!(
                                    "surface acquire failed after reconfigure: {err}"
                                ));
                            }
                        }
                    }
                    Err(wgpu::SurfaceError::Timeout) => {
                        for id in &full_output.textures_delta.free {
                            self.egui_renderer.free_texture(id);
                        }
                        result.repaint_after = Duration::ZERO;
                        return Ok(result);
                    }
                    Err(err) => {
                        for id in &full_output.textures_delta.free {
                            self.egui_renderer.free_texture(id);
                        }
                        return Err(format!("surface acquire failed: {err}"));
                    }
                };

                let view = frame
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());
                let mut encoder =
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("wtbot-overlay-encoder"),
                        });

                self.egui_renderer.update_buffers(
                    &self.device,
                    &self.queue,
                    &mut encoder,
                    &clipped,
                    &screen,
                );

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
            }
            #[cfg(target_os = "windows")]
            RenderOutput::Win32DirectComp(dcomp) => {
                let (wgpu_tex, backbuffer) = match dcomp.acquire_frame_texture(&self.device) {
                    Ok(pair) => pair,
                    Err(err) => {
                        for id in &full_output.textures_delta.free {
                            self.egui_renderer.free_texture(id);
                        }
                        return Err(err);
                    }
                };
                let view = wgpu_tex.create_view(&wgpu::TextureViewDescriptor::default());
                let mut encoder =
                    self.device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("wtbot-overlay-dcomp-encoder"),
                        });

                self.egui_renderer.update_buffers(
                    &self.device,
                    &self.queue,
                    &mut encoder,
                    &clipped,
                    &screen,
                );

                {
                    let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("wtbot-overlay-dcomp-pass"),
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

                let present_cmd = dcomp.encode_present_barrier(&self.device, &backbuffer);
                self.queue.submit([encoder.finish(), present_cmd]);
                for id in &full_output.textures_delta.free {
                    self.egui_renderer.free_texture(id);
                }
                let present_res = dcomp.present();
                drop(view);
                wgpu_tex.destroy();
                drop(wgpu_tex);
                drop(backbuffer);
                present_res?;
            }
        }
        result.presented = true;
        Ok(result)
    }
}

impl Drop for OverlayRenderer {
    fn drop(&mut self) {
        self.device.poll(wgpu::Maintain::Wait);
        self.device.poll(wgpu::Maintain::Poll);
    }
}

fn request_best_adapter(
    instance: &wgpu::Instance,
    compatible_surface: Option<&wgpu::Surface<'_>>,
) -> Option<wgpu::Adapter> {
    for (power_preference, force_fallback_adapter) in [
        (wgpu::PowerPreference::LowPower, false),
        (wgpu::PowerPreference::HighPerformance, false),
        (wgpu::PowerPreference::None, true),
    ] {
        if let Some(adapter) =
            block_on_simple(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference,
                compatible_surface,
                force_fallback_adapter,
            }))
        {
            return Some(adapter);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn render_windowed_workspace(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    cfg: &mut ClientConfig,
    hud_ws: &mut HudWorkspace,
    tabs: &mut UiTabState,
    edit_state: &mut EditModeState,
    minimap: &mut MiniMapState,
    commander_bar: &mut CommanderBarState,
    result: &mut FrameResult,
) {
    minimap.sync_battle_state(ctx, snap);
    let lang = cfg.effective_language(snap.system_language);
    let wt = &lang.text().windowed;
    let top_bar_frame = egui::Frame::new()
        .fill(BG_HEADER)
        .stroke(Stroke::new(1.0_f32, BORDER_RULE))
        .inner_margin(egui::Margin::symmetric(16, 8));
    let body_frame = egui::Frame::new()
        .fill(BG_OBSIDIAN)
        .inner_margin(egui::Margin::symmetric(16, 14));

    let top_panel = egui::TopBottomPanel::top("windowed_top_bar")
        .frame(top_bar_frame)
        .show(ctx, |ui| {
            let settings_lbl = if snap.edit_mode {
                wt.close_options
            } else {
                wt.options
            };
            let settings_tone = if snap.edit_mode {
                WtButtonTone::PrimaryBlue
            } else {
                WtButtonTone::Standard
            };
            let opt_w = wt_widgets::wt_measure_small_button_width(
                ui,
                &[wt.options, wt.close_options],
                76.0,
            ) + 18.0;
            let upd_info = snap.available_update_version.as_ref().map(|ver| {
                let busy = snap.update_check_in_progress || snap.update_apply_in_progress;
                let upd_lbl = if snap.manual_update_required {
                    format!("{} v{ver}", lang.text().settings.open_releases_page)
                } else if snap.in_battle {
                    format!("{} v{ver}", wt.force_update_in_battle_prefix)
                } else if snap.update_required {
                    format!("{} v{ver}", wt.update_required_prefix)
                } else {
                    format!("{} v{ver}", wt.update_prefix)
                };
                let tone =
                    if snap.update_required || (snap.in_battle && !snap.manual_update_required) {
                        WtButtonTone::DangerCrimson
                    } else {
                        WtButtonTone::PrimaryBlue
                    };
                let can_click = snap.manual_update_required || !busy;
                let w = wt_widgets::wt_measure_small_button_width(ui, &[&upd_lbl], 42.0);
                (upd_lbl, tone, can_click, w)
            });
            let (mute_lbl, mute_tone, audio_icon) = if snap.audio_muted {
                (
                    wt.audio_muted,
                    WtButtonTone::DangerCrimson,
                    crate::wt_icons::WtAtlasIcon::SoundOff,
                )
            } else if cfg.audio.enabled {
                (
                    wt.audio_on,
                    WtButtonTone::Standard,
                    crate::wt_icons::WtAtlasIcon::SoundOn,
                )
            } else {
                (
                    wt.audio_off,
                    WtButtonTone::Standard,
                    crate::wt_icons::WtAtlasIcon::SoundOff,
                )
            };
            let audio_w = wt_widgets::wt_measure_small_button_width(
                ui,
                &[wt.audio_muted, wt.audio_on, wt.audio_off],
                76.0,
            ) + 18.0;
            let gm = &lang.text().modes;
            let detected_mode = snap.effective_mode();
            let mode_badge_lbl = match snap.manual_mode_override {
                Some(m) => format!(
                    "{}: {}",
                    gm.manual_override_prefix,
                    lang.game_mode_short_label(m)
                ),
                None => format!(
                    "{}: {}",
                    gm.auto_detected_prefix,
                    lang.game_mode_short_label(detected_mode)
                ),
            };
            let mode_dd_w = 152.0_f32;
            let mut mode_opts: Vec<(Option<overlay_core::game_mode::GameModeCategory>, String)> =
                Vec::with_capacity(
                    overlay_core::game_mode::GameModeCategory::ALL_SELECTABLE.len() + 1,
                );
            mode_opts.push((
                None,
                format!(
                    "{} ({})",
                    gm.auto_detected_prefix,
                    lang.game_mode_label(detected_mode)
                ),
            ));
            for &cat in overlay_core::game_mode::GameModeCategory::ALL_SELECTABLE {
                mode_opts.push((Some(cat), lang.game_mode_label(cat).to_owned()));
            }
            let mut mode_hover = format!(
                "{} — {}",
                lang.game_mode_label(detected_mode),
                lang.mode_source_label(snap.resolved_mode.source)
            );
            if let Some(leader) = &snap.resolved_mode.leader_mode {
                let leader_name = leader
                    .leader_nick
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Squad Leader");
                mode_hover.push('\n');
                mode_hover.push_str(gm.leader_mode_prefix);
                mode_hover.push_str(": ");
                mode_hover.push_str(leader_name);
                mode_hover.push_str(" — ");
                mode_hover.push_str(lang.game_mode_label(leader.mode));
            }

            // Measure left header+tabs vs right action buttons so narrow windows or long
            // localized labels split cleanly onto 2 rows instead of colliding in `right_to_left`.
            let left_est_w = 20.0
                + wt_widgets::wt_measure_text_width(ui, "WTBOT", theme::font_accent(14.5))
                + wt_widgets::wt_measure_text_width(ui, "//", theme::font_mono(12.0))
                + wt_widgets::wt_measure_text_width(
                    ui,
                    wt.header_command,
                    theme::font_accent(15.5),
                )
                + 12.0
                + wt_widgets::wt_measure_text_width(ui, wt.tab_battle, theme::font_ui(13.0))
                + wt_widgets::wt_measure_text_width(ui, wt.tab_hangar_setup, theme::font_ui(13.0))
                + wt_widgets::wt_measure_text_width(
                    ui,
                    wt.tab_telemetry_feed,
                    theme::font_ui(13.0),
                )
                + 180.0;
            let right_est_w = opt_w
                + audio_w
                + mode_dd_w
                + 24.0
                + upd_info.as_ref().map_or(0.0, |(_, _, _, w)| *w + 8.0);
            let split_two_rows = left_est_w + right_est_w + 16.0 > ui.available_width();

            let render_left = |ui: &mut egui::Ui, tabs: &mut UiTabState| {
                ui.spacing_mut().item_spacing.x = 8.0;
                paint_brand_insignia(ui, 16.0);
                ui.label(rt_accent("WTBOT", 14.5, COLOR_TEXT_BRIGHT));
                ui.label(rt_mono("//", 12.0, COLOR_UI_ACCENT));
                ui.label(rt_accent(wt.header_command, 15.5, COLOR_TEXT_BRIGHT));
                ui.add_space(12.0);

                if wt_widgets::wt_tab_button_styled(
                    ui,
                    tabs.workspace_tab == WorkspaceTab::Battle,
                    wt.tab_battle,
                    snap.in_battle.then_some(COLOR_OK),
                    None,
                    Some(crate::wt_icons::WtFontGlyph::CrossedSabers),
                    Some(wt_widgets::WtUiIcon::NavBattleAudio),
                ) {
                    tabs.workspace_tab = WorkspaceTab::Battle;
                }
                if wt_widgets::wt_tab_button_styled(
                    ui,
                    tabs.workspace_tab == WorkspaceTab::HangarSetup,
                    wt.tab_hangar_setup,
                    None,
                    Some(crate::wt_icons::WtAtlasIcon::SquadShield),
                    Some(crate::wt_icons::WtFontGlyph::Shield),
                    Some(wt_widgets::WtUiIcon::NavBackup),
                ) {
                    tabs.workspace_tab = WorkspaceTab::HangarSetup;
                }
                if wt_widgets::wt_tab_button_styled(
                    ui,
                    tabs.workspace_tab == WorkspaceTab::TelemetryLog,
                    wt.tab_telemetry_feed,
                    None,
                    None,
                    Some(crate::wt_icons::WtFontGlyph::Pulse),
                    Some(wt_widgets::WtUiIcon::SimPulse),
                ) {
                    tabs.workspace_tab = WorkspaceTab::TelemetryLog;
                }
            };

            let render_right = |ui: &mut egui::Ui, result: &mut FrameResult| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if wt_widgets::wt_small_button_fixed_vec_icon(
                    ui,
                    opt_w,
                    true,
                    settings_lbl,
                    settings_tone,
                    None,
                    Some(crate::wt_icons::WtFontGlyph::Gear),
                    wt_widgets::WtUiIcon::NavGeneral,
                )
                .clicked()
                {
                    result.actions.push(UiAction::ToggleEditMode);
                }
                if let Some((upd_lbl, tone, can_click, _)) = &upd_info {
                    let mut resp =
                        wt_widgets::wt_small_button_enabled(ui, *can_click, upd_lbl, *tone);
                    if snap.in_battle && !snap.manual_update_required {
                        resp = resp.on_hover_text(lang.text().settings.force_update_in_battle_tip);
                    }
                    if resp.clicked() {
                        if snap.manual_update_required {
                            result.actions.push(UiAction::OpenReleasesPage);
                        } else {
                            result.actions.push(UiAction::ApplyUpdate {
                                force_in_battle: snap.in_battle,
                            });
                        }
                    }
                }
                if wt_widgets::wt_small_button_fixed_icon(
                    ui,
                    audio_w,
                    true,
                    mute_lbl,
                    mute_tone,
                    Some(audio_icon),
                    None,
                )
                .clicked()
                {
                    result.actions.push(UiAction::ToggleAudioMute);
                }
                let mut mode_sel = snap.manual_mode_override;
                let (mode_changed, _) = wt_widgets::wt_dropdown(
                    ui,
                    "windowed_game_mode_selector",
                    &mode_badge_lbl,
                    mode_dd_w,
                    &mut mode_sel,
                    &mode_opts,
                );
                if mode_changed {
                    result.actions.push(UiAction::SetManualGameMode(mode_sel));
                }
                let mode_dot_col = if snap.is_squadron_battle() {
                    COLOR_GOLD
                } else {
                    COLOR_OK
                };
                ui.label(rt_mono("●", 10.0, mode_dot_col))
                    .on_hover_text(&mode_hover);
            };

            if split_two_rows {
                ui.horizontal_wrapped(|ui| {
                    render_left(ui, tabs);
                });
                ui.add_space(4.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_right(ui, result);
                });
            } else {
                ui.horizontal(|ui| {
                    render_left(ui, tabs);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        render_right(ui, result);
                    });
                });
            }

            // Show SRE 8v8 Force Bar & Commander Bar strictly when Squadron Battles are active
            // (or keep Commander Bar when in a premade squad during battle for squad pings).
            let sre_mode = snap.is_squadron_battle();
            let show_force_strip = (sre_mode
                && (snap.in_battle
                    || snap.battle_state.is_some()
                    || snap.tactical_advice.is_some()))
                || snap.audio_muted;
            let show_commander_strip = (sre_mode
                && (snap.in_battle || tabs.workspace_tab == WorkspaceTab::Battle))
                || (snap.in_battle && snap.is_in_squad());
            if show_force_strip || show_commander_strip {
                wt_widgets::wt_divider(ui);
            }
            if show_force_strip {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    force_bar::render_force_bar_contents(ui, snap, lang);
                });
            }
            if show_commander_strip {
                commander_bar.render(ui, snap, lang, &mut result.actions);
            }
        });
    let top_r = top_panel.response.rect;
    ctx.layer_painter(egui::LayerId::new(
        egui::Order::Middle,
        egui::Id::new("windowed_top_trim"),
    ))
    .rect_filled(
        egui::Rect::from_min_max(top_r.min, egui::Pos2::new(top_r.max.x, top_r.min.y + 2.0)),
        egui::CornerRadius::ZERO,
        COLOR_UI_ACCENT,
    );

    let sre_mode = snap.is_squadron_battle();
    egui::CentralPanel::default()
        .frame(body_frame)
        .show(ctx, |ui| match tabs.workspace_tab {
            WorkspaceTab::Battle => {
                let perms = snap.permissions();
                let show_allies = snap.member.is_none() || perms.contains(Capability::ViewAllies);
                let show_scout =
                    sre_mode && (snap.member.is_none() || perms.contains(Capability::ViewScout));
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.columns(2, |cols| {
                        cols[0].vertical(|ui| {
                            let r = wt_clipped_frame(ui, workspace_panel_frame(), |ui| {
                                minimap.render(ui, snap, cfg, lang, &mut result.actions);
                            });
                            paint_panel_chrome(ui.painter(), r.response.rect, false, None);
                            if show_allies {
                                ui.add_space(14.0);
                                let r = wt_clipped_frame(ui, workspace_panel_frame(), |ui| {
                                    squad_panel::render_squad_panel_contents(
                                        ui,
                                        snap,
                                        minimap,
                                        lang,
                                        0.95,
                                        &mut edit_state.squad_code_input,
                                        &mut result.actions,
                                    );
                                });
                                paint_panel_chrome(ui.painter(), r.response.rect, false, None);
                            }
                        });
                        cols[1].vertical(|ui| {
                            if sre_mode {
                                if show_scout {
                                    let r = wt_clipped_frame(ui, workspace_panel_frame(), |ui| {
                                        scout_panel::render_scout_panel_contents(
                                            ui, snap, cfg, lang,
                                        );
                                    });
                                    paint_panel_chrome(ui.painter(), r.response.rect, false, None);
                                    ui.add_space(14.0);
                                }
                                tactical_toast::render_tactical_toast_contents(
                                    ui, snap, lang, 0.95, true,
                                );
                            } else {
                                // Outside Squadron Battles, show live WTRTI telemetry + battle
                                // feed instead of SRE enemy scouting / Gate A-D panels.
                                let r = wt_clipped_frame(ui, workspace_panel_frame(), |ui| {
                                    hud_wtrti::render_hud_contents(ui, snap, cfg, lang);
                                });
                                paint_panel_chrome(ui.painter(), r.response.rect, false, None);
                                ui.add_space(14.0);
                                let r1 = wt_clipped_frame(ui, workspace_panel_frame(), |ui| {
                                    wt_panel_header(ui, wt.battle_feed_title, 0.95, |_| {});
                                    egui::Frame::new()
                                        .fill(egui::Color32::TRANSPARENT)
                                        .inner_margin(egui::Margin::symmetric(10, 8))
                                        .show(ui, |ui| {
                                            wt_clip_ui_x(ui);
                                            if snap.recent_hud_lines.is_empty() {
                                                ui.add(
                                                    egui::Label::new(rt_micro(
                                                        wt.battle_feed_empty,
                                                        11.0,
                                                        COLOR_MUTED,
                                                    ))
                                                    .wrap(),
                                                );
                                            } else {
                                                for line in &snap.recent_hud_lines {
                                                    ui.add(
                                                        egui::Label::new(rt_body(
                                                            line,
                                                            12.0,
                                                            theme::COLOR_TEXT,
                                                        ))
                                                        .wrap(),
                                                    );
                                                }
                                            }
                                        });
                                });
                                paint_panel_chrome(ui.painter(), r1.response.rect, false, None);
                            }
                        });
                    });
                });
            }
            WorkspaceTab::HangarSetup => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    if snap.member.is_some() && snap.permissions().contains(Capability::ViewAllies)
                    {
                        let r = wt_clipped_frame(ui, workspace_panel_frame(), |ui| {
                            squad_panel::render_squad_panel_contents(
                                ui,
                                snap,
                                minimap,
                                lang,
                                0.95,
                                &mut edit_state.squad_code_input,
                                &mut result.actions,
                            );
                        });
                        paint_panel_chrome(ui.painter(), r.response.rect, false, None);
                        ui.add_space(14.0);
                    }
                    if sre_mode {
                        let r = wt_clipped_frame(ui, workspace_panel_frame(), |ui| {
                            hangar_panel::render_hangar_panel_contents(
                                ui,
                                snap,
                                lang,
                                &mut result.actions,
                                true,
                                0.95,
                            );
                        });
                        paint_panel_chrome(ui.painter(), r.response.rect, false, None);
                    } else {
                        let gm = &lang.text().modes;
                        let r = wt_clipped_frame(ui, workspace_panel_frame(), |ui| {
                            wt_panel_header(ui, gm.non_sre_hangar_title, 0.95, |_| {});
                            egui::Frame::new()
                                .fill(egui::Color32::TRANSPARENT)
                                .inner_margin(egui::Margin::symmetric(12, 10))
                                .show(ui, |ui| {
                                    wt_clip_ui_x(ui);
                                    ui.spacing_mut().item_spacing.y = 8.0;
                                    ui.label(rt_accent(
                                        format!(
                                            "{} ({})",
                                            lang.game_mode_label(snap.effective_mode()),
                                            lang.mode_source_label(snap.resolved_mode.source)
                                        ),
                                        13.0,
                                        COLOR_TEXT_BRIGHT,
                                    ));
                                    if let Some(leader) = &snap.resolved_mode.leader_mode {
                                        let lname = leader
                                            .leader_nick
                                            .as_deref()
                                            .filter(|s| !s.is_empty())
                                            .unwrap_or("Squad Leader");
                                        ui.label(rt_body(
                                            format!(
                                                "{}: {} — {}",
                                                gm.leader_mode_prefix,
                                                lname,
                                                lang.game_mode_label(leader.mode)
                                            ),
                                            11.5,
                                            COLOR_GOLD,
                                        ));
                                    }
                                    ui.add(
                                        egui::Label::new(rt_body(
                                            gm.non_sre_hangar_hint,
                                            11.5,
                                            COLOR_MUTED,
                                        ))
                                        .wrap(),
                                    );
                                    if wt_widgets::wt_small_button(
                                        ui,
                                        gm.switch_to_sre_btn,
                                        WtButtonTone::PrimaryBlue,
                                    )
                                    .clicked()
                                    {
                                        result.actions.push(UiAction::SetManualGameMode(Some(
                                            overlay_core::game_mode::GameModeCategory::SquadronRealistic,
                                        )));
                                    }
                                });
                        });
                        paint_panel_chrome(ui.painter(), r.response.rect, false, None);
                    }
                });
            }
            WorkspaceTab::TelemetryLog => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let r_api = wt_clipped_frame(ui, workspace_panel_frame(), |ui| {
                        egui::Frame::new()
                            .fill(egui::Color32::TRANSPARENT)
                            .inner_margin(egui::Margin::symmetric(12, 10))
                            .show(ui, |ui| {
                                local_api_panel::render_local_api_panel(
                                    ui,
                                    snap,
                                    lang,
                                    &mut edit_state.local_api,
                                    &mut result.actions,
                                );
                            });
                    });
                    paint_panel_chrome(ui.painter(), r_api.response.rect, false, None);
                    ui.add_space(12.0);
                    ui.columns(2, |cols| {
                        let r0 = wt_clipped_frame(&mut cols[0], workspace_panel_frame(), |ui| {
                            hud_wtrti::render_hud_contents(ui, snap, cfg, lang);
                        });
                        paint_panel_chrome(cols[0].painter(), r0.response.rect, false, None);
                        let r1 = wt_clipped_frame(&mut cols[1], workspace_panel_frame(), |ui| {
                            wt_panel_header(ui, wt.battle_feed_title, 0.95, |_| {});
                            egui::Frame::new()
                                .fill(egui::Color32::TRANSPARENT)
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    wt_clip_ui_x(ui);
                                    if snap.recent_hud_lines.is_empty() {
                                        ui.add(
                                            egui::Label::new(rt_micro(
                                                wt.battle_feed_empty,
                                                11.0,
                                                COLOR_MUTED,
                                            ))
                                            .wrap(),
                                        );
                                    } else {
                                        for line in &snap.recent_hud_lines {
                                            ui.add(
                                                egui::Label::new(rt_body(
                                                    line,
                                                    12.0,
                                                    theme::COLOR_TEXT,
                                                ))
                                                .wrap(),
                                            );
                                        }
                                    }
                                });
                        });
                        paint_panel_chrome(cols[1].painter(), r1.response.rect, false, None);
                    });
                });
            }
        });

    if snap.edit_mode {
        tabs.layout_editor = false;
        let _ = edit_mode::render_edit_mode(
            ctx,
            snap,
            cfg,
            hud_ws,
            lang,
            &mut tabs.settings_tab,
            &mut tabs.layout_editor,
            false,
            edit_state,
            &mut result.actions,
        );
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn render_transparent_overlay(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    cfg: &mut ClientConfig,
    hud_ws: &mut HudWorkspace,
    tabs: &mut UiTabState,
    edit_state: &mut EditModeState,
    minimap: &mut MiniMapState,
    atomic_runtime: &mut AtomicHudRuntime,
    studio: &mut HudStudioState,
    result: &mut FrameResult,
) -> atomic_renderer::FrameHitMap {
    let cfg_ro = cfg.clone();
    let hud_ws_ro = hud_ws.clone();
    render_transparent_overlay_inner(
        ctx,
        snap,
        &cfg_ro,
        &hud_ws_ro,
        Some(cfg),
        Some(hud_ws),
        tabs,
        edit_state,
        minimap,
        atomic_runtime,
        studio,
        result,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_transparent_overlay_inner(
    ctx: &egui::Context,
    snap: &AppSnapshot,
    cfg_ro: &ClientConfig,
    hud_ws_ro: &HudWorkspace,
    cfg_mut: Option<&mut ClientConfig>,
    hud_ws_mut: Option<&mut HudWorkspace>,
    tabs: &mut UiTabState,
    edit_state: &mut EditModeState,
    minimap: &mut MiniMapState,
    atomic_runtime: &mut AtomicHudRuntime,
    studio: &mut HudStudioState,
    result: &mut FrameResult,
) -> atomic_renderer::FrameHitMap {
    let cfg_ref: &ClientConfig = cfg_mut.as_deref().unwrap_or(cfg_ro);
    let hud_ws_ref: &HudWorkspace = hud_ws_mut.as_deref().unwrap_or(hud_ws_ro);
    let lang = cfg_ref.effective_language(snap.system_language);
    let ui_scale = cfg_ref.overlay.ui_scale.clamp(0.75, 2.0);
    let studio_active = snap.edit_mode && tabs.layout_editor;

    let preview_owned;
    let effective_snap: &AppSnapshot = if studio_active {
        preview_owned = build_studio_preview_snapshot_with_sim(snap, &studio.simulator, lang);
        &preview_owned
    } else {
        snap
    };
    // Always synchronize the minimap's GPU texture and live ally trail tracker from the REAL
    // snapshot so toggling HUD Studio preview presets (Hangar/Air/Ground) never clears or pollutes
    // live match history.
    minimap.sync_battle_state(ctx, snap);

    let vehicle_preset = if effective_snap.in_battle && effective_snap.telemetry.valid {
        Some(effective_snap.telemetry.hud_preset())
    } else {
        None
    };

    if !studio_active {
        studio.clear_builtin_draft();
    }

    let render_profiles: Vec<&overlay_core::hud_schema::HudProfile> = if studio_active {
        vec![studio.active_profile_for_render(hud_ws_ref)]
    } else {
        let res_ctx = overlay_core::hud_schema::HudResolutionContext {
            in_battle: effective_snap.in_battle,
            vehicle: vehicle_preset,
            mode: effective_snap.effective_mode(),
            difficulty: effective_snap.resolved_mode.difficulty,
            in_squad: effective_snap.is_in_squad(),
        };
        hud_ws_ref.resolve_profile_stack(&res_ctx)
    };

    let render_opts = AtomicRenderOptions {
        studio_mode: studio_active,
        studio_show_hidden: studio.show_hidden_widgets,
        interactive_widgets: snap.edit_mode && !studio_active,
        simulator: studio_active.then_some(&studio.simulator),
    };

    let mut hit_map = render_atomic_profile_stack(
        ctx,
        &render_profiles,
        effective_snap,
        cfg_ref,
        minimap,
        atomic_runtime,
        lang,
        &render_opts,
        &mut result.actions,
    );

    if render_opts.interactive_widgets && !studio_active {
        for render_profile in &render_profiles {
            for node in &render_profile.nodes {
                if matches!(
                    node.content,
                    NodeContent::Widget(
                        WidgetKind::PreBattleSetupTable { .. }
                            | WidgetKind::PostBattleDebrief { .. }
                    )
                ) && let Some(&rect) = hit_map.rects.get(&node.id)
                {
                    result
                        .interactive_rects
                        .push(to_logical_rect(rect, ui_scale));
                }
            }
        }
    }

    if studio_active {
        if let Some(hud_ws) = hud_ws_mut {
            let time_sec = atomic_runtime.start_instant.elapsed().as_secs_f64();
            let studio_out = render_hud_studio(
                ctx,
                effective_snap,
                hud_ws,
                lang,
                &hit_map,
                &mut atomic_runtime.formula_cache,
                time_sec,
                &mut tabs.layout_editor,
                studio,
                &mut result.actions,
            );
            for r in studio_out.interactive_rects {
                result.interactive_rects.push(to_logical_rect(r, ui_scale));
            }
        }
    } else {
        if let Some((msg, expires_ms)) = &snap.hotkey_osd {
            let now_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            if *expires_ms > now_ms {
                let rem_ms = expires_ms.saturating_sub(now_ms).max(50);
                hit_map.next_ttl_repaint_ms = Some(
                    hit_map
                        .next_ttl_repaint_ms
                        .map_or(rem_ms, |prev| prev.min(rem_ms)),
                );
                egui::Area::new(egui::Id::new("hotkey_osd_pill"))
                    .anchor(egui::Align2::CENTER_TOP, [0.0, 48.0])
                    .order(egui::Order::Tooltip)
                    .interactable(false)
                    .show(ctx, |ui| {
                        let max_banner_w = (ctx.screen_rect().width() - 24.0).max(120.0);
                        ui.set_max_width(max_banner_w);
                        let r = panel_frame(cfg_ref.overlay.opacity.max(0.88)).show(ui, |ui| {
                            egui::Frame::new()
                                .fill(egui::Color32::TRANSPARENT)
                                .inner_margin(egui::Margin::symmetric(12, 5))
                                .show(ui, |ui| {
                                    wt_clip_ui_x(ui);
                                    ui.add(
                                        egui::Label::new(rt_accent(msg, 12.0, COLOR_GOLD)).wrap(),
                                    );
                                });
                        });
                        let rect = r.response.rect;
                        ui.painter().rect_filled(
                            egui::Rect::from_min_max(
                                rect.min,
                                egui::Pos2::new(rect.max.x, rect.min.y + 2.0),
                            ),
                            egui::CornerRadius::ZERO,
                            COLOR_GOLD,
                        );
                    });
            }
        }
        if !snap.edit_mode
            && !snap.in_battle
            && let Some(ver) = &snap.available_update_version
        {
            let st = &lang.text().settings;
            let text = if snap.update_required {
                format!("{} v{ver}", st.update_banner_required)
            } else {
                format!("{} v{ver}", st.update_banner_available)
            };
            let color = if snap.update_required {
                COLOR_DANGER
            } else {
                COLOR_GOLD
            };
            egui::Area::new(egui::Id::new("update_notice_banner"))
                .anchor(egui::Align2::CENTER_TOP, [0.0, 12.0])
                .interactable(false)
                .show(ctx, |ui| {
                    let max_banner_w = (ctx.screen_rect().width() - 24.0).max(120.0);
                    ui.set_max_width(max_banner_w);
                    let r = panel_frame(cfg_ref.overlay.opacity.max(0.88)).show(ui, |ui| {
                        egui::Frame::new()
                            .fill(egui::Color32::TRANSPARENT)
                            .inner_margin(egui::Margin::symmetric(12, 6))
                            .show(ui, |ui| {
                                wt_clip_ui_x(ui);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    ui.add(
                                        egui::Label::new(rt_accent(text, 12.0, color)).truncate(),
                                    );
                                    if let Some(edit_hk) = cfg_ref.hotkeys.display_edit_mode() {
                                        wt_keycap_badge(ui, &edit_hk, true, color);
                                        wt_widgets::paint_right_chevron(ui, COLOR_MUTED);
                                    }
                                    ui.add(
                                        egui::Label::new(rt_body(
                                            st.tab_updates,
                                            11.5,
                                            COLOR_MUTED,
                                        ))
                                        .truncate(),
                                    );
                                });
                            });
                    });
                    let rect = r.response.rect;
                    ui.painter().rect_filled(
                        egui::Rect::from_min_max(
                            rect.min,
                            egui::Pos2::new(rect.max.x, rect.min.y + 2.0),
                        ),
                        egui::CornerRadius::ZERO,
                        color,
                    );
                });
        }
        if snap.edit_mode
            && let (Some(cfg), Some(hud_ws)) = (cfg_mut, hud_ws_mut)
        {
            let edit_out = edit_mode::render_edit_mode(
                ctx,
                snap,
                cfg,
                hud_ws,
                lang,
                &mut tabs.settings_tab,
                &mut tabs.layout_editor,
                true,
                edit_state,
                &mut result.actions,
            );
            for r in edit_out.interactive_rects {
                result.interactive_rects.push(to_logical_rect(r, ui_scale));
            }
        }
    }

    hit_map
}

fn layout_changed(a: &HudLayoutPreset, b: &HudLayoutPreset) -> bool {
    pos_changed(a.hud_pos, b.hud_pos)
        || pos_changed(a.force_bar_pos, b.force_bar_pos)
        || pos_changed(a.scout_pos, b.scout_pos)
        || pos_changed(a.squad_pos, b.squad_pos)
        || pos_changed(a.toast_pos, b.toast_pos)
        || pos_changed(a.minimap_pos, b.minimap_pos)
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

fn ui_non_url_config_changed(a: &ClientConfig, b: &ClientConfig) -> bool {
    a.war_thunder.local_api_url != b.war_thunder.local_api_url
        || a.war_thunder.locale != b.war_thunder.locale
        || a.war_thunder.battle_poll_ms != b.war_thunder.battle_poll_ms
        || a.war_thunder.hangar_poll_ms != b.war_thunder.hangar_poll_ms
        || a.overlay.language != b.overlay.language
        || a.overlay.backend != b.overlay.backend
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
        || pos_changed(a.overlay.minimap_pos, b.overlay.minimap_pos)
        || (a.overlay.minimap_size - b.overlay.minimap_size).abs() > f32::EPSILON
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
        || a.hud.ground_alerts_only != b.hud.ground_alerts_only
        || a.hud.show_speed != b.hud.show_speed
        || a.hud.show_altitude != b.hud.show_altitude
        || a.hud.show_g_load != b.hud.show_g_load
        || a.hud.show_engine_temps != b.hud.show_engine_temps
        || a.hud.show_fuel != b.hud.show_fuel
        || a.hud.show_vehicle_systems != b.hud.show_vehicle_systems
        || a.hud.show_mission_objectives != b.hud.show_mission_objectives
        || a.hud.show_protection_log != b.hud.show_protection_log
        || a.hud.show_kill_feed != b.hud.show_kill_feed
        || a.hud.show_battle_chat != b.hud.show_battle_chat
        || a.hud.show_local_api_status != b.hud.show_local_api_status
        || a.squadron.show_force_bar != b.squadron.show_force_bar
        || a.squadron.show_scout_panel != b.squadron.show_scout_panel
        || a.squadron.show_positions != b.squadron.show_positions
        || a.squadron.show_ally_bar != b.squadron.show_ally_bar
        || a.squadron.show_minimap != b.squadron.show_minimap
        || a.squadron.show_ally_trails != b.squadron.show_ally_trails
        || a.squadron.show_detection_zones != b.squadron.show_detection_zones
        || a.squadron.show_spaa_rings != b.squadron.show_spaa_rings
        || a.squadron.show_tactical_toasts != b.squadron.show_tactical_toasts
        || a.squadron.show_hangar_panel != b.squadron.show_hangar_panel
        || a.squadron.share_self_telemetry != b.squadron.share_self_telemetry
        || a.squadron.share_local_wt_identity != b.squadron.share_local_wt_identity
        || a.audio.enabled != b.audio.enabled
        || (a.audio.volume - b.audio.volume).abs() > f32::EPSILON
        || a.audio.alert_critical != b.audio.alert_critical
        || a.audio.alert_action != b.audio.alert_action
        || a.audio.alert_commander_ping != b.audio.alert_commander_ping
        || a.hotkeys != b.hotkeys
        || a.capture.auto_capture_tab != b.capture.auto_capture_tab
        || a.capture.tab_hold_ms != b.capture.tab_hold_ms
        || a.capture.wayland_evdev_tab != b.capture.wayland_evdev_tab
        || a.startup.auto_launch_with_game != b.startup.auto_launch_with_game
        || a.startup.auto_close_with_game != b.startup.auto_close_with_game
        || a.updater.github_repo != b.updater.github_repo
        || a.updater.check_on_startup != b.updater.check_on_startup
        || a.updater.check_interval_minutes != b.updater.check_interval_minutes
        || a.updater.auto_apply_in_hangar != b.updater.auto_apply_in_hangar
        || a.backup != b.backup
        || a.privacy != b.privacy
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

#[cfg(test)]
mod tests {
    use super::*;
    use overlay_core::permissions::Permissions;
    use overlay_core::protocol::{
        AirApproachSummary, AirLoadoutRoleView, AllyStatus, ClanmateRadarEntry,
        CommanderActionKind, EnemyLiveStatus, EnemyPlayerForecast, EnemySquadronInfo,
        HangarChecklistIssue, HangarChecklistView, MemberSessionInfo, NormalizedMapPos,
        OpeningCircle, OpeningHorizonSummary, OpeningPositionSummary, OverlayBattleAllySummary,
        OverlayBattleStateView, OverlayCaptureZoneView, OverlayCommanderPingView,
        OverlayEnemyLiveView, OverlayPostBattleDebriefView, OverlayScoutView, OverlaySetupHintSeat,
        OverlaySetupHintsView, OverlayTacticalMapView, PlayerOpeningMarker, PredictedVehicle,
        QueueDensityView, ScoutState, SetupSummary, TacticalAdviceView, TacticalCallout,
        TacticalDetectionZone, TacticalGate, TacticalGridMeta, TacticalMapShape,
        TacticalRecommendation, TacticalSeverity, TacticalSpawnGeometry, TacticalZoneGeometry,
        VehicleClass, WtAccountStatus, ZoneOwner,
    };
    use overlay_core::state::ConnectionState;
    use overlay_core::tactical_map::WorldRect;
    use overlay_core::wt8111::{
        CaptureZoneSide, LocalAirfield, LocalCaptureZone, LocalMapInfo, LocalVehicleTelemetry,
        MapSpawnSide,
    };
    use std::collections::HashMap;

    #[allow(clippy::field_reassign_with_default)]
    fn rich_battle_snapshot(edit_mode: bool, in_battle: bool) -> AppSnapshot {
        let mut snap = AppSnapshot::default();
        snap.wt_connected = true;
        snap.wt_fonts_loaded = true;
        snap.in_battle = in_battle;
        snap.edit_mode = edit_mode;
        snap.manual_mode_override =
            Some(overlay_core::game_mode::GameModeCategory::SquadronRealistic);
        snap.recompute_resolved_mode();
        snap.connection = ConnectionState::Connected;
        snap.active_monitor_name = Some("DP-1".to_owned());
        snap.wt_monitor_name = Some("DP-1".to_owned());
        snap.member = Some(MemberSessionInfo {
            discord_user_id: "1".to_owned(),
            self_member_key: None,
            display_name: "player1".to_owned(),
            clan_tag: "SQDN1".to_owned(),
            wt_account: Some(WtAccountStatus {
                wt_user_id: "1001".to_owned(),
                nick: "player1".to_owned(),
                in_roster: true,
                roster_role: Some("commander".to_owned()),
                verified_via: Some("irc".to_owned()),
            }),
            known_wt_user_ids: Vec::new(),
            active_wt_account: None,
            permissions: Permissions::from_bits(u32::MAX),
            access_blocked_reason: None,
        });
        snap.telemetry = LocalVehicleTelemetry {
            valid: in_battle,
            army: Some("air".to_owned()),
            vehicle_name: Some("Su-30SM".to_owned()),
            vehicle_type: Some("su_30sm".to_owned()),
            ias_kmh: Some(892.0),
            tas_kmh: Some(1040.0),
            mach: Some(0.89),
            altitude_m: Some(3420.0),
            climb_ms: Some(24.0),
            specific_excess_power_ms: Some(31.0),
            g_load: Some(6.4),
            throttle_pct: Some(108.0),
            water_temp_c: Some(98.0),
            oil_temp_c: Some(107.0),
            fuel_kg: Some(1420.0),
            max_fuel_kg: Some(3800.0),
            fuel_remaining_sec: Some(492.0),
            compass_deg: Some(284.0),
            map_pos: Some(NormalizedMapPos { x: 0.34, y: 0.62 }),
            ..LocalVehicleTelemetry::default()
        };
        snap.map_info = Some(LocalMapInfo {
            valid: true,
            map_generation: 7,
            map_min: (-2048.0, -2048.0),
            map_max: (2048.0, 2048.0),
            grid_zero: (-800.0, 800.0),
            grid_size: (1600.0, 1600.0),
            grid_steps: (200.0, 200.0),
        });
        snap.airfields = vec![LocalAirfield {
            sx: 0.14,
            sy: 0.86,
            ex: 0.20,
            ey: 0.82,
            side: MapSpawnSide::Friendly,
        }];
        snap.capture_zones = vec![
            LocalCaptureZone {
                zone_id: Some(1),
                label: Some("A".to_owned()),
                label_code: Some(65),
                color: "#174DFF".to_owned(),
                color_rgb: Some([23, 77, 255]),
                side: CaptureZoneSide::Friendly,
                blink: 0,
                capture_progress: 1.0,
                capturing_side: CaptureZoneSide::Friendly,
                x: 0.40,
                y: 0.45,
                distance_m: Some(540.0),
                bearing_deg: Some(42),
            },
            LocalCaptureZone {
                zone_id: Some(2),
                label: Some("B".to_owned()),
                label_code: Some(66),
                color: "#fa0C00".to_owned(),
                color_rgb: Some([250, 12, 0]),
                side: CaptureZoneSide::Enemy,
                blink: 1,
                capture_progress: 0.62,
                capturing_side: CaptureZoneSide::Enemy,
                x: 0.50,
                y: 0.50,
                distance_m: Some(320.0),
                bearing_deg: Some(115),
            },
            LocalCaptureZone {
                zone_id: Some(3),
                label: Some("C".to_owned()),
                label_code: Some(67),
                color: "#ffFFFA".to_owned(),
                color_rgb: Some([255, 255, 250]),
                side: CaptureZoneSide::Unknown,
                blink: 0,
                capture_progress: 0.0,
                capturing_side: CaptureZoneSide::Unknown,
                x: 0.60,
                y: 0.55,
                distance_m: Some(890.0),
                bearing_deg: Some(188),
            },
        ];
        snap.battle_state = Some(OverlayBattleStateView {
            match_key: Some("m1".to_owned()),
            battle_elapsed_sec: 258,
            zones: vec![
                OverlayCaptureZoneView {
                    zone_key: "A".to_owned(),
                    label: Some("A".to_owned()),
                    owner: ZoneOwner::Friendly,
                    contested: false,
                    capture_progress: 1.0,
                    capturing_side: CaptureZoneSide::Friendly,
                    owned_elapsed_sec: Some(94),
                    contested_elapsed_sec: None,
                    attributed_capturer_nick: None,
                    attribution_tier: None,
                },
                OverlayCaptureZoneView {
                    zone_key: "B".to_owned(),
                    label: Some("B".to_owned()),
                    owner: ZoneOwner::Enemy,
                    contested: true,
                    capture_progress: 0.62,
                    capturing_side: CaptureZoneSide::Enemy,
                    owned_elapsed_sec: None,
                    contested_elapsed_sec: Some(14),
                    attributed_capturer_nick: None,
                    attribution_tier: None,
                },
                OverlayCaptureZoneView {
                    zone_key: "C".to_owned(),
                    label: Some("C".to_owned()),
                    owner: ZoneOwner::Neutral,
                    contested: false,
                    capture_progress: 0.0,
                    capturing_side: CaptureZoneSide::Unknown,
                    owned_elapsed_sec: None,
                    contested_elapsed_sec: None,
                    attributed_capturer_nick: None,
                    attribution_tier: None,
                },
            ],
            enemies: vec![
                OverlayEnemyLiveView {
                    row: 1,
                    user_id: "e1".to_owned(),
                    nick: "player6".to_owned(),
                    status: EnemyLiveStatus::Alive,
                    crit_elapsed_sec: None,
                    confirmed_vehicle_id: Some("f_15e".to_owned()),
                    confirmed_vehicle_name: Some("F-15E".to_owned()),
                    ground_only: false,
                    captures: 0,
                    air_kills: 1,
                    ground_kills: 0,
                    assists: 0,
                    deaths: 0,
                },
                OverlayEnemyLiveView {
                    row: 2,
                    user_id: "e2".to_owned(),
                    nick: "player7".to_owned(),
                    status: EnemyLiveStatus::Crit,
                    crit_elapsed_sec: Some(18),
                    confirmed_vehicle_id: None,
                    confirmed_vehicle_name: None,
                    ground_only: false,
                    captures: 0,
                    air_kills: 0,
                    ground_kills: 0,
                    assists: 0,
                    deaths: 0,
                },
                OverlayEnemyLiveView {
                    row: 3,
                    user_id: "e3".to_owned(),
                    nick: "player8".to_owned(),
                    status: EnemyLiveStatus::Dead,
                    crit_elapsed_sec: None,
                    confirmed_vehicle_id: Some("leopard_2a7v".to_owned()),
                    confirmed_vehicle_name: Some("Leopard 2A7V".to_owned()),
                    ground_only: true,
                    captures: 0,
                    air_kills: 0,
                    ground_kills: 0,
                    assists: 0,
                    deaths: 1,
                },
                OverlayEnemyLiveView {
                    row: 4,
                    user_id: "e4".to_owned(),
                    nick: "player9".to_owned(),
                    status: EnemyLiveStatus::Unspawned,
                    crit_elapsed_sec: None,
                    confirmed_vehicle_id: None,
                    confirmed_vehicle_name: None,
                    ground_only: false,
                    captures: 0,
                    air_kills: 0,
                    ground_kills: 0,
                    assists: 0,
                    deaths: 0,
                },
            ],
            ally_summary: OverlayBattleAllySummary {
                connected_count: 8,
                spawned_count: 7,
                unspawned_count: 1,
                alive_count: 6,
                dead_count: 1,
                alive_spaa_count: 1,
                alive_air_count: 2,
            },
            wants_flags_refresh: false,
            wants_flags_refresh_reason: None,
            enemy_flags_read: 8,
            recent_events: Vec::new(),
        });
        snap.scout_state = ScoutState::Ready;
        snap.scout_view = Some(OverlayScoutView {
            revision: 4,
            br_cap: Some(12.7),
            map_level: Some("Seversk-13".to_owned()),
            enemy_squadron: Some(EnemySquadronInfo {
                tag: "SQDN2".to_owned(),
                raw_tag: Some("=SQDN2=".to_owned()),
                rating: Some(24850),
                place: Some(7),
            }),
            enemy_flags: vec!["USA".to_owned(), "GER".to_owned(), "USSR".to_owned()],
            setup_summary: Some(SetupSummary {
                air: 3.1,
                spaa: 1.2,
                tank: 3.7,
                last_had_air: true,
            }),
            players: vec![
                EnemyPlayerForecast {
                    row: 0,
                    user_id: "e1".to_owned(),
                    nick: "player6".to_owned(),
                    probable_fake_name: None,
                    confirmed_vehicle: Some(PredictedVehicle {
                        id: "f_15e".to_owned(),
                        name: "F-15E".to_owned(),
                        cls: VehicleClass::Fighter,
                        br: Some(12.7),
                        chance: 1.0,
                    }),
                    class_chances: HashMap::new(),
                    top_vehicles: Vec::new(),
                    tags: Vec::new(),
                    entropy_bits: None,
                    hangar_age_sec: None,
                    air_role_probs: HashMap::new(),
                    top_air_role: Some("CAS".to_owned()),
                    top_ordnance_summary: Some("AGM".to_owned()),
                    threat_badges: vec!["ACE".to_owned()],
                    predicted_opening_sector: Some("B2".to_owned()),
                },
                EnemyPlayerForecast {
                    row: 1,
                    user_id: "e2".to_owned(),
                    nick: "player7".to_owned(),
                    probable_fake_name: None,
                    confirmed_vehicle: None,
                    class_chances: HashMap::new(),
                    top_vehicles: vec![
                        PredictedVehicle {
                            id: "pantsir_s1".to_owned(),
                            name: "Pantsir-S1".to_owned(),
                            cls: VehicleClass::Spaa,
                            br: Some(12.0),
                            chance: 0.78,
                        },
                        PredictedVehicle {
                            id: "t_80bvm".to_owned(),
                            name: "T-80BVM".to_owned(),
                            cls: VehicleClass::Tank,
                            br: Some(12.0),
                            chance: 0.18,
                        },
                    ],
                    tags: Vec::new(),
                    entropy_bits: None,
                    hangar_age_sec: None,
                    air_role_probs: HashMap::new(),
                    top_air_role: None,
                    top_ordnance_summary: None,
                    threat_badges: Vec::new(),
                    predicted_opening_sector: Some("E6".to_owned()),
                },
                EnemyPlayerForecast {
                    row: 2,
                    user_id: "e3".to_owned(),
                    nick: "player8".to_owned(),
                    probable_fake_name: None,
                    confirmed_vehicle: Some(PredictedVehicle {
                        id: "leopard_2a7v".to_owned(),
                        name: "Leopard 2A7V".to_owned(),
                        cls: VehicleClass::Tank,
                        br: Some(12.0),
                        chance: 1.0,
                    }),
                    class_chances: HashMap::new(),
                    top_vehicles: Vec::new(),
                    tags: Vec::new(),
                    entropy_bits: None,
                    hangar_age_sec: None,
                    air_role_probs: HashMap::new(),
                    top_air_role: None,
                    top_ordnance_summary: None,
                    threat_badges: Vec::new(),
                    predicted_opening_sector: Some("D5".to_owned()),
                },
                EnemyPlayerForecast {
                    row: 3,
                    user_id: "e4".to_owned(),
                    nick: "player9".to_owned(),
                    probable_fake_name: Some("player10".to_owned()),
                    confirmed_vehicle: None,
                    class_chances: HashMap::new(),
                    top_vehicles: vec![PredictedVehicle {
                        id: "ka_52".to_owned(),
                        name: "Ka-52".to_owned(),
                        cls: VehicleClass::Helicopter,
                        br: Some(12.0),
                        chance: 0.64,
                    }],
                    tags: Vec::new(),
                    entropy_bits: None,
                    hangar_age_sec: None,
                    air_role_probs: HashMap::new(),
                    top_air_role: Some("ATGM".to_owned()),
                    top_ordnance_summary: None,
                    threat_badges: Vec::new(),
                    predicted_opening_sector: Some("G4".to_owned()),
                },
            ],
            unread_count: 0,
            positions_summary: vec![OpeningPositionSummary {
                side: "NORTH".to_owned(),
                sectors: vec!["D5".to_owned(), "E4".to_owned(), "C3".to_owned()],
                air_approach: Some("NW high".to_owned()),
                circles: vec![
                    OpeningCircle {
                        x: 0.56,
                        y: 0.36,
                        radius_norm: 0.08,
                        probability: 0.72,
                        at_least_two: 0.41,
                        label: "E4".to_owned(),
                    },
                    OpeningCircle {
                        x: 0.38,
                        y: 0.42,
                        radius_norm: 0.07,
                        probability: 0.54,
                        at_least_two: 0.25,
                        label: "D4".to_owned(),
                    },
                ],
                map_size_meters: Some(1600),
                view: Some(WorldRect {
                    x0: -800.0,
                    z0: -800.0,
                    x1: 800.0,
                    z1: 800.0,
                }),
                horizons: vec![
                    OpeningHorizonSummary {
                        seconds: 60,
                        circles: vec![OpeningCircle {
                            x: 0.54,
                            y: 0.31,
                            radius_norm: 0.07,
                            probability: 0.68,
                            at_least_two: 0.32,
                            label: "E3".to_owned(),
                        }],
                        air_approaches: vec![AirApproachSummary {
                            cls: "F".to_owned(),
                            expected_players: 2.6,
                            sector: "NW".to_owned(),
                            chance: 0.64,
                        }],
                    },
                    OpeningHorizonSummary {
                        seconds: 90,
                        circles: vec![
                            OpeningCircle {
                                x: 0.56,
                                y: 0.36,
                                radius_norm: 0.08,
                                probability: 0.72,
                                at_least_two: 0.41,
                                label: "E4".to_owned(),
                            },
                            OpeningCircle {
                                x: 0.38,
                                y: 0.42,
                                radius_norm: 0.07,
                                probability: 0.54,
                                at_least_two: 0.25,
                                label: "D4".to_owned(),
                            },
                        ],
                        air_approaches: vec![AirApproachSummary {
                            cls: "F".to_owned(),
                            expected_players: 2.8,
                            sector: "NW".to_owned(),
                            chance: 0.71,
                        }],
                    },
                ],
                player_markers: vec![
                    PlayerOpeningMarker {
                        row: 0,
                        nick: "player6".to_owned(),
                        x: 0.24,
                        y: 0.26,
                        chance: 0.68,
                        label: "B2".to_owned(),
                    },
                    PlayerOpeningMarker {
                        row: 1,
                        nick: "player7".to_owned(),
                        x: 0.64,
                        y: 0.22,
                        chance: 0.74,
                        label: "E2".to_owned(),
                    },
                    PlayerOpeningMarker {
                        row: 2,
                        nick: "player8".to_owned(),
                        x: 0.52,
                        y: 0.46,
                        chance: 0.62,
                        label: "D4".to_owned(),
                    },
                ],
                air_approaches: vec![AirApproachSummary {
                    cls: "F".to_owned(),
                    expected_players: 2.8,
                    sector: "NW".to_owned(),
                    chance: 0.71,
                }],
            }],
            tactical_map: Some(OverlayTacticalMapView {
                mission: "seversk_13_Dom".to_owned(),
                level: "avg_soviet_suburban".to_owned(),
                title: Some("Seversk-13".to_owned()),
                own_team: Some("A".to_owned()),
                view: WorldRect {
                    x0: -800.0,
                    z0: -800.0,
                    x1: 800.0,
                    z1: 800.0,
                },
                grid: TacticalGridMeta {
                    zero_x: -800.0,
                    zero_z: 800.0,
                    step: 200.0,
                    show_cell_size: true,
                },
                zones: vec![
                    TacticalZoneGeometry {
                        letter: "A".to_owned(),
                        x: 0.28,
                        y: 0.44,
                        radius_norm: 0.036,
                    },
                    TacticalZoneGeometry {
                        letter: "B".to_owned(),
                        x: 0.50,
                        y: 0.50,
                        radius_norm: 0.036,
                    },
                    TacticalZoneGeometry {
                        letter: "C".to_owned(),
                        x: 0.72,
                        y: 0.56,
                        radius_norm: 0.036,
                    },
                ],
                spawns: vec![
                    TacticalSpawnGeometry {
                        side: "friendly".to_owned(),
                        kind: "tank".to_owned(),
                        x: 0.20,
                        y: 0.80,
                    },
                    TacticalSpawnGeometry {
                        side: "enemy".to_owned(),
                        kind: "tank".to_owned(),
                        x: 0.80,
                        y: 0.20,
                    },
                ],
                detection_zones: vec![
                    TacticalDetectionZone {
                        side: "friendly".to_owned(),
                        shape: TacticalMapShape::Circle {
                            x: 0.20,
                            y: 0.80,
                            r: 0.11,
                        },
                    },
                    TacticalDetectionZone {
                        side: "enemy".to_owned(),
                        shape: TacticalMapShape::Circle {
                            x: 0.80,
                            y: 0.20,
                            r: 0.11,
                        },
                    },
                ],
                allowed_areas: Vec::new(),
                kill_areas: Vec::new(),
            }),
            stat_shark_pending: false,
            feed_matches: 3,
            wants_flags_refresh: false,
        });
        snap.allies = vec![
            AllyStatus {
                display_name: "player1".to_owned(),
                wt_user_id: Some("1001".to_owned()),
                in_battle: true,
                is_squadmate: true,
                squad_source: Some("msquad".to_owned()),
                alive: true,
                vehicle_type: "air".to_owned(),
                vehicle_name: Some("Su-30SM".to_owned()),
                altitude_m: Some(3420.0),
                ias_kmh: Some(892.0),
                fuel_pct: Some(37),
                map_pos: Some(NormalizedMapPos { x: 0.34, y: 0.62 }),
                spawned: Some(true),
                ..AllyStatus::default()
            },
            AllyStatus {
                display_name: "player2".to_owned(),
                wt_user_id: Some("1002".to_owned()),
                in_battle: true,
                is_squadmate: true,
                squad_source: Some("map_geo".to_owned()),
                alive: true,
                vehicle_type: "tank".to_owned(),
                vehicle_name: Some("T-90M".to_owned()),
                ground_speed_kmh: Some(12.0),
                map_pos: Some(NormalizedMapPos { x: 0.44, y: 0.58 }),
                spawned: Some(true),
                is_repairing: true,
                repair_time_sec: Some(14),
                lws: true,
                ircm: true,
                first_stage_ammo: Some(2),
                damaged_modules: vec!["BREECH".to_owned(), "TRACK".to_owned()],
                critical_modules: vec!["BREECH".to_owned(), "TRACK".to_owned()],
                crew_current: Some(2),
                crew_total: Some(3),
                reload_remaining_sec: Some(4.2),
                reload_total_sec: Some(7.0),
                reload_auto_loader: true,
                kills: 2,
                ..AllyStatus::default()
            },
            AllyStatus {
                display_name: "player3".to_owned(),
                wt_user_id: Some("1003".to_owned()),
                in_battle: true,
                is_squadmate: true,
                squad_source: Some("msquad".to_owned()),
                alive: true,
                vehicle_type: "spaa".to_owned(),
                vehicle_name: Some("Pantsir-S1".to_owned()),
                ground_speed_kmh: Some(0.0),
                map_pos: Some(NormalizedMapPos { x: 0.25, y: 0.75 }),
                spawned: Some(true),
                crew_current: Some(3),
                crew_total: Some(3),
                gunner_down: true,
                gunner_time_sec: Some(7),
                ..AllyStatus::default()
            },
            AllyStatus {
                display_name: "player4".to_owned(),
                wt_user_id: Some("1004".to_owned()),
                in_battle: true,
                is_squadmate: false,
                alive: true,
                vehicle_type: "tank".to_owned(),
                in_spawn_screen: true,
                spawned: Some(false),
                ..AllyStatus::default()
            },
            AllyStatus {
                display_name: "player5".to_owned(),
                wt_user_id: Some("1005".to_owned()),
                in_battle: false,
                is_squadmate: true,
                squad_source: Some("msquad".to_owned()),
                alive: false,
                vehicle_type: "hangar".to_owned(),
                spawned: Some(false),
                ..AllyStatus::default()
            },
        ];
        snap.tactical_advice = Some(TacticalAdviceView {
            match_key: Some("m1".to_owned()),
            gate: TacticalGate::D,
            battle_elapsed_sec: 258,
            br_cap: Some(12.7),
            unspawned_ally_count: 1,
            recommendations: vec![TacticalRecommendation {
                id: "r1".to_owned(),
                gate: TacticalGate::C,
                severity: TacticalSeverity::Action,
                trigger: "enemy_cas".to_owned(),
                title: "Release SPAA reserve — enemy F-15E AGM confirmed".to_owned(),
                detail: "Keep Pantsir-S1 radar in TWS sector NW; cover Zone B assault.".to_owned(),
                same_nation_slotted_only: true,
                runway_takeoff_note: false,
                expires_at_ms: 0,
            }],
            callouts: vec![TacticalCallout {
                id: "c1".to_owned(),
                kind: "cap_contest".to_owned(),
                severity: TacticalSeverity::Critical,
                title: "ZONE B CONTESTED — ENEMY ADVANCE".to_owned(),
                detail: "2 ground units spotted near D5; smoke & crossfire from A.".to_owned(),
                created_at_ms: 0,
                expires_at_ms: 0,
            }],
            active_triggers: vec!["enemy_cas".to_owned()],
        });
        snap.last_commander_ping = Some(OverlayCommanderPingView {
            action: CommanderActionKind::Ping,
            actor_discord_user_id: "1".to_owned(),
            actor_display_name: "player1".to_owned(),
            match_key: Some("m1".to_owned()),
            decision_id: None,
            sector: Some("D5".to_owned()),
            note: Some("Concentrate fire on Pantsir-S1, then assault Zone B".to_owned()),
            map_pos: None,
            at_ms: 0,
        });
        snap.hangar_checklist = Some(HangarChecklistView {
            max_br: Some(12.7),
            ready: true,
            checked_at_ms: 0,
            issues: vec![HangarChecklistIssue {
                severity: TacticalSeverity::Action,
                code: "ordnance".to_owned(),
                vehicle_id: Some("su_30sm".to_owned()),
                message: "Verify Kh-38MT armament preset before queue".to_owned(),
            }],
            air_loadout_roles: vec![AirLoadoutRoleView {
                vehicle_id: "Su-30SM".to_owned(),
                role: "CAS".to_owned(),
                badge: "AGM".to_owned(),
                ordnance_tag: "Kh-38MT".to_owned(),
            }],
            queue_density: Some(QueueDensityView {
                sre_queued: Some(14),
                cluster: Some("EU/CIS".to_owned()),
            }),
            clanmates_online: vec![
                ClanmateRadarEntry {
                    nick: "player1".to_owned(),
                    status: "hangar".to_owned(),
                    source: "overlay".to_owned(),
                    has_overlay: true,
                },
                ClanmateRadarEntry {
                    nick: "player2".to_owned(),
                    status: "hangar".to_owned(),
                    source: "overlay".to_owned(),
                    has_overlay: true,
                },
            ],
        });
        snap.setup_hints = Some(OverlaySetupHintsView {
            decision_id: Some("dec-1".to_owned()),
            mode: "PSR MAX".to_owned(),
            max_br: Some(12.7),
            expected_win_prob: Some(0.684),
            expected_clan_psr_delta: Some(14.2),
            seats: vec![
                OverlaySetupHintSeat {
                    wt_user_id: Some("1001".to_owned()),
                    nick: "player1".to_owned(),
                    role: "CAP".to_owned(),
                    vehicle_id: Some("su_30sm".to_owned()),
                    vehicle_name: "Su-30SM".to_owned(),
                    is_reserve: false,
                    hangar_state: None,
                    has_overlay: true,
                },
                OverlaySetupHintSeat {
                    wt_user_id: Some("1002".to_owned()),
                    nick: "player2".to_owned(),
                    role: "MBT".to_owned(),
                    vehicle_id: Some("t_90m".to_owned()),
                    vehicle_name: "T-90M".to_owned(),
                    is_reserve: false,
                    hangar_state: None,
                    has_overlay: true,
                },
                OverlaySetupHintSeat {
                    wt_user_id: Some("1003".to_owned()),
                    nick: "player3".to_owned(),
                    role: "SPAA".to_owned(),
                    vehicle_id: Some("pantsir_s1".to_owned()),
                    vehicle_name: "Pantsir-S1".to_owned(),
                    is_reserve: true,
                    hangar_state: None,
                    has_overlay: false,
                },
            ],
            reslot_hints: Vec::new(),
            playbook_gate_b: Some("2 CAP high NW, 4 MBT split A/B".to_owned()),
            playbook_gate_c: Some(
                "Hold Pantsir-S1 in reserve until first enemy aircraft".to_owned(),
            ),
            nash_mix_summary: Some("60% air-heavy / 40% rapid ground assault".to_owned()),
            updated_at_ms: 0,
        });
        snap.post_battle_debrief = Some(OverlayPostBattleDebriefView {
            session_id: "598561a2000e9173".to_owned(),
            battle_summary: "WIN vs [SQDN2] · Seversk-13 (+18 PSR)".to_owned(),
            highlights: vec![
                "Air superiority secured at 01:45 (3–0 air victories)".to_owned(),
                "Reserve SPAA disrupted enemy CAS strike at 03:20".to_owned(),
            ],
            replay_timestamp_sec: Some(105),
            at_ms: 0,
        });
        snap
    }

    #[test]
    fn renders_all_war_thunder_ui_modes_and_tabs_without_panicking() {
        let ctx = egui::Context::default();
        theme::apply_hud_visuals(&ctx);
        if let Ok(font_dir) = std::env::var("WTBOT_OVERLAY_TEST_FONT_DIR")
            && let Some(loaded) =
                crate::wt_fonts::load_fonts_from_dir_for_test(std::path::Path::new(&font_dir))
        {
            ctx.set_fonts(loaded.build_egui_font_definitions());
            crate::wt_fonts::publish_fonts(loaded);
        } else {
            ctx.set_fonts(crate::wt_fonts::default_egui_font_definitions());
        }
        if let Ok(icons_dir) = std::env::var("WTBOT_OVERLAY_TEST_WT_ICONS_DIR")
            && let Some(loaded_atlas) =
                crate::wt_icons::load_icon_atlas_from_dir_for_test(std::path::Path::new(&icons_dir))
        {
            crate::wt_icons::publish_icon_atlas(loaded_atlas);
            crate::wt_icons::sync_egui_texture(&ctx);
        }

        let mut cfg = ClientConfig::default();
        let mut hud_ws = HudWorkspace::default();
        let mut tabs = UiTabState::default();
        let mut edit_state = EditModeState::default();
        let mut minimap = MiniMapState::new();
        let mut cmd_bar = CommanderBarState::default();
        let mut atomic_rt = AtomicHudRuntime::default();
        let mut studio = HudStudioState::default();

        // 1. Live Battle transparent overlay (atomic default profile)
        let battle_snap = rich_battle_snapshot(false, true);
        let mut res = FrameResult::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1920.0, 1080.0),
            )),
            ..egui::RawInput::default()
        };
        let out_battle = ctx.run(raw.clone(), |ctx| {
            let _ = render_transparent_overlay(
                ctx,
                &battle_snap,
                &mut cfg,
                &mut hud_ws,
                &mut tabs,
                &mut edit_state,
                &mut minimap,
                &mut atomic_rt,
                &mut studio,
                &mut res,
            );
        });
        assert_ne!(out_battle.shapes.len(), 0);

        // 2. Edit Mode across all 5 Settings tabs
        let edit_snap = rich_battle_snapshot(true, true);
        for tab in [
            SettingsTab::Overview,
            SettingsTab::HudLayout,
            SettingsTab::BattleAudio,
            SettingsTab::DisplayStartup,
            SettingsTab::Updates,
        ] {
            tabs.settings_tab = tab;
            tabs.layout_editor = false;
            let mut edit_res = FrameResult::default();
            let out = ctx.run(raw.clone(), |ctx| {
                let _ = render_transparent_overlay(
                    ctx,
                    &edit_snap,
                    &mut cfg,
                    &mut hud_ws,
                    &mut tabs,
                    &mut edit_state,
                    &mut minimap,
                    &mut atomic_rt,
                    &mut studio,
                    &mut edit_res,
                );
            });
            assert_ne!(out.shapes.len(), 0);
            assert!(
                !edit_res.interactive_rects.is_empty(),
                "edit mode must emit interactive rects for click-through routing"
            );
        }

        // 2b. Full Interactive HUD Studio Mode (Canvas + Top Toolbar + Palette + Inspector)
        tabs.layout_editor = true;
        studio.selected_ids = vec!["m_sep".to_owned()];
        studio.inspector_tab = hud_studio::StudioInspectorTab::Style;
        studio.expanded_color_key = Some("text_color".to_owned());
        let mut layout_res = FrameResult::default();
        let out_layout = ctx.run(raw.clone(), |ctx| {
            let _ = render_transparent_overlay(
                ctx,
                &edit_snap,
                &mut cfg,
                &mut hud_ws,
                &mut tabs,
                &mut edit_state,
                &mut minimap,
                &mut atomic_rt,
                &mut studio,
                &mut layout_res,
            );
        });
        assert_ne!(out_layout.shapes.len(), 0);
        assert!(
            layout_res.interactive_rects.len() >= 2,
            "HUD Studio must emit interactive rects for toolbar, drawers, and canvas"
        );
        tabs.layout_editor = false;

        // 2c. All 5 factory templates render cleanly without panicking
        for tmpl in overlay_core::hud_presets::builtin_templates() {
            hud_ws.profiles.push(tmpl.clone());
            hud_ws.active_profile_id = tmpl.id;
            let mut tmpl_res = FrameResult::default();
            let out = ctx.run(raw.clone(), |ctx| {
                let _ = render_transparent_overlay(
                    ctx,
                    &battle_snap,
                    &mut cfg,
                    &mut hud_ws,
                    &mut tabs,
                    &mut edit_state,
                    &mut minimap,
                    &mut atomic_rt,
                    &mut studio,
                    &mut tmpl_res,
                );
            });
            let _ = out;
        }
        hud_ws = HudWorkspace::default();

        // 3. Hangar transparent overlay
        let hangar_snap = rich_battle_snapshot(false, false);
        let mut hangar_res = FrameResult::default();
        let out_hangar = ctx.run(raw.clone(), |ctx| {
            let _ = render_transparent_overlay(
                ctx,
                &hangar_snap,
                &mut cfg,
                &mut hud_ws,
                &mut tabs,
                &mut edit_state,
                &mut minimap,
                &mut atomic_rt,
                &mut studio,
                &mut hangar_res,
            );
        });
        assert_ne!(out_hangar.shapes.len(), 0);

        // 3b. Non-SRE Random Ground RB transparent overlay & windowed workspace:
        // hides SRE hangar/scout/force widgets while keeping telemetry + premade squad + mode card.
        let mut rand_battle = rich_battle_snapshot(false, true);
        rand_battle.manual_mode_override =
            Some(overlay_core::game_mode::GameModeCategory::GroundRealistic);
        rand_battle.recompute_resolved_mode();
        let mut rand_hangar = rich_battle_snapshot(false, false);
        rand_hangar.manual_mode_override =
            Some(overlay_core::game_mode::GameModeCategory::GroundRealistic);
        rand_hangar.recompute_resolved_mode();
        let mut rand_res = FrameResult::default();
        let out_rand_hangar = ctx.run(raw.clone(), |ctx| {
            let _ = render_transparent_overlay(
                ctx,
                &rand_hangar,
                &mut cfg,
                &mut hud_ws,
                &mut tabs,
                &mut edit_state,
                &mut minimap,
                &mut atomic_rt,
                &mut studio,
                &mut rand_res,
            );
        });
        // Non-SRE hangar should render zero SRE hangar checklist/setup/queue widgets!
        assert_eq!(out_rand_hangar.shapes.len(), 0);
        for wtab in [WorkspaceTab::Battle, WorkspaceTab::HangarSetup] {
            tabs.workspace_tab = wtab;
            let mut win_res = FrameResult::default();
            let out_win = ctx.run(raw.clone(), |ctx| {
                render_windowed_workspace(
                    ctx,
                    if wtab == WorkspaceTab::Battle {
                        &rand_battle
                    } else {
                        &rand_hangar
                    },
                    &mut cfg,
                    &mut hud_ws,
                    &mut tabs,
                    &mut edit_state,
                    &mut minimap,
                    &mut cmd_bar,
                    &mut win_res,
                );
            });
            assert_ne!(out_win.shapes.len(), 0);
        }

        // 4. Windowed 2nd-monitor Commander Workspace across all 3 tabs
        for wtab in [
            WorkspaceTab::Battle,
            WorkspaceTab::HangarSetup,
            WorkspaceTab::TelemetryLog,
        ] {
            tabs.workspace_tab = wtab;
            let mut win_res = FrameResult::default();
            let out = ctx.run(raw.clone(), |ctx| {
                render_windowed_workspace(
                    ctx,
                    &battle_snap,
                    &mut cfg,
                    &mut hud_ws,
                    &mut tabs,
                    &mut edit_state,
                    &mut minimap,
                    &mut cmd_bar,
                    &mut win_res,
                );
            });
            assert_ne!(out.shapes.len(), 0);
        }

        // Optional offscreen wgpu PNG visual dump for design audit when requested via env var
        if let Ok(dump_dir) = std::env::var("WTBOT_OVERLAY_VISUAL_DUMP_DIR") {
            let dump_path = std::path::Path::new(&dump_dir);
            let _ = std::fs::create_dir_all(dump_path);
            render_offscreen_audit_pngs(dump_path, &cfg);
        }
    }

    fn render_offscreen_audit_pngs(out_dir: &std::path::Path, cfg_template: &ClientConfig) {
        struct AuditScenario {
            filename: &'static str,
            w: u32,
            h: u32,
            edit_mode: bool,
            layout_editor: bool,
            in_battle: bool,
            windowed: bool,
            settings_tab: SettingsTab,
            workspace_tab: WorkspaceTab,
            ground_tank: bool,
        }

        let instance = wgpu::Instance::default();
        let Some(adapter) =
            block_on_simple(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: None,
                force_fallback_adapter: false,
            }))
            .or_else(|| {
                block_on_simple(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: None,
                    force_fallback_adapter: true,
                }))
            })
        else {
            return;
        };
        let Ok((device, queue)) = block_on_simple(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("audit-device"),
                required_features: wgpu::Features::empty(),
                required_limits:
                    wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
            },
            None,
        )) else {
            return;
        };

        // Use `Rgba8Unorm` (matching production `egui_wgpu::preferred_framebuffer_format`) so
        // offscreen visual audits exercise the exact same `fs_main_gamma_framebuffer` +
        // `PreMultiplied` Wayland/DWM compositing path as the live overlay.
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let mut egui_renderer = egui_wgpu::Renderer::new(&device, format, None, 1, false);
        let ctx = egui::Context::default();
        theme::apply_hud_visuals(&ctx);
        if let Ok(font_dir) = std::env::var("WTBOT_OVERLAY_TEST_FONT_DIR")
            && let Some(loaded) =
                crate::wt_fonts::load_fonts_from_dir_for_test(std::path::Path::new(&font_dir))
        {
            ctx.set_fonts(loaded.build_egui_font_definitions());
            crate::wt_fonts::publish_fonts(loaded);
        } else {
            ctx.set_fonts(crate::wt_fonts::default_egui_font_definitions());
        }
        if let Ok(icons_dir) = std::env::var("WTBOT_OVERLAY_TEST_WT_ICONS_DIR")
            && let Some(loaded_atlas) =
                crate::wt_icons::load_icon_atlas_from_dir_for_test(std::path::Path::new(&icons_dir))
        {
            crate::wt_icons::publish_icon_atlas(loaded_atlas);
            crate::wt_icons::sync_egui_texture(&ctx);
        }

        let scenarios = [
            AuditScenario {
                filename: "01_battle_hud.png",
                w: 1920,
                h: 1080,
                edit_mode: false,
                layout_editor: false,
                in_battle: true,
                windowed: false,
                settings_tab: SettingsTab::Overview,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: false,
            },
            AuditScenario {
                filename: "02_edit_settings.png",
                w: 1920,
                h: 1080,
                edit_mode: true,
                layout_editor: false,
                in_battle: false,
                windowed: false,
                settings_tab: SettingsTab::Overview,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: false,
            },
            AuditScenario {
                filename: "02b_edit_hud_layout.png",
                w: 1920,
                h: 1080,
                edit_mode: true,
                layout_editor: false,
                in_battle: false,
                windowed: false,
                settings_tab: SettingsTab::HudLayout,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: false,
            },
            AuditScenario {
                filename: "02c_edit_battle_audio.png",
                w: 1920,
                h: 1080,
                edit_mode: true,
                layout_editor: false,
                in_battle: false,
                windowed: false,
                settings_tab: SettingsTab::BattleAudio,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: false,
            },
            AuditScenario {
                filename: "02d_edit_display_startup.png",
                w: 1920,
                h: 1080,
                edit_mode: true,
                layout_editor: false,
                in_battle: false,
                windowed: false,
                settings_tab: SettingsTab::DisplayStartup,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: false,
            },
            AuditScenario {
                filename: "02e_edit_updates.png",
                w: 1920,
                h: 1080,
                edit_mode: true,
                layout_editor: false,
                in_battle: false,
                windowed: false,
                settings_tab: SettingsTab::Updates,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: false,
            },
            AuditScenario {
                filename: "02f_edit_signed_out.png",
                w: 1920,
                h: 1080,
                edit_mode: true,
                layout_editor: false,
                in_battle: false,
                windowed: false,
                settings_tab: SettingsTab::Overview,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: true,
            },
            AuditScenario {
                filename: "02g_hud_layout_editor.png",
                w: 1920,
                h: 1080,
                edit_mode: true,
                layout_editor: true,
                in_battle: false,
                windowed: false,
                settings_tab: SettingsTab::HudLayout,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: false,
            },
            AuditScenario {
                filename: "02h_edit_hotkeys.png",
                w: 1920,
                h: 1080,
                edit_mode: true,
                layout_editor: false,
                in_battle: false,
                windowed: false,
                settings_tab: SettingsTab::Hotkeys,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: false,
            },
            AuditScenario {
                filename: "02i_edit_settings_ru.png",
                w: 1920,
                h: 1080,
                edit_mode: true,
                layout_editor: false,
                in_battle: false,
                windowed: false,
                settings_tab: SettingsTab::HudLayout,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: false,
            },
            AuditScenario {
                filename: "02j_hud_studio_overview.png",
                w: 1920,
                h: 1080,
                edit_mode: true,
                layout_editor: true,
                in_battle: false,
                windowed: false,
                settings_tab: SettingsTab::HudLayout,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: false,
            },
            AuditScenario {
                filename: "02k_hud_studio_ru.png",
                w: 1920,
                h: 1080,
                edit_mode: true,
                layout_editor: true,
                in_battle: false,
                windowed: false,
                settings_tab: SettingsTab::HudLayout,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: false,
            },
            AuditScenario {
                filename: "03_hangar_card.png",
                w: 1440,
                h: 900,
                edit_mode: false,
                layout_editor: false,
                in_battle: false,
                windowed: false,
                settings_tab: SettingsTab::Overview,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: false,
            },
            AuditScenario {
                filename: "04_windowed_workspace.png",
                w: 1440,
                h: 900,
                edit_mode: false,
                layout_editor: false,
                in_battle: true,
                windowed: true,
                settings_tab: SettingsTab::Overview,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: false,
            },
            AuditScenario {
                filename: "04b_windowed_hangar.png",
                w: 1440,
                h: 900,
                edit_mode: false,
                layout_editor: false,
                in_battle: false,
                windowed: true,
                settings_tab: SettingsTab::Overview,
                workspace_tab: WorkspaceTab::HangarSetup,
                ground_tank: false,
            },
            AuditScenario {
                filename: "04c_windowed_telemetry.png",
                w: 1440,
                h: 900,
                edit_mode: false,
                layout_editor: false,
                in_battle: true,
                windowed: true,
                settings_tab: SettingsTab::Overview,
                workspace_tab: WorkspaceTab::TelemetryLog,
                ground_tank: true,
            },
            AuditScenario {
                filename: "05_ground_hud.png",
                w: 1920,
                h: 1080,
                edit_mode: false,
                layout_editor: false,
                in_battle: true,
                windowed: false,
                settings_tab: SettingsTab::Overview,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: true,
            },
            AuditScenario {
                filename: "06_air_rb_pro.png",
                w: 1920,
                h: 1080,
                edit_mode: false,
                layout_editor: false,
                in_battle: true,
                windowed: false,
                settings_tab: SettingsTab::Overview,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: false,
            },
            AuditScenario {
                filename: "07_ground_minimal.png",
                w: 1920,
                h: 1080,
                edit_mode: false,
                layout_editor: false,
                in_battle: true,
                windowed: false,
                settings_tab: SettingsTab::Overview,
                workspace_tab: WorkspaceTab::Battle,
                ground_tank: true,
            },
        ];

        for sc in scenarios {
            let (filename, w, h, edit_mode, in_battle, windowed) = (
                sc.filename,
                sc.w,
                sc.h,
                sc.edit_mode,
                sc.in_battle,
                sc.windowed,
            );
            let mut cfg = cfg_template.clone();
            let mut snap = rich_battle_snapshot(edit_mode, in_battle);
            if !in_battle {
                snap.battle_state = None;
                snap.scout_view = None;
                snap.tactical_advice = None;
                snap.last_commander_ping = None;
                snap.allies.clear();
            }
            if sc.ground_tank {
                snap.telemetry.army = Some("tank".to_owned());
                snap.telemetry.vehicle_type = Some("ussr_t_90m_2020".to_owned());
                snap.telemetry.vehicle_name = Some("T-90M".to_owned());
                snap.telemetry.ias_kmh = None;
                snap.telemetry.mach = None;
                snap.telemetry.altitude_m = None;
                snap.telemetry.climb_ms = None;
                snap.telemetry.specific_excess_power_ms = None;
                snap.telemetry.g_load = None;
                snap.telemetry.throttle_pct = None;
                snap.telemetry.ground_speed_kmh = Some(48.0);
                snap.telemetry.gear = Some(5);
                snap.telemetry.cruise_control = Some(3);
                snap.telemetry.rpm = Some(1980.0);
                snap.telemetry.crew_current = Some(2);
                snap.telemetry.crew_total = Some(3);
                snap.telemetry.first_stage_ammo = Some(14);
                snap.telemetry.stabilizer = Some(true);
                snap.telemetry.lws = Some(true);
                snap.telemetry.ircm = Some(false);
                snap.telemetry.burns = false;
                snap.telemetry.is_repairing = true;
                snap.telemetry.repair_time_sec = Some(14.0);
                snap.telemetry.damaged_modules = vec!["BREECH".to_owned(), "TRACK".to_owned()];
            }
            if filename == "02f_edit_signed_out.png" {
                snap.member = None;
                snap.connection = ConnectionState::Disconnected;
                snap.battle_state = None;
                snap.scout_view = None;
                snap.tactical_advice = None;
                snap.last_commander_ping = None;
                snap.allies.clear();
                snap.capture_zones.clear();
                snap.hangar_checklist = None;
                snap.setup_hints = None;
                snap.post_battle_debrief = None;
                cfg.overlay.opacity = 0.55;
            }
            if filename == "02g_hud_layout_editor.png"
                || filename == "02j_hud_studio_overview.png"
                || filename == "02k_hud_studio_ru.png"
            {
                snap.hangar_checklist = None;
                snap.setup_hints = None;
                snap.post_battle_debrief = None;
            }
            if filename == "02i_edit_settings_ru.png" || filename == "02k_hud_studio_ru.png" {
                cfg.overlay.language = overlay_core::i18n::UiLanguageSetting::Fixed(
                    overlay_core::i18n::UiLanguage::Ru,
                );
            }
            let mut tabs = UiTabState {
                settings_tab: sc.settings_tab,
                workspace_tab: sc.workspace_tab,
                layout_editor: sc.layout_editor,
            };
            let mut edit_state = EditModeState::default();
            let mut minimap = MiniMapState::new();
            let mut cmd = CommanderBarState::default();
            let mut atomic_rt = AtomicHudRuntime::default();
            let mut studio = HudStudioState::default();
            let mut hud_ws = HudWorkspace::default();
            if filename == "06_air_rb_pro.png" {
                hud_ws.active_profile_id = "air_rb_pro".to_owned();
            } else if filename == "07_ground_minimal.png" {
                hud_ws.active_profile_id = "ground_minimal".to_owned();
            } else if filename == "02g_hud_layout_editor.png" || filename == "02k_hud_studio_ru.png"
            {
                studio.selected_ids = vec!["m_sep".to_owned()];
                studio.inspector_tab = hud_studio::StudioInspectorTab::Style;
                studio.expanded_color_key = Some("text_color".to_owned());
            }
            let mut f_res = FrameResult::default();
            // Run 3 frames advancing time so egui Area fade-in & anchor sizes settle cleanly.
            let mut last_out = None;
            for pass in 0..3 {
                let raw = egui::RawInput {
                    time: Some(f64::from(pass) * 0.5),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        #[allow(clippy::cast_precision_loss)]
                        egui::vec2(w as f32, h as f32),
                    )),
                    ..egui::RawInput::default()
                };
                let out = ctx.run(raw, |ctx| {
                    if windowed {
                        render_windowed_workspace(
                            ctx,
                            &snap,
                            &mut cfg,
                            &mut hud_ws,
                            &mut tabs,
                            &mut edit_state,
                            &mut minimap,
                            &mut cmd,
                            &mut f_res,
                        );
                    } else {
                        let _ = render_transparent_overlay(
                            ctx,
                            &snap,
                            &mut cfg,
                            &mut hud_ws,
                            &mut tabs,
                            &mut edit_state,
                            &mut minimap,
                            &mut atomic_rt,
                            &mut studio,
                            &mut f_res,
                        );
                    }
                });
                for (id, delta) in &out.textures_delta.set {
                    egui_renderer.update_texture(&device, &queue, *id, delta);
                }
                if pass < 2 {
                    for id in &out.textures_delta.free {
                        egui_renderer.free_texture(id);
                    }
                } else {
                    last_out = Some(out);
                }
            }
            let Some(out) = last_out else { continue };
            let clipped = ctx.tessellate(out.shapes, out.pixels_per_point);

            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("audit-target"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("audit-encoder"),
            });
            let screen = ScreenDescriptor {
                size_in_pixels: [w, h],
                pixels_per_point: out.pixels_per_point,
            };
            egui_renderer.update_buffers(&device, &queue, &mut encoder, &clipped, &screen);

            let clear = if windowed {
                wgpu::Color {
                    r: 0.063,
                    g: 0.082,
                    b: 0.106,
                    a: 1.0,
                }
            } else {
                wgpu::Color::TRANSPARENT
            };
            {
                let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("audit-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(clear),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                });
                let mut pass = pass.forget_lifetime();
                egui_renderer.render(&mut pass, &clipped, &screen);
            }

            let unpadded_bpr = w * 4;
            let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
            let padded_bpr = unpadded_bpr.div_ceil(align) * align;
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("audit-readback"),
                size: u64::from(padded_bpr) * u64::from(h),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buf,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(padded_bpr),
                        rows_per_image: Some(h),
                    },
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit(std::iter::once(encoder.finish()));
            for id in &out.textures_delta.free {
                egui_renderer.free_texture(id);
            }

            let slice = buf.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
            device.poll(wgpu::Maintain::Wait);
            if rx.recv().ok().and_then(Result::ok).is_some() {
                let mapped = slice.get_mapped_range();
                let mut rgba = Vec::with_capacity((w * h * 4) as usize);
                for row in 0..h as usize {
                    let start = row * padded_bpr as usize;
                    rgba.extend_from_slice(&mapped[start..start + unpadded_bpr as usize]);
                }
                drop(mapped);
                buf.unmap();
                if let Some(img) = image::RgbaImage::from_raw(w, h, rgba) {
                    let _ = img.save(out_dir.join(filename));
                }
            }
        }
    }

    #[test]
    fn renders_all_ui_modes_and_tabs_in_every_supported_language() {
        let ctx = egui::Context::default();
        ctx.set_fonts(crate::wt_fonts::default_egui_font_definitions());

        for &lang in UiLanguage::ALL {
            let mut cfg = ClientConfig::default();
            cfg.overlay.language = overlay_core::i18n::UiLanguageSetting::Fixed(lang);
            let mut hud_ws = HudWorkspace::default();
            let mut minimap = MiniMapState::new();
            let mut cmd = CommanderBarState::default();
            let mut atomic_rt = AtomicHudRuntime::default();
            let mut studio = HudStudioState::default();
            let mut edit_state = EditModeState::default();

            let raw = || egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1920.0, 1080.0),
                )),
                ..egui::RawInput::default()
            };

            // 1. Settings modal across all 6 tabs (including Hotkeys with expanded drawer & recording)
            let snap_edit = rich_battle_snapshot(true, true);
            for tab in [
                SettingsTab::Overview,
                SettingsTab::HudLayout,
                SettingsTab::Hotkeys,
                SettingsTab::BattleAudio,
                SettingsTab::DisplayStartup,
                SettingsTab::BackupShare,
                SettingsTab::Updates,
            ] {
                if tab == SettingsTab::Hotkeys {
                    if let Some(b) = cfg.hotkeys.bindings.first_mut() {
                        b.extra_chords = vec!["J+K".to_owned(), "Ctrl+Shift+A+S".to_owned()];
                    }
                    edit_state.hotkeys.expanded_binding_id =
                        Some(overlay_core::hotkeys::CORE_ID_EDIT_MODE.to_owned());
                    edit_state.hotkeys.renaming = Some((
                        overlay_core::hotkeys::CORE_ID_TOGGLE_VISIBILITY.to_owned(),
                        "Custom Visibility".to_owned(),
                        false,
                    ));
                }
                let mut tabs = UiTabState {
                    settings_tab: tab,
                    workspace_tab: WorkspaceTab::Battle,
                    layout_editor: false,
                };
                let mut res = FrameResult::default();
                let out = ctx.run(raw(), |ctx| {
                    let _ = render_transparent_overlay(
                        ctx,
                        &snap_edit,
                        &mut cfg,
                        &mut hud_ws,
                        &mut tabs,
                        &mut edit_state,
                        &mut minimap,
                        &mut atomic_rt,
                        &mut studio,
                        &mut res,
                    );
                });
                assert_ne!(out.shapes.len(), 0);
            }

            // 2. Full HUD Studio in this language
            studio.selected_ids = vec!["m_sep".to_owned()];
            let mut studio_tabs = UiTabState {
                settings_tab: SettingsTab::HudLayout,
                workspace_tab: WorkspaceTab::Battle,
                layout_editor: true,
            };
            let mut res = FrameResult::default();
            let out_studio = ctx.run(raw(), |ctx| {
                let _ = render_transparent_overlay(
                    ctx,
                    &snap_edit,
                    &mut cfg,
                    &mut hud_ws,
                    &mut studio_tabs,
                    &mut edit_state,
                    &mut minimap,
                    &mut atomic_rt,
                    &mut studio,
                    &mut res,
                );
            });
            assert_ne!(out_studio.shapes.len(), 0);

            // 3. Windowed companion workspace across all 3 tabs
            let snap_win = rich_battle_snapshot(false, true);
            for ws_tab in [
                WorkspaceTab::Battle,
                WorkspaceTab::HangarSetup,
                WorkspaceTab::TelemetryLog,
            ] {
                let mut tabs = UiTabState {
                    settings_tab: SettingsTab::Overview,
                    workspace_tab: ws_tab,
                    layout_editor: false,
                };
                let mut res = FrameResult::default();
                let out_win = ctx.run(raw(), |ctx| {
                    render_windowed_workspace(
                        ctx,
                        &snap_win,
                        &mut cfg,
                        &mut hud_ws,
                        &mut tabs,
                        &mut edit_state,
                        &mut minimap,
                        &mut cmd,
                        &mut res,
                    );
                });
                assert_ne!(out_win.shapes.len(), 0);
            }
        }
    }

    #[test]
    fn settings_modal_and_studio_chrome_keep_invariant_geometry_without_jumps() {
        let ctx = egui::Context::default();
        theme::apply_hud_visuals(&ctx);
        ctx.set_fonts(crate::wt_fonts::default_egui_font_definitions());

        // Zero implicit egui animations so panels/popups/scrollbars never flash or fade-blink.
        assert_eq!(ctx.style().animation_time, 0.0);
        assert!(!ctx.style().spacing.scroll.floating);

        let raw = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1920.0, 1080.0),
            )),
            ..egui::RawInput::default()
        };

        // 1. Settings modal geometry must be strictly invariant across all 6 tabs in every language.
        for &lang in UiLanguage::ALL {
            let mut cfg = ClientConfig::default();
            cfg.overlay.language = overlay_core::i18n::UiLanguageSetting::Fixed(lang);
            let mut hud_ws = HudWorkspace::default();
            let mut edit_state = EditModeState::default();
            let mut minimap = MiniMapState::new();
            let mut atomic_rt = AtomicHudRuntime::default();
            let mut studio = HudStudioState::default();
            let snap_edit = rich_battle_snapshot(true, false);

            let mut baseline_rect: Option<InteractiveRect> = None;
            for tab in [
                SettingsTab::Overview,
                SettingsTab::HudLayout,
                SettingsTab::Hotkeys,
                SettingsTab::BattleAudio,
                SettingsTab::DisplayStartup,
                SettingsTab::BackupShare,
                SettingsTab::Updates,
            ] {
                let mut tabs = UiTabState {
                    settings_tab: tab,
                    workspace_tab: WorkspaceTab::Battle,
                    layout_editor: false,
                };
                let mut res = FrameResult::default();
                let _ = ctx.run(raw(), |ctx| {
                    let _ = render_transparent_overlay(
                        ctx,
                        &snap_edit,
                        &mut cfg,
                        &mut hud_ws,
                        &mut tabs,
                        &mut edit_state,
                        &mut minimap,
                        &mut atomic_rt,
                        &mut studio,
                        &mut res,
                    );
                });
                let modal_r = *res
                    .interactive_rects
                    .last()
                    .expect("settings modal must emit its bounding rect");
                assert!(
                    (modal_r.width - 760.0).abs() <= 1.0 && (modal_r.height - 552.0).abs() <= 1.0,
                    "settings modal overflowed fixed 760x552 shell on {tab:?} ({lang:?}): {modal_r:?}"
                );
                if let Some(base) = baseline_rect {
                    assert!(
                        (modal_r.x - base.x).abs() <= 0.5
                            && (modal_r.y - base.y).abs() <= 0.5
                            && (modal_r.width - base.width).abs() <= 0.5
                            && (modal_r.height - base.height).abs() <= 0.5,
                        "settings modal jumped on {tab:?} ({lang:?}): base={base:?} got={modal_r:?}"
                    );
                } else {
                    baseline_rect = Some(modal_r);
                }
            }
        }

        // 2. HUD Studio toolbar must stay single-row and strictly invariant when selection changes,
        // and Library/Inspector default placement must clear the top Force Bar (y >= 140).
        for &lang in UiLanguage::ALL {
            let mut cfg = ClientConfig::default();
            cfg.overlay.language = overlay_core::i18n::UiLanguageSetting::Fixed(lang);
            let mut hud_ws = HudWorkspace::default();
            let mut edit_state = EditModeState::default();
            let mut minimap = MiniMapState::new();
            let mut atomic_rt = AtomicHudRuntime::default();
            let mut studio = HudStudioState::default();
            let snap_edit = rich_battle_snapshot(true, true);
            let mut tabs = UiTabState {
                settings_tab: SettingsTab::HudLayout,
                workspace_tab: WorkspaceTab::Battle,
                layout_editor: true,
            };

            let mut prev_toolbar: Option<InteractiveRect> = None;
            for sel in [
                Vec::new(),
                vec!["m_sep".to_owned()],
                vec!["m_sep".to_owned(), "m_vy".to_owned()],
            ] {
                studio.selected_ids = sel;
                // Run 3 passes so egui Area sizing and `last_toolbar_size` centering settle cleanly
                // after a language switch (including on headless Linux fallback fonts).
                let mut last_res = FrameResult::default();
                for _ in 0..3 {
                    let mut res = FrameResult::default();
                    let _ = ctx.run(raw(), |ctx| {
                        let _ = render_transparent_overlay(
                            ctx,
                            &snap_edit,
                            &mut cfg,
                            &mut hud_ws,
                            &mut tabs,
                            &mut edit_state,
                            &mut minimap,
                            &mut atomic_rt,
                            &mut studio,
                            &mut res,
                        );
                    });
                    last_res = res;
                }
                assert!(last_res.interactive_rects.len() >= 3);
                let tb = last_res.interactive_rects[0];
                let lib_r = last_res.interactive_rects[1];
                let insp_r = last_res.interactive_rects[2];
                assert!(
                    tb.height <= 42.0,
                    "HUD Studio toolbar wrapped onto multiple rows ({lang:?}): {tb:?}"
                );
                assert!(
                    lib_r.y >= 140.0 && insp_r.y >= 140.0,
                    "HUD Studio panels overlapped top Force Bar ({lang:?}): lib={lib_r:?} insp={insp_r:?}"
                );
                if let Some(prev) = prev_toolbar {
                    assert!(
                        (tb.x - prev.x).abs() <= 1.0 && (tb.width - prev.width).abs() <= 1.0,
                        "HUD Studio toolbar shifted width/position on selection change ({lang:?}): prev={prev:?} got={tb:?}"
                    );
                } else {
                    prev_toolbar = Some(tb);
                }
            }
        }

        // 3. Interactive widget controls keep exact width invariance across state flips.
        let mut seg_w_before = 0.0_f32;
        let mut seg_w_after = 0.0_f32;
        let mut chip_w_before = 0.0_f32;
        let mut chip_w_after = 0.0_f32;
        let mut tab_w_before = 0.0_f32;
        let mut tab_w_after = 0.0_f32;

        let _ = ctx.run(raw(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut cur = 0_u8;
                let opts = [(0_u8, "Overlay", false), (1, "Windowed", false)];
                seg_w_before = ui
                    .scope(|ui| {
                        wt_widgets::wt_segmented_control(ui, &mut cur, &opts);
                    })
                    .response
                    .rect
                    .width();
                cur = 1;
                seg_w_after = ui
                    .scope(|ui| {
                        wt_widgets::wt_segmented_control(ui, &mut cur, &opts);
                    })
                    .response
                    .rect
                    .width();

                let mut flag = false;
                chip_w_before = ui
                    .scope(|ui| {
                        wt_widgets::wt_toggle_chip(ui, &mut flag, "Critical");
                    })
                    .response
                    .rect
                    .width();
                flag = true;
                chip_w_after = ui
                    .scope(|ui| {
                        wt_widgets::wt_toggle_chip(ui, &mut flag, "Critical");
                    })
                    .response
                    .rect
                    .width();

                tab_w_before = ui
                    .scope(|ui| {
                        wt_widgets::wt_tab_button(ui, false, "Hangar & Setup", None);
                    })
                    .response
                    .rect
                    .width();
                tab_w_after = ui
                    .scope(|ui| {
                        wt_widgets::wt_tab_button(ui, true, "Hangar & Setup", None);
                    })
                    .response
                    .rect
                    .width();
            });
        });

        assert!(
            (seg_w_before - seg_w_after).abs() <= 0.01,
            "segmented control shifted width on selection: {seg_w_before} vs {seg_w_after}"
        );
        assert!(
            (chip_w_before - chip_w_after).abs() <= 0.01,
            "toggle chip shifted width on toggle: {chip_w_before} vs {chip_w_after}"
        );
        assert!(
            (tab_w_before - tab_w_after).abs() <= 0.01,
            "tab button shifted width on select: {tab_w_before} vs {tab_w_after}"
        );
    }

    #[test]
    fn force_update_in_battle_renders_in_settings_and_windowed_modes() {
        let mut snap = rich_battle_snapshot(true, true);
        snap.available_update_version = Some("9.9.9".to_owned());
        let mut cfg = ClientConfig::default();
        let mut ws = HudWorkspace::default();
        let mut edit_state = EditModeState::default();
        let mut minimap = MiniMapState::new();
        let mut commander = CommanderBarState::default();
        let mut tabs = UiTabState {
            settings_tab: SettingsTab::Updates,
            workspace_tab: WorkspaceTab::Battle,
            layout_editor: false,
        };
        for lang in [UiLanguage::En, UiLanguage::Ru] {
            cfg.overlay.language = overlay_core::i18n::UiLanguageSetting::Fixed(lang);
            let ctx = egui::Context::default();
            theme::apply_hud_visuals(&ctx);
            ctx.set_fonts(crate::wt_fonts::default_egui_font_definitions());
            let mut actions = Vec::new();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    let _ = edit_mode::render_edit_mode(
                        ctx,
                        &snap,
                        &mut cfg,
                        &mut ws,
                        lang,
                        &mut tabs.settings_tab,
                        &mut tabs.layout_editor,
                        true,
                        &mut edit_state,
                        &mut actions,
                    );
                },
            );
            let mut res = FrameResult::default();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    render_windowed_workspace(
                        ctx,
                        &snap,
                        &mut cfg,
                        &mut ws,
                        &mut tabs,
                        &mut edit_state,
                        &mut minimap,
                        &mut commander,
                        &mut res,
                    );
                },
            );
        }
    }

    #[test]
    fn force_update_in_battle_hidden_when_already_up_to_date() {
        let mut snap = rich_battle_snapshot(true, true);
        snap.in_battle = true;
        snap.available_update_version = None;
        snap.manual_update_required = false;
        let mut cfg = ClientConfig::default();
        let mut ws = HudWorkspace::default();
        let mut edit_state = EditModeState::default();
        let mut tabs = UiTabState {
            settings_tab: SettingsTab::Updates,
            workspace_tab: WorkspaceTab::Battle,
            layout_editor: false,
        };
        for lang in [UiLanguage::En, UiLanguage::Ru] {
            cfg.overlay.language = overlay_core::i18n::UiLanguageSetting::Fixed(lang);
            let ctx = egui::Context::default();
            theme::apply_hud_visuals(&ctx);
            ctx.set_fonts(crate::wt_fonts::default_egui_font_definitions());
            let mut actions = Vec::new();
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    let _ = edit_mode::render_edit_mode(
                        ctx,
                        &snap,
                        &mut cfg,
                        &mut ws,
                        lang,
                        &mut tabs.settings_tab,
                        &mut tabs.layout_editor,
                        true,
                        &mut edit_state,
                        &mut actions,
                    );
                },
            );
            let rendered_texts: Vec<String> = out
                .shapes
                .iter()
                .filter_map(|cs| match &cs.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            let forbidden = lang.text().settings.force_update_in_battle;
            assert!(
                !rendered_texts.iter().any(|t| t.contains(forbidden)),
                "force update button '{forbidden}' must NOT render in battle when up to date (lang={lang:?})"
            );
        }
    }

    #[test]
    fn studio_workspace_undo_redo_and_settings_undo_redo_and_backup_ui_work() {
        // 1. Settings modal undo/redo reverts config & workspace edits cleanly.
        let mut cfg = ClientConfig::default();
        let mut ws = HudWorkspace::default();
        let mut edit_state = EditModeState::default();
        edit_state.sync_settings_baseline(&cfg, &ws);
        let orig_scale = cfg.overlay.ui_scale;
        cfg.overlay.ui_scale = 1.35;
        edit_state.commit_settings_history(&cfg, &ws);
        assert_eq!(edit_state.settings_undo.len(), 1);
        assert!(edit_state.undo_settings(&mut cfg, &mut ws));
        assert!((cfg.overlay.ui_scale - orig_scale).abs() < f32::EPSILON);
        assert!(edit_state.redo_settings(&mut cfg, &mut ws));
        assert!((cfg.overlay.ui_scale - 1.35).abs() < f32::EPSILON);

        // 2. HUD Studio workspace-wide undo/redo even recovers a deleted profile!
        let mut studio = HudStudioState::default();
        let mut ws_studio = HudWorkspace::default();
        let initial_profiles = ws_studio.profiles.len();
        ws_studio.create_blank_profile("Custom Preset");
        assert_eq!(ws_studio.profiles.len(), initial_profiles + 1);
        let snap = rich_battle_snapshot(true, true);
        let hit_map = atomic_renderer::FrameHitMap::default();
        let mut formula_cache = telemetry_ctx::FormulaCache::default();
        let mut layout_editor = true;
        let ctx = egui::Context::default();
        theme::apply_hud_visuals(&ctx);
        ctx.set_fonts(crate::wt_fonts::default_egui_font_definitions());
        let mut actions = Vec::new();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                let _ = render_hud_studio(
                    ctx,
                    &snap,
                    &mut ws_studio,
                    UiLanguage::Ru,
                    &hit_map,
                    &mut formula_cache,
                    0.0,
                    &mut layout_editor,
                    &mut studio,
                    &mut actions,
                );
            },
        );
        // Simulate deleting the newly created profile on the next frame, then undoing with workspace undo.
        ws_studio.profiles.pop();
        ws_studio.sanitize();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                let _ = render_hud_studio(
                    ctx,
                    &snap,
                    &mut ws_studio,
                    UiLanguage::Ru,
                    &hit_map,
                    &mut formula_cache,
                    1.0,
                    &mut layout_editor,
                    &mut studio,
                    &mut actions,
                );
            },
        );
        assert_eq!(ws_studio.profiles.len(), initial_profiles);
        assert!(studio.undo_workspace(&mut ws_studio));
        assert_eq!(ws_studio.profiles.len(), initial_profiles + 1);
        assert!(studio.redo_workspace(&mut ws_studio));
        assert_eq!(ws_studio.profiles.len(), initial_profiles);

        // 3. Backup & Share tab renders both Manual and Auto sections cleanly in EN and RU.
        let mut backup_snap = rich_battle_snapshot(true, true);
        backup_snap.available_backups = vec![
            overlay_core::storage::BackupEntry {
                kind: overlay_core::storage::BackupKind::Manual,
                reason: overlay_core::storage::BackupReason::Manual,
                label: Some("Tournament".to_owned()),
                file_name: "manual-1735512345678-001.json".to_owned(),
                path: std::path::PathBuf::from("backups/manual/manual-1735512345678-001.json"),
                size_bytes: 24_576,
                created_unix_ms: 1_735_512_345_678,
                summary: overlay_core::storage::BackupContentsSummary::from_runtime(&cfg, &ws),
                content_sha256: None,
                legacy_root: false,
            },
            overlay_core::storage::BackupEntry {
                kind: overlay_core::storage::BackupKind::Auto,
                reason: overlay_core::storage::BackupReason::AutoEdit,
                label: None,
                file_name: "auto-1735512399999-002-edit.json".to_owned(),
                path: std::path::PathBuf::from("backups/auto/auto-1735512399999-002-edit.json"),
                size_bytes: 24_576,
                created_unix_ms: 1_735_512_399_999,
                summary: overlay_core::storage::BackupContentsSummary::from_runtime(&cfg, &ws),
                content_sha256: None,
                legacy_root: false,
            },
        ];
        let mut tabs = UiTabState {
            settings_tab: SettingsTab::BackupShare,
            workspace_tab: WorkspaceTab::Battle,
            layout_editor: false,
        };
        for lang in [UiLanguage::En, UiLanguage::Ru] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    let _ = edit_mode::render_edit_mode(
                        ctx,
                        &backup_snap,
                        &mut cfg,
                        &mut ws,
                        lang,
                        &mut tabs.settings_tab,
                        &mut tabs.layout_editor,
                        true,
                        &mut edit_state,
                        &mut actions,
                    );
                },
            );
        }
    }

    #[test]
    fn all_ui_views_have_zero_text_overflow_or_collision_in_all_languages() {
        #[derive(Debug, Clone)]
        struct TextBox {
            text: String,
            rect: egui::Rect,
            clip: egui::Rect,
        }

        fn collect_texts(shape: &egui::Shape, clip: egui::Rect, out: &mut Vec<TextBox>) {
            match shape {
                egui::Shape::Text(ts) => {
                    let s = ts.galley.job.text.trim();
                    if !s.is_empty() {
                        // Use exact glyph `mesh_bounds` so `horizontal_wrapped` `first_row_indent`
                        // never produces false-positive overlaps at the row's left margin.
                        let bounds = if ts.galley.mesh_bounds.is_finite()
                            && ts.galley.mesh_bounds.width() > 0.0
                        {
                            ts.galley.mesh_bounds
                        } else {
                            ts.galley.rect
                        };
                        let r = bounds.translate(ts.pos.to_vec2());
                        out.push(TextBox {
                            text: s.to_owned(),
                            rect: r,
                            clip,
                        });
                    }
                }
                egui::Shape::Vec(v) => {
                    for s in v {
                        collect_texts(s, clip, out);
                    }
                }
                _ => {}
            }
        }

        fn inspect_frame(
            scene: &str,
            lang: UiLanguage,
            screen: egui::Rect,
            shapes: &[egui::epaint::ClippedShape],
            check_overlaps: bool,
            issues: &mut Vec<String>,
        ) {
            let mut texts = Vec::new();
            for cs in shapes {
                collect_texts(&cs.shape, cs.clip_rect, &mut texts);
            }
            // Deduplicate shadow/halo copies (same text within 2.5px)
            let mut dedup: Vec<TextBox> = Vec::new();
            for tb in texts {
                let is_dup = dedup.iter().any(|prev| {
                    prev.text == tb.text
                        && (prev.rect.min.x - tb.rect.min.x).abs() <= 2.5
                        && (prev.rect.min.y - tb.rect.min.y).abs() <= 2.5
                });
                if !is_dup {
                    dedup.push(tb);
                }
            }

            // 1. Horizontal clip overflow or screen overflow (check ALL rows, even scrolled vertically)
            for tb in &dedup {
                let over_r = tb.rect.max.x - tb.clip.max.x;
                let over_l = tb.clip.min.x - tb.rect.min.x;
                if over_r > 1.5 || over_l > 1.5 {
                    issues.push(format!(
                        "[CLIP_X] {scene} ({lang:?}): {:?} rect=({:.1}..{:.1}, y={:.1}) clip_x=({:.1}..{:.1}) over_l={over_l:.1} over_r={over_r:.1}",
                        tb.text, tb.rect.min.x, tb.rect.max.x, tb.rect.min.y, tb.clip.min.x, tb.clip.max.x
                    ));
                }
                if tb.rect.max.x > screen.max.x + 1.5 || tb.rect.min.x < screen.min.x - 1.5 {
                    issues.push(format!(
                        "[SCREEN_X] {scene} ({lang:?}): {:?} rect=({:.1}..{:.1}) screen_x=({:.1}..{:.1})",
                        tb.text, tb.rect.min.x, tb.rect.max.x, screen.min.x, screen.max.x
                    ));
                }
            }

            // 2. Text-to-text collisions within the same view
            if check_overlaps {
                for i in 0..dedup.len() {
                    for j in (i + 1)..dedup.len() {
                        let a = &dedup[i];
                        let b = &dedup[j];
                        let ra = a.rect.intersect(a.clip);
                        let rb = b.rect.intersect(b.clip);
                        let inter = ra.intersect(rb);
                        if inter.width() > 2.5 && inter.height() > 4.0 {
                            issues.push(format!(
                                "[OVERLAP] {scene} ({lang:?}): {:?} ({:.1}..{:.1}, y={:.1}..{:.1}) <-> {:?} ({:.1}..{:.1}, y={:.1}..{:.1}) inter={:.1}x{:.1}",
                                a.text, ra.min.x, ra.max.x, ra.min.y, ra.max.y,
                                b.text, rb.min.x, rb.max.x, rb.min.y, rb.max.y,
                                inter.width(), inter.height()
                            ));
                        }
                    }
                }
            }
        }

        let mut issues = Vec::new();
        let screen_1080 = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1920.0, 1080.0));
        let screen_720 = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let screen_compact = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let screen_1024 = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1024.0, 700.0));

        for (font_name, font_defs) in crate::wt_fonts::test_font_variants() {
            let ctx = egui::Context::default();
            theme::apply_hud_visuals(&ctx);
            ctx.set_fonts(font_defs);

            // Use a SINGLE context and live-switch En -> Ru -> En -> Ru to verify zero stale cached sizes.
            let mut cfg = ClientConfig::default();
            cfg.server.url = "https://wtbot.example.com".to_owned();
            cfg.server.session_token = "wto_test_token".to_owned();
            let mut hud_ws = HudWorkspace::default();
            let mut minimap = MiniMapState::new();
            let mut cmd = CommanderBarState::default();
            let mut atomic_rt = AtomicHudRuntime::default();
            let mut studio = HudStudioState::default();
            let mut edit_state = EditModeState {
                last_saved_at: Some(std::time::Instant::now()),
                ..Default::default()
            };

            let switch_cycle = if font_name == "system_default" {
                &[
                    UiLanguage::En,
                    UiLanguage::Ru,
                    UiLanguage::En,
                    UiLanguage::Ru,
                ][..]
            } else {
                &[UiLanguage::En, UiLanguage::Ru][..]
            };
            for &lang in switch_cycle {
                cfg.overlay.language = overlay_core::i18n::UiLanguageSetting::Fixed(lang);
                studio.on_language_changed();

                let mut snap_edit = rich_battle_snapshot(true, true);
                snap_edit.available_update_version = Some("0.17.0".to_owned());
                if let Some(m) = snap_edit.member.as_mut() {
                    m.wt_account = None;
                }
                snap_edit.available_backups = vec![overlay_core::storage::BackupEntry {
                    kind: overlay_core::storage::BackupKind::Manual,
                    reason: overlay_core::storage::BackupReason::Manual,
                    label: Some("Tournament".to_owned()),
                    file_name: "manual-1735512345678-001.json".to_owned(),
                    path: std::path::PathBuf::from("backups/manual/manual-1735512345678-001.json"),
                    size_bytes: 24_576,
                    created_unix_ms: 1_735_512_345_678,
                    summary: overlay_core::storage::BackupContentsSummary::from_runtime(
                        &cfg, &hud_ws,
                    ),
                    content_sha256: None,
                    legacy_root: false,
                }];

                // 1. Settings modal across all 7 tabs at BOTH 1080p and compact 800x600
                for (sname, scr) in [("1080p", screen_1080), ("800x600", screen_compact)] {
                    edit_state.modal_pos = None;
                    for tab in [
                        SettingsTab::Overview,
                        SettingsTab::HudLayout,
                        SettingsTab::Hotkeys,
                        SettingsTab::BattleAudio,
                        SettingsTab::DisplayStartup,
                        SettingsTab::BackupShare,
                        SettingsTab::Updates,
                    ] {
                        if tab == SettingsTab::Hotkeys {
                            edit_state.hotkeys.expanded_binding_id =
                                Some(overlay_core::hotkeys::CORE_ID_EDIT_MODE.to_owned());
                        } else {
                            edit_state.hotkeys.expanded_binding_id = None;
                        }
                        let mut tabs = UiTabState {
                            settings_tab: tab,
                            workspace_tab: WorkspaceTab::Battle,
                            layout_editor: false,
                        };
                        let mut out = None;
                        for _ in 0..2 {
                            let mut res = FrameResult::default();
                            let raw = egui::RawInput {
                                screen_rect: Some(scr),
                                ..Default::default()
                            };
                            out = Some(ctx.run(raw, |ctx| {
                                let _ = edit_mode::render_edit_mode(
                                    ctx,
                                    &snap_edit,
                                    &mut cfg,
                                    &mut hud_ws,
                                    lang,
                                    &mut tabs.settings_tab,
                                    &mut tabs.layout_editor,
                                    true,
                                    &mut edit_state,
                                    &mut res.actions,
                                );
                            }));
                        }
                        inspect_frame(
                            &format!("Settings::{sname}::{tab:?}"),
                            lang,
                            scr,
                            &out.unwrap().shapes,
                            true,
                            &mut issues,
                        );
                    }
                }

                // 2. HUD Studio chrome across selection modes, inspector tabs, left tabs, and 1080p/720p
                studio.shortcuts_modal_open = false;
                studio.json_modal_open = false;
                studio.show_simulator = false;
                let sample_selections: Vec<(&str, Vec<String>)> = vec![
                    ("None", vec![]),
                    ("Multi", vec!["m_sep".into(), "m_vy".into()]),
                    ("Metric", vec!["m_sep".into()]),
                ];
                for (sel_name, sel_ids) in &sample_selections {
                    studio.selected_ids = sel_ids.clone();
                    studio.left_tab = hud_studio::StudioLeftTab::Widgets;
                    for itab in [
                        hud_studio::StudioInspectorTab::Data,
                        hud_studio::StudioInspectorTab::Style,
                        hud_studio::StudioInspectorTab::Layout,
                        hud_studio::StudioInspectorTab::Rules,
                    ] {
                        studio.inspector_tab = itab;
                        let mut layout_ed = true;
                        let mut actions = Vec::new();
                        let hit_map = atomic_renderer::FrameHitMap::default();
                        let mut out = None;
                        for _ in 0..2 {
                            let raw = egui::RawInput {
                                screen_rect: Some(screen_1080),
                                ..Default::default()
                            };
                            out = Some(ctx.run(raw, |ctx| {
                                let _ = hud_studio::render_hud_studio(
                                    ctx,
                                    &snap_edit,
                                    &mut hud_ws,
                                    lang,
                                    &hit_map,
                                    &mut atomic_rt.formula_cache,
                                    1.0,
                                    &mut layout_ed,
                                    &mut studio,
                                    &mut actions,
                                );
                            }));
                        }
                        inspect_frame(
                            &format!("StudioChrome::{sel_name}::{itab:?}"),
                            lang,
                            screen_1080,
                            &out.unwrap().shapes,
                            true,
                            &mut issues,
                        );
                    }
                }

                // Studio left tabs at 1080p & 720p (toolbar must stay strictly inside 1280px screen)
                studio.selected_ids = vec!["m_sep".into()];
                studio.inspector_tab = hud_studio::StudioInspectorTab::Data;
                for ltab in [
                    hud_studio::StudioLeftTab::Widgets,
                    hud_studio::StudioLeftTab::Templates,
                    hud_studio::StudioLeftTab::Layers,
                ] {
                    studio.left_tab = ltab;
                    for (sname, scr) in [("1080p", screen_1080), ("720p", screen_720)] {
                        let mut layout_ed = true;
                        let mut actions = Vec::new();
                        let hit_map = atomic_renderer::FrameHitMap::default();
                        let mut out = None;
                        for _ in 0..2 {
                            let raw = egui::RawInput {
                                screen_rect: Some(scr),
                                ..Default::default()
                            };
                            out = Some(ctx.run(raw, |ctx| {
                                let _ = hud_studio::render_hud_studio(
                                    ctx,
                                    &snap_edit,
                                    &mut hud_ws,
                                    lang,
                                    &hit_map,
                                    &mut atomic_rt.formula_cache,
                                    1.0,
                                    &mut layout_ed,
                                    &mut studio,
                                    &mut actions,
                                );
                            }));
                        }
                        inspect_frame(
                            &format!("StudioChrome::{sname}::{ltab:?}"),
                            lang,
                            scr,
                            &out.unwrap().shapes,
                            true,
                            &mut issues,
                        );
                    }
                }

                // Studio Live Simulator + Shortcuts modal + JSON modal (checked for CLIP_X / SCREEN_X)
                studio.show_simulator = true;
                studio.shortcuts_modal_open = true;
                {
                    let mut layout_ed = true;
                    let mut actions = Vec::new();
                    let hit_map = atomic_renderer::FrameHitMap::default();
                    let raw = egui::RawInput {
                        screen_rect: Some(screen_720),
                        ..Default::default()
                    };
                    let out = ctx.run(raw, |ctx| {
                        let _ = hud_studio::render_hud_studio(
                            ctx,
                            &snap_edit,
                            &mut hud_ws,
                            lang,
                            &hit_map,
                            &mut atomic_rt.formula_cache,
                            1.0,
                            &mut layout_ed,
                            &mut studio,
                            &mut actions,
                        );
                    });
                    inspect_frame(
                        "StudioChrome::720p::SimAndShortcuts",
                        lang,
                        screen_720,
                        &out.shapes,
                        false,
                        &mut issues,
                    );
                }
                studio.show_simulator = false;
                studio.shortcuts_modal_open = false;

                // Studio Zen floating pill at 720p
                studio.zen_mode = true;
                {
                    let mut layout_ed = true;
                    let mut actions = Vec::new();
                    let hit_map = atomic_renderer::FrameHitMap::default();
                    let raw = egui::RawInput {
                        screen_rect: Some(screen_720),
                        ..Default::default()
                    };
                    let out = ctx.run(raw, |ctx| {
                        let _ = hud_studio::render_hud_studio(
                            ctx,
                            &snap_edit,
                            &mut hud_ws,
                            lang,
                            &hit_map,
                            &mut atomic_rt.formula_cache,
                            1.0,
                            &mut layout_ed,
                            &mut studio,
                            &mut actions,
                        );
                    });
                    inspect_frame(
                        "StudioChrome::720p::ZenPill",
                        lang,
                        screen_720,
                        &out.shapes,
                        true,
                        &mut issues,
                    );
                }
                studio.zen_mode = false;

                // 3. Windowed workspace across all 3 tabs at 1280x720 and 1024x700
                let mut snap_win = rich_battle_snapshot(false, true);
                snap_win.available_update_version = Some("0.17.0".to_owned());
                for (sname, scr) in [("1280x720", screen_720), ("1024x700", screen_1024)] {
                    for ws_tab in [
                        WorkspaceTab::Battle,
                        WorkspaceTab::HangarSetup,
                        WorkspaceTab::TelemetryLog,
                    ] {
                        let mut tabs = UiTabState {
                            settings_tab: SettingsTab::Overview,
                            workspace_tab: ws_tab,
                            layout_editor: false,
                        };
                        let mut out = None;
                        for _ in 0..2 {
                            let mut res = FrameResult::default();
                            let raw = egui::RawInput {
                                screen_rect: Some(scr),
                                ..Default::default()
                            };
                            out = Some(ctx.run(raw, |ctx| {
                                render_windowed_workspace(
                                    ctx,
                                    &snap_win,
                                    &mut cfg,
                                    &mut hud_ws,
                                    &mut tabs,
                                    &mut edit_state,
                                    &mut minimap,
                                    &mut cmd,
                                    &mut res,
                                );
                            }));
                        }
                        inspect_frame(
                            &format!("Windowed::{sname}::{ws_tab:?}"),
                            lang,
                            scr,
                            &out.unwrap().shapes,
                            true,
                            &mut issues,
                        );
                    }
                }

                // 4. Transparent Overlay HUD in battle & hangar
                for (hname, in_battle) in [("Battle", true), ("Hangar", false)] {
                    let mut snap_hud = rich_battle_snapshot(false, in_battle);
                    snap_hud.available_update_version = Some("0.17.0".to_owned());
                    let mut tabs = UiTabState::default();
                    let mut out = None;
                    for _ in 0..2 {
                        let mut res = FrameResult::default();
                        let raw = egui::RawInput {
                            screen_rect: Some(screen_1080),
                            ..Default::default()
                        };
                        out = Some(ctx.run(raw, |ctx| {
                            let _ = render_transparent_overlay(
                                ctx,
                                &snap_hud,
                                &mut cfg,
                                &mut hud_ws,
                                &mut tabs,
                                &mut edit_state,
                                &mut minimap,
                                &mut atomic_rt,
                                &mut studio,
                                &mut res,
                            );
                        }));
                    }
                    inspect_frame(
                        &format!("OverlayHUD::{font_name}::{hname}"),
                        lang,
                        screen_1080,
                        &out.unwrap().shapes,
                        true,
                        &mut issues,
                    );
                }
            }
        }

        let unique: std::collections::BTreeSet<String> = issues.into_iter().collect();
        assert!(
            unique.is_empty(),
            "detected {} i18n text overflow/clipping/collision issues:\n{}",
            unique.len(),
            unique.into_iter().collect::<Vec<_>>().join("\n")
        );
    }

    #[test]
    fn universal_text_containment_holds_under_adversarial_long_strings_and_tiny_nodes() {
        #[derive(Debug, Clone)]
        struct TextBox {
            text: String,
            rect: egui::Rect,
            clip: egui::Rect,
        }

        fn collect_texts(shape: &egui::Shape, clip: egui::Rect, out: &mut Vec<TextBox>) {
            match shape {
                egui::Shape::Text(ts) => {
                    let s = ts.galley.job.text.trim();
                    if !s.is_empty() {
                        let bounds = if ts.galley.mesh_bounds.is_finite()
                            && ts.galley.mesh_bounds.width() > 0.0
                        {
                            ts.galley.mesh_bounds
                        } else {
                            ts.galley.rect
                        };
                        let r = bounds.translate(ts.pos.to_vec2());
                        out.push(TextBox {
                            text: s.to_owned(),
                            rect: r,
                            clip,
                        });
                    }
                }
                egui::Shape::Vec(v) => {
                    for s in v {
                        collect_texts(s, clip, out);
                    }
                }
                _ => {}
            }
        }

        fn check_visual_containment(
            scene: &str,
            lang: UiLanguage,
            screen: egui::Rect,
            shapes: &[egui::epaint::ClippedShape],
            strict_unclipped_x: bool,
            issues: &mut Vec<String>,
        ) {
            let mut texts = Vec::new();
            for cs in shapes {
                collect_texts(&cs.shape, cs.clip_rect, &mut texts);
            }
            for tb in &texts {
                let vis = tb.rect.intersect(tb.clip);
                if vis.width() <= 0.0 || vis.height() <= 0.0 {
                    continue;
                }
                if vis.max.x > screen.max.x + 1.5 || vis.min.x < screen.min.x - 1.5 {
                    issues.push(format!(
                        "[SCREEN_X] {scene} ({lang:?}): {:?} vis_x=({:.1}..{:.1}) screen_x=({:.1}..{:.1})",
                        tb.text, vis.min.x, vis.max.x, screen.min.x, screen.max.x
                    ));
                }
                if strict_unclipped_x
                    && !tb
                        .text
                        .starts_with("https://very-long-squadron-overlay-host.")
                {
                    let over_r = tb.rect.max.x - tb.clip.max.x;
                    let over_l = tb.clip.min.x - tb.rect.min.x;
                    if over_r > 2.0 || over_l > 2.0 {
                        issues.push(format!(
                            "[CLIP_X] {scene} ({lang:?}): {:?} rect=({:.1}..{:.1}) clip=({:.1}..{:.1}) over_l={over_l:.1} over_r={over_r:.1}",
                            tb.text, tb.rect.min.x, tb.rect.max.x, tb.clip.min.x, tb.clip.max.x
                        ));
                    }
                }
            }
        }

        let mut issues = Vec::new();
        for (_font_name, font_defs) in crate::wt_fonts::test_font_variants() {
            let ctx = egui::Context::default();
            theme::apply_hud_visuals(&ctx);
            ctx.set_fonts(font_defs);

            let mut cfg = ClientConfig::default();
            cfg.server.url =
                "https://very-long-squadron-overlay-host.example.com/custom/endpoint".to_owned();
            cfg.server.session_token = "wto_test_token".to_owned();
            let mut hud_ws = HudWorkspace::default();
            let mut minimap = MiniMapState::new();
            let mut cmd = CommanderBarState::default();
            let mut atomic_rt = AtomicHudRuntime::default();
            let mut studio = HudStudioState::default();
            let mut edit_state = EditModeState::default();

            // Build an adversarial snapshot with extreme-length player nicks, vehicles, callouts,
            // hangar issues, debrief lines, kill-feed lines, and OSD/backup labels.
            let mut snap = rich_battle_snapshot(false, true);
            snap.available_update_version = Some("0.99.9-beta.superlongversion".to_owned());
            snap.hotkey_osd = Some((
            "HUD Profile Switched: Ultra Long Custom Squadron Tactical Layout Preset v42 (Air/Ground)"
                .to_owned(),
            u64::MAX,
        ));
            snap.recent_hud_lines = vec![
            "UltraLongEnemyCommanderName999 (Flakpanzerkampfwagen 38(t) Gepard 1A2) destroyed FriendlySquadronLeaderWithLongName (Leopard 2A7HU) from 2450m"
                .to_owned(),
        ];
            if let Some(sv) = snap.scout_view.as_mut() {
                if let Some(sq) = sv.enemy_squadron.as_mut() {
                    sq.tag = "EXTREME_LONG_TAG".to_owned();
                    sq.raw_tag = Some("=EXTREME_LONG_SQUADRON_TAG=".to_owned());
                }
                for p in &mut sv.players {
                    p.nick = "VeryLongEnemyPlayerCallsign_0123456789".to_owned();
                    p.probable_fake_name = Some("DisguisedAltNick99".to_owned());
                    p.top_ordnance_summary = Some("6x Kh-38ML + 2x R-77-1 + 4x FAB-500".to_owned());
                    if let Some(cv) = p.confirmed_vehicle.as_mut() {
                        cv.name = "Flakpanzerkampfwagen 38(t) Gepard 1A2 LongVariant".to_owned();
                    }
                    for tv in &mut p.top_vehicles {
                        tv.name = "Pz.Kpfw. VI Ausf. B (H) mit 10.5cm KwK L/68".to_owned();
                    }
                }
            }
            for ally in &mut snap.allies {
                ally.display_name = "SquadronCommanderWithVeryLongName_99".to_owned();
                ally.vehicle_name = Some("Leopard 2A7HU (Custom Long Designation)".to_owned());
                ally.lws = true;
                ally.burns = true;
                ally.is_repairing = true;
                ally.ircm = true;
                ally.damaged_modules = vec!["BREECH".to_owned(), "ENGINE".to_owned()];
                ally.crew_current = Some(2);
                ally.crew_total = Some(4);
                ally.first_stage_ammo = Some(2);
                ally.fuel_pct = Some(12);
            }
            if let Some(ping) = snap.last_commander_ping.as_mut() {
                ping.actor_display_name = "VeryLongCommanderDisplayName_SquadronLeader".to_owned();
                ping.note = Some(
                "Extremely detailed tactical instruction that spans multiple lines and must wrap cleanly inside the commander ping card without ever escaping its horizontal frame."
                    .to_owned(),
            );
            }
            if let Some(adv) = snap.tactical_advice.as_mut() {
                for c in &mut adv.callouts {
                    c.title =
                    "CRITICAL AIR THREAT WARNING: MULTIPLE ENEMY STRIKE AIRCRAFT INBOUND SECTOR D5"
                        .to_owned();
                    c.detail =
                    "Extremely verbose tactical recommendation explaining counter-air vectoring, SPAA positioning, and energy management across multiple wrapped lines."
                        .to_owned();
                }
                for r in &mut adv.recommendations {
                    r.title = "IMMEDIATE ROTATION REQUIRED TO SECURE CAPTURE ZONE BRAVO".to_owned();
                    r.detail =
                    "Move two MBTs along the western ridge while SPAA covers the north air approach."
                        .to_owned();
                }
            }
            if let Some(cl) = snap.hangar_checklist.as_mut() {
                cl.issues.push(overlay_core::protocol::HangarChecklistIssue {
                severity: overlay_core::protocol::TacticalSeverity::Critical,
                code: "LONG_ISSUE".to_owned(),
                message: "Lineup issue: vehicle exceeds squadron realistic battle BR cap by 0.3 and is missing laser rangefinder / thermal sights"
                    .to_owned(),
                vehicle_id: None,
            });
            }
            if let Some(sh) = snap.setup_hints.as_mut() {
                for seat in &mut sh.seats {
                    seat.nick = "ExtremelyLongSquadronMemberNick99".to_owned();
                    seat.vehicle_name = "Su-30SM Flanker-H (Multi-Role Heavy Loadout)".to_owned();
                }
                sh.playbook_gate_b = Some(
                "Push northern ridgeline with dual MBTs while CAP maintains 4500m altitude advantage over enemy airfield."
                    .to_owned(),
            );
            }
            if let Some(deb) = snap.post_battle_debrief.as_mut() {
                deb.battle_summary =
                "Victory on Fields of Poland (Domination) — +24.8 PSR · 11 Kills · 2 Captures · Full Team Survival"
                    .to_owned();
                deb.highlights = vec![
                "Opening CAP sweep intercepted 3 enemy CAS aircraft before bomb release over Zone B."
                    .to_owned(),
            ];
            }
            snap.available_backups = vec![overlay_core::storage::BackupEntry {
                kind: overlay_core::storage::BackupKind::Manual,
                reason: overlay_core::storage::BackupReason::Manual,
                label: Some(
                    "Super Long Tournament Squadron Configuration Backup 2026-12-30 Final"
                        .to_owned(),
                ),
                file_name: "manual-1735512345678-001.json".to_owned(),
                path: std::path::PathBuf::from("backups/manual/manual-1735512345678-001.json"),
                size_bytes: 24_576,
                created_unix_ms: 1_735_512_345_678,
                summary: overlay_core::storage::BackupContentsSummary::from_runtime(&cfg, &hud_ws),
                content_sha256: None,
                legacy_root: false,
            }];

            let screen_compact =
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
            let screen_720 = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));

            for &lang in &[UiLanguage::En, UiLanguage::Ru] {
                cfg.overlay.language = overlay_core::i18n::UiLanguageSetting::Fixed(lang);
                studio.on_language_changed();

                // 1. Compact Windowed Workspace across all 3 tabs with adversarial data
                for ws_tab in [
                    WorkspaceTab::Battle,
                    WorkspaceTab::HangarSetup,
                    WorkspaceTab::TelemetryLog,
                ] {
                    let mut tabs = UiTabState {
                        settings_tab: SettingsTab::Overview,
                        workspace_tab: ws_tab,
                        layout_editor: false,
                    };
                    let mut out = None;
                    for _ in 0..2 {
                        let mut res = FrameResult::default();
                        let raw = egui::RawInput {
                            screen_rect: Some(screen_compact),
                            ..Default::default()
                        };
                        out = Some(ctx.run(raw, |ctx| {
                            render_windowed_workspace(
                                ctx,
                                &snap,
                                &mut cfg,
                                &mut hud_ws,
                                &mut tabs,
                                &mut edit_state,
                                &mut minimap,
                                &mut cmd,
                                &mut res,
                            );
                        }));
                    }
                    check_visual_containment(
                        &format!("AdversarialWindowed::800x600::{ws_tab:?}"),
                        lang,
                        screen_compact,
                        &out.unwrap().shapes,
                        false,
                        &mut issues,
                    );
                }

                // 2. Transparent Overlay HUD in Battle & Hangar with adversarial data at 1280x720
                for (hname, in_battle) in [("Battle", true), ("Hangar", false)] {
                    let mut snap_hud = snap.clone();
                    snap_hud.in_battle = in_battle;
                    let mut tabs = UiTabState::default();
                    let mut out = None;
                    for _ in 0..3 {
                        let mut res = FrameResult::default();
                        let raw = egui::RawInput {
                            screen_rect: Some(screen_720),
                            ..Default::default()
                        };
                        out = Some(ctx.run(raw, |ctx| {
                            let _ = render_transparent_overlay(
                                ctx,
                                &snap_hud,
                                &mut cfg,
                                &mut hud_ws,
                                &mut tabs,
                                &mut edit_state,
                                &mut minimap,
                                &mut atomic_rt,
                                &mut studio,
                                &mut res,
                            );
                        }));
                    }
                    check_visual_containment(
                        &format!("AdversarialHUD::720p::{hname}"),
                        lang,
                        screen_720,
                        &out.unwrap().shapes,
                        true,
                        &mut issues,
                    );
                }

                // 3. ALL 7 Settings tabs with adversarial data at compact 800x600
                let mut snap_edit = snap.clone();
                snap_edit.edit_mode = true;
                edit_state.modal_pos = None;
                for stab in [
                    SettingsTab::Overview,
                    SettingsTab::HudLayout,
                    SettingsTab::Hotkeys,
                    SettingsTab::BattleAudio,
                    SettingsTab::DisplayStartup,
                    SettingsTab::BackupShare,
                    SettingsTab::Updates,
                ] {
                    let mut tabs = UiTabState {
                        settings_tab: stab,
                        workspace_tab: WorkspaceTab::Battle,
                        layout_editor: false,
                    };
                    let mut out = None;
                    for _ in 0..2 {
                        let mut res = FrameResult::default();
                        let raw = egui::RawInput {
                            screen_rect: Some(screen_compact),
                            ..Default::default()
                        };
                        out = Some(ctx.run(raw, |ctx| {
                            let _ = edit_mode::render_edit_mode(
                                ctx,
                                &snap_edit,
                                &mut cfg,
                                &mut hud_ws,
                                lang,
                                &mut tabs.settings_tab,
                                &mut tabs.layout_editor,
                                true,
                                &mut edit_state,
                                &mut res.actions,
                            );
                        }));
                    }
                    check_visual_containment(
                        &format!("AdversarialSettings::800x600::{stab:?}"),
                        lang,
                        screen_compact,
                        &out.unwrap().shapes,
                        true,
                        &mut issues,
                    );
                }
            }

            // 4. Explicit tiny resized atomic HUD nodes (`node.size = [Some(84.0), Some(24.0)]`)
            // covering EVERY widget kind from the factory catalog (all 36+ atomic widget types):
            // place each widget independently in a non-overlapping grid so we can strictly verify
            // EVERY painted glyph's visible clipped rect stays strictly within its own node's box!
            let mut tiny_profile = overlay_core::hud_schema::HudProfile {
                id: "tiny_stress".to_owned(),
                name: "Tiny Stress".to_owned(),
                ..Default::default()
            };
            let screen_grid =
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1920.0, 1440.0));
            for (i, item) in overlay_core::hud_presets::widget_catalog()
                .iter()
                .enumerate()
            {
                let mut node = (item.build)();
                node.id = format!("tiny_cat_{i}");
                node.parent_id = None;
                node.anchor = overlay_core::hud_schema::Anchor9::TopLeft;
                #[allow(clippy::cast_precision_loss)]
                let col = (i % 10) as f32;
                #[allow(clippy::cast_precision_loss)]
                let row = (i / 10) as f32;
                node.offset = [16.0 + col * 140.0, 16.0 + row * 64.0];
                node.size = [Some(84.0), Some(24.0)];
                tiny_profile.nodes.push(node);
            }
            let mut tiny_rt = AtomicHudRuntime::default();
            let mut tiny_actions = Vec::new();
            let tiny_opts = AtomicRenderOptions {
                studio_mode: true,
                studio_show_hidden: true,
                interactive_widgets: false,
                simulator: None,
            };
            let mut hit_map = atomic_renderer::FrameHitMap::default();
            let mut out = None;
            for _ in 0..2 {
                let raw = egui::RawInput {
                    screen_rect: Some(screen_grid),
                    ..Default::default()
                };
                out = Some(ctx.run(raw, |ctx| {
                    hit_map = atomic_renderer::render_atomic_profile(
                        ctx,
                        &tiny_profile,
                        &snap,
                        &cfg,
                        &mut minimap,
                        &mut tiny_rt,
                        UiLanguage::Ru,
                        &tiny_opts,
                        &mut tiny_actions,
                    );
                }));
            }
            let shapes = &out.unwrap().shapes;
            let mut texts = Vec::new();
            for cs in shapes {
                collect_texts(&cs.shape, cs.clip_rect, &mut texts);
            }
            for node in &tiny_profile.nodes {
                if let Some(&r) = hit_map.rects.get(&node.id) {
                    for tb in &texts {
                        let vis = tb.rect.intersect(tb.clip);
                        if vis.width() <= 0.0 || vis.height() <= 0.0 {
                            continue;
                        }
                        if r.intersects(vis)
                            && (vis.max.x > r.max.x + 2.0
                                || vis.min.x < r.min.x - 2.0
                                || vis.max.y > r.max.y + 2.5
                                || vis.min.y < r.min.y - 2.5)
                        {
                            issues.push(format!(
                            "[NODE_BOUNDS] tiny node {:?} rect=({:.1}..{:.1}, {:.1}..{:.1}) text {:?} vis=({:.1}..{:.1}, {:.1}..{:.1})",
                            node.id, r.min.x, r.max.x, r.min.y, r.max.y, tb.text, vis.min.x, vis.max.x, vis.min.y, vis.max.y
                        ));
                        }
                    }
                }
            }
        }

        let unique: std::collections::BTreeSet<String> = issues.into_iter().collect();
        assert!(
            unique.is_empty(),
            "detected {} adversarial text containment issues:\n{}",
            unique.len(),
            unique.into_iter().collect::<Vec<_>>().join("\n")
        );
    }

    #[test]
    fn studio_builtin_preset_draft_edits_undo_redo_and_never_mutate_builtin() {
        let ctx = egui::Context::default();
        theme::apply_hud_visuals(&ctx);
        ctx.set_fonts(crate::wt_fonts::default_egui_font_definitions());

        let mut ws = HudWorkspace::default();
        ws.sanitize();
        assert!(ws.is_active_profile_builtin());
        let orig_opacity = ws.active_profile().master_opacity;
        let orig_node_count = ws.active_profile().nodes.len();

        let snap = rich_battle_snapshot(true, true);
        let hit_map = atomic_renderer::FrameHitMap::default();
        let mut formula_cache = telemetry_ctx::FormulaCache::default();
        let mut studio = HudStudioState::default();
        let mut layout_editor = true;
        let mut actions = Vec::new();

        // Frame 1: initializes in-memory draft from built-in preset without dirtying workspace.
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                ..Default::default()
            },
            |ctx| {
                let out = render_hud_studio(
                    ctx,
                    &snap,
                    &mut ws,
                    UiLanguage::Ru,
                    &hit_map,
                    &mut formula_cache,
                    0.0,
                    &mut layout_editor,
                    &mut studio,
                    &mut actions,
                );
                assert!(!out.workspace_modified);
            },
        );
        assert!(studio.builtin_draft.is_some());

        // Simulate user editing the built-in preset draft (opacity + node removal).
        if let Some(d) = studio.builtin_draft.as_mut() {
            d.master_opacity = 0.55;
            d.nodes.pop();
        }

        // Frame 2: transparent copy-on-write automatically promotes the modified draft into a
        // brand-new editable custom profile, swaps active_profile_id, and keeps the factory
        // built-in preset 100% untouched.
        for lang in [UiLanguage::En, UiLanguage::Ru] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 720.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    let out = render_hud_studio(
                        ctx,
                        &snap,
                        &mut ws,
                        lang,
                        &hit_map,
                        &mut formula_cache,
                        1.0,
                        &mut layout_editor,
                        &mut studio,
                        &mut actions,
                    );
                    assert_eq!(
                        out.workspace_modified,
                        lang == UiLanguage::En,
                        "copy-on-write promotion should dirty workspace on first frame only"
                    );
                },
            );
        }

        // Workspace seamlessly switched to the new writable copy while built-in stayed pristine!
        assert!(!ws.is_active_profile_builtin());
        assert_ne!(ws.active_profile_id, "default_tactical");
        assert!((ws.active_profile().master_opacity - 0.55).abs() < 1e-4);
        assert_eq!(ws.active_profile().nodes.len(), orig_node_count - 1);
        let factory = ws
            .profiles
            .iter()
            .find(|p| p.id == "default_tactical")
            .expect("built-in preset preserved");
        assert!(factory.builtin);
        assert!((factory.master_opacity - orig_opacity).abs() < 1e-4);
        assert_eq!(factory.nodes.len(), orig_node_count);

        // Undo/Redo cleanly reverts right back to the untouched built-in preset and forward again!
        assert!(studio.undo_workspace(&mut ws));
        assert!(ws.is_active_profile_builtin());
        assert!((studio.active_profile_for_render(&ws).master_opacity - orig_opacity).abs() < 1e-4);
        assert!(studio.redo_workspace(&mut ws));
        assert!(!ws.is_active_profile_builtin());
        assert!((ws.active_profile().master_opacity - 0.55).abs() < 1e-4);
    }

    #[test]
    fn builtin_ground_presets_clear_wt_native_hud_across_resolutions_and_toggles() {
        let ctx = egui::Context::default();
        theme::apply_hud_visuals(&ctx);
        ctx.set_fonts(crate::wt_fonts::default_egui_font_definitions());

        // Representative displays across OS DPI scales and aspect ratios:
        // 1080p@100%, 1440p@125% (2048x1152), 1440p@100%, and 21:9 ultrawide.
        let viewports: [(f32, f32); 4] = [
            (1920.0, 1080.0),
            (2048.0, 1152.0),
            (2560.0, 1440.0),
            (3440.0, 1440.0),
        ];

        for preset_id in ["default_tactical", "ground_minimal"] {
            for (vw, vh) in viewports {
                let mut cfg = ClientConfig::default();
                let mut ws = HudWorkspace {
                    active_profile_id: preset_id.to_owned(),
                    ..HudWorkspace::default()
                };
                let mut snap = rich_battle_snapshot(false, true);
                // Simulate a typical Ground RB / SPAA combat frame (Random Ground RB + own alerts)
                snap.manual_mode_override =
                    Some(overlay_core::game_mode::GameModeCategory::GroundRealistic);
                snap.resolved_mode.effective_mode =
                    overlay_core::game_mode::GameModeCategory::GroundRealistic;
                snap.resolved_mode.is_squadron_battle = false;
                snap.telemetry.army = Some("tank".to_owned());
                snap.telemetry.vehicle_type = Some("ussr_pantsir_s1".to_owned());
                snap.telemetry.vehicle_name = Some("Pantsir-S1".to_owned());
                snap.telemetry.ias_kmh = None;
                snap.telemetry.mach = None;
                snap.telemetry.altitude_m = None;
                snap.telemetry.climb_ms = None;
                snap.telemetry.specific_excess_power_ms = None;
                snap.telemetry.g_load = None;
                snap.telemetry.throttle_pct = None;
                snap.telemetry.ground_speed_kmh = Some(0.0);
                snap.telemetry.crew_current = Some(3);
                snap.telemetry.crew_total = Some(4);
                snap.telemetry.lws = Some(true);
                snap.telemetry.first_stage_ammo = Some(2);
                snap.telemetry.damaged_modules = vec!["ENGINE".to_owned()];

                let mut tabs = UiTabState::default();
                let mut edit_state = EditModeState::default();
                let mut minimap = MiniMapState::new();
                let mut atomic_rt = AtomicHudRuntime::default();
                let mut studio = HudStudioState::default();
                let mut result = FrameResult::default();
                let mut last_hit = atomic_renderer::FrameHitMap::default();

                // Run 4 passes so MidLeft/MidRight/TopCenter anchor sizes settle cleanly.
                for pass in 0..4 {
                    let raw = egui::RawInput {
                        time: Some(f64::from(pass) * 0.25),
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(vw, vh),
                        )),
                        ..egui::RawInput::default()
                    };
                    let _ = ctx.run(raw, |ctx| {
                        last_hit = render_transparent_overlay(
                            ctx,
                            &snap,
                            &mut cfg,
                            &mut ws,
                            &mut tabs,
                            &mut edit_state,
                            &mut minimap,
                            &mut atomic_rt,
                            &mut studio,
                            &mut result,
                        );
                    });
                }

                // War Thunder native Ground/SPAA hard exclusion zones:
                let spaa_radar = egui::Rect::from_min_max(
                    egui::pos2(0.0, vh * 0.03),
                    egui::pos2(vw * 0.20, vh * 0.42),
                );
                let battle_chat = egui::Rect::from_min_max(
                    egui::pos2(0.0, vh * 0.525),
                    egui::pos2(vw * 0.24, vh * 0.685),
                );
                let tank_xray = egui::Rect::from_min_max(
                    egui::pos2(0.0, vh * 0.69),
                    egui::pos2(vw * 0.175, vh),
                );
                let action_bar = egui::Rect::from_min_max(
                    egui::pos2(vw * 0.31, vh * 0.88),
                    egui::pos2(vw * 0.69, vh),
                );
                let hit_cam_video =
                    egui::Rect::from_min_max(egui::pos2(vw * 0.77, 0.0), egui::pos2(vw, vh * 0.23));
                let native_minimap = egui::Rect::from_min_max(
                    egui::pos2(vw * 0.825, vh * 0.695),
                    egui::pos2(vw, vh),
                );

                for (node_id, rect) in &last_hit.rects {
                    assert!(
                        !rect.intersects(spaa_radar),
                        "{preset_id} @{vw}x{vh}: '{node_id}' ({rect:?}) overlaps SPAA radar ({spaa_radar:?})"
                    );
                    assert!(
                        !rect.intersects(battle_chat),
                        "{preset_id} @{vw}x{vh}: '{node_id}' ({rect:?}) overlaps Battle Chat ({battle_chat:?})"
                    );
                    assert!(
                        !rect.intersects(tank_xray),
                        "{preset_id} @{vw}x{vh}: '{node_id}' ({rect:?}) overlaps Tank X-Ray ({tank_xray:?})"
                    );
                    assert!(
                        !rect.intersects(action_bar),
                        "{preset_id} @{vw}x{vh}: '{node_id}' ({rect:?}) overlaps Action Bar ({action_bar:?})"
                    );
                    assert!(
                        !rect.intersects(hit_cam_video),
                        "{preset_id} @{vw}x{vh}: '{node_id}' ({rect:?}) overlaps Enemy Hit Cam ({hit_cam_video:?})"
                    );
                    assert!(
                        !rect.intersects(native_minimap),
                        "{preset_id} @{vw}x{vh}: '{node_id}' ({rect:?}) overlaps Native Minimap ({native_minimap:?})"
                    );
                }
                // Even in squad Ground RB, native WT mission/tank-systems duplicates must stay absent.
                assert!(
                    !last_hit.rects.contains_key("w_mission_obj"),
                    "{preset_id} should not duplicate native mission banner"
                );
                assert!(
                    !last_hit.rects.contains_key("w_tank_systems"),
                    "{preset_id} should not duplicate native tank X-ray systems"
                );
            }
        }

        // In solo Random Ground RB (no squad, no SRE), default_tactical must NOT duplicate WT's
        // native minimap or calm static capture icons, while still surfacing unique LWS/low-ammo alerts.
        {
            let mut cfg = ClientConfig::default();
            let mut ws = HudWorkspace::default();
            let mut snap = rich_battle_snapshot(false, true);
            snap.battle_state = None;
            snap.squad_state = None;
            snap.allies.clear();
            snap.squadmate_dots.clear();
            snap.squad_chat_senders.clear();
            for z in &mut snap.capture_zones {
                z.side = overlay_core::wt8111::CaptureZoneSide::Friendly;
                z.blink = 0;
                z.capture_progress = 0.0;
            }
            snap.manual_mode_override =
                Some(overlay_core::game_mode::GameModeCategory::GroundRealistic);
            snap.recompute_resolved_mode();
            snap.telemetry.army = Some("tank".to_owned());
            snap.telemetry.vehicle_type = Some("ussr_t_80bvm".to_owned());
            snap.telemetry.vehicle_name = Some("T-80BVM".to_owned());
            snap.telemetry.ias_kmh = None;
            snap.telemetry.altitude_m = None;
            snap.telemetry.lws = Some(true);
            snap.telemetry.first_stage_ammo = Some(2);

            let mut tabs = UiTabState::default();
            let mut edit_state = EditModeState::default();
            let mut minimap = MiniMapState::new();
            let mut atomic_rt = AtomicHudRuntime::default();
            let mut studio = HudStudioState::default();
            let mut result = FrameResult::default();
            let mut solo_hit = atomic_renderer::FrameHitMap::default();
            for pass in 0..3 {
                let raw = egui::RawInput {
                    time: Some(f64::from(pass) * 0.25),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1920.0, 1080.0),
                    )),
                    ..egui::RawInput::default()
                };
                let _ = ctx.run(raw, |ctx| {
                    solo_hit = render_transparent_overlay(
                        ctx,
                        &snap,
                        &mut cfg,
                        &mut ws,
                        &mut tabs,
                        &mut edit_state,
                        &mut minimap,
                        &mut atomic_rt,
                        &mut studio,
                        &mut result,
                    );
                });
            }
            assert!(
                !solo_hit.rects.contains_key("w_tactical_map"),
                "default_tactical should not duplicate native minimap in solo Random Ground RB"
            );
            assert!(
                !solo_hit.rects.contains_key("w_cap_zones"),
                "default_tactical should not duplicate calm A/B/C icons in solo Random Ground RB"
            );
            assert!(
                !solo_hit.rects.contains_key("alert_lws"),
                "default_tactical should not duplicate WT's native LWS warning"
            );
            assert!(
                solo_hit.rects.contains_key("tank_low_ammo"),
                "default_tactical must still surface low 1st-stage ammo alerts in solo Ground RB"
            );
        }

        // Verify optional 8111 modules respond live to HudSection toggles on read-only default_tactical
        let mut cfg = ClientConfig::default();
        let mut ws = HudWorkspace::default();
        let mut snap = rich_battle_snapshot(false, true);
        snap.recent_hud_lines.push("Test kill".to_owned());
        snap.recent_chat_messages
            .push(overlay_core::wt8111::LocalGameChatMessage {
                id: 1,
                msg: "Push B".to_owned(),
                sender: "Mate".to_owned(),
                raw_sender: "Mate".to_owned(),
                enemy: false,
                mode: "Team".to_owned(),
                time_sec: Some(42),
            });

        let mut run_once = |cfg: &mut ClientConfig| -> atomic_renderer::FrameHitMap {
            let mut tabs = UiTabState::default();
            let mut edit_state = EditModeState::default();
            let mut minimap = MiniMapState::new();
            let mut atomic_rt = AtomicHudRuntime::default();
            let mut studio = HudStudioState::default();
            let mut result = FrameResult::default();
            let mut hit = atomic_renderer::FrameHitMap::default();
            for pass in 0..2 {
                let raw = egui::RawInput {
                    time: Some(f64::from(pass) * 0.25),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1920.0, 1080.0),
                    )),
                    ..egui::RawInput::default()
                };
                let _ = ctx.run(raw, |ctx| {
                    hit = render_transparent_overlay(
                        ctx,
                        &snap,
                        cfg,
                        &mut ws,
                        &mut tabs,
                        &mut edit_state,
                        &mut minimap,
                        &mut atomic_rt,
                        &mut studio,
                        &mut result,
                    );
                });
            }
            hit
        };

        let off_hit = run_once(&mut cfg);
        assert!(!off_hit.rects.contains_key("opt_kill_feed"));
        assert!(!off_hit.rects.contains_key("opt_battle_chat"));
        assert!(!off_hit.rects.contains_key("opt_local_api_status"));

        cfg.hud.show_kill_feed = true;
        cfg.hud.show_battle_chat = true;
        cfg.hud.show_local_api_status = true;
        let on_hit = run_once(&mut cfg);
        assert!(on_hit.rects.contains_key("opt_kill_feed"));
        assert!(on_hit.rects.contains_key("opt_battle_chat"));
        assert!(on_hit.rects.contains_key("opt_local_api_status"));
    }
}
