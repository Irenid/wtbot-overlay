//! Shared OS-independent `egui` + `wgpu` overlay renderer with reactive repaints.

pub(crate) mod edit_mode;
pub(crate) mod hud_wtrti;
pub(crate) mod scout_panel;
pub(crate) mod squad_panel;
pub(crate) mod theme;

use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use egui::ViewportId;
use egui_wgpu::ScreenDescriptor;
use overlay_core::config::{ClientConfig, ConfigStore, OverlaySection};
use overlay_core::state::AppSnapshot;

use crate::platform::InteractiveRect;
use edit_mode::UiAction;

/// Output of one rendered overlay frame (interactive hit rects, clicked UI actions,
/// egui platform output for clipboard/cursor/URL handling, and repaint schedule).
pub(crate) struct FrameResult {
    #[allow(dead_code)]
    pub(crate) interactive_rects: Vec<InteractiveRect>,
    pub(crate) actions: Vec<UiAction>,
    pub(crate) platform_output: egui::PlatformOutput,
    pub(crate) repaint_after: Duration,
}

impl Default for FrameResult {
    fn default() -> Self {
        Self {
            interactive_rects: Vec::new(),
            actions: Vec::new(),
            platform_output: egui::PlatformOutput::default(),
            repaint_after: Duration::MAX,
        }
    }
}

/// Shared `wgpu` + `egui` renderer bound to a transparent OS surface (Wayland, X11, or Win32).
pub(crate) struct OverlayRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,
    egui_ctx: egui::Context,
    egui_renderer: egui_wgpu::Renderer,
    pending_reset_layout: bool,
    draft_ui_scale: Option<f32>,
}

impl OverlayRenderer {
    /// Initializes `wgpu` on an existing transparent surface with premultiplied alpha.
    pub(crate) fn new(
        instance: &wgpu::Instance,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
        initial_ui_scale: f32,
    ) -> Result<Self, String> {
        let adapter = block_on_simple(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .ok_or_else(|| "no compatible GPU adapter found for transparent overlay".to_owned())?;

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

        // Prefer premultiplied or postmultiplied alpha for true desktop transparency.
        let alpha_mode = if caps
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
        {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else if caps
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::PostMultiplied)
        {
            wgpu::CompositeAlphaMode::PostMultiplied
        } else {
            caps.alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto)
        };

        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
        };

        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.max(1),
            height: height.max(1),
            present_mode,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 1,
        };
        surface.configure(&device, &surface_config);

        let egui_ctx = egui::Context::default();
        theme::apply_hud_visuals(&egui_ctx);
        egui_ctx.set_zoom_factor(initial_ui_scale.clamp(0.75, 2.0));
        let egui_renderer = egui_wgpu::Renderer::new(&device, format, None, 1, false);

        Ok(Self {
            device,
            queue,
            surface,
            surface_config,
            egui_ctx,
            egui_renderer,
            pending_reset_layout: false,
            draft_ui_scale: None,
        })
    }

    #[allow(dead_code)]
    pub(crate) fn egui_ctx(&self) -> &egui::Context {
        &self.egui_ctx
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

    /// Renders one transparent frame of the overlay HUD and returns interactive rects,
    /// platform output (clipboard/cursor/URLs), UI actions, and next repaint delay.
    pub(crate) fn render(
        &mut self,
        mut raw_input: egui::RawInput,
        native_pixels_per_point: f32,
        snap: &AppSnapshot,
        config_store: &ConfigStore,
    ) -> Result<FrameResult, String> {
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

        // Provide exact native DPI scale to egui 0.31 so `zoom_factor` and `screen_rect` stay in sync.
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

        let should_hide = snap.capture_hidden
            || !snap.overlay_visible
            || (cfg.overlay.hide_when_unfocused && !snap.edit_mode && !snap.wt_focused);
        let reset_layout = std::mem::take(&mut self.pending_reset_layout);
        if !snap.edit_mode {
            self.draft_ui_scale = None;
        }

        let mut draft_scale = self.draft_ui_scale;
        let full_output = self.egui_ctx.run(raw_input, |ctx| {
            if should_hide {
                return;
            }
            if let Some(r) = hud_wtrti::render_hud(ctx, snap, &cfg, reset_layout) {
                cfg.overlay.hud_pos = [r.min.x, r.min.y];
                if snap.edit_mode {
                    result.interactive_rects.push(to_logical_rect(r, ui_scale));
                }
            }
            if let Some(r) = scout_panel::render_scout_panel(ctx, snap, &cfg, reset_layout) {
                cfg.overlay.scout_pos = [r.min.x, r.min.y];
                if snap.edit_mode {
                    result.interactive_rects.push(to_logical_rect(r, ui_scale));
                }
            }
            if let Some(r) = squad_panel::render_squad_panel(ctx, snap, &cfg, reset_layout) {
                cfg.overlay.squad_pos = [r.min.x, r.min.y];
                if snap.edit_mode {
                    result.interactive_rects.push(to_logical_rect(r, ui_scale));
                }
            }
            if let Some(r) = edit_mode::render_edit_mode(
                ctx,
                snap,
                &mut cfg,
                &mut draft_scale,
                &mut result.actions,
            ) {
                result.interactive_rects.push(to_logical_rect(r, ui_scale));
            }
        });
        self.draft_ui_scale = draft_scale;
        result.platform_output = full_output.platform_output;

        // Handle local layout reset cleanly on the GUI thread so panels snap back immediately.
        result.actions.retain(|action| {
            if matches!(action, UiAction::ResetLayout) {
                let defaults = OverlaySection::default();
                cfg.overlay.hud_pos = defaults.hud_pos;
                cfg.overlay.scout_pos = defaults.scout_pos;
                cfg.overlay.squad_pos = defaults.squad_pos;
                cfg.overlay.ui_scale = defaults.ui_scale;
                cfg.overlay.opacity = defaults.opacity;
                self.draft_ui_scale = None;
                self.pending_reset_layout = true;
                false
            } else {
                true
            }
        });

        // Push UI-edited fields back to the shared `ConfigStore` without overwriting
        // background-managed secrets (`session_token`, `wayland_restore_token`).
        if ui_config_changed(&initial_cfg, &cfg) {
            config_store.update(|live| {
                live.server.url.clone_from(&cfg.server.url);
                live.war_thunder.locale = cfg.war_thunder.locale;
                live.overlay.hide_when_unfocused = cfg.overlay.hide_when_unfocused;
                live.overlay.ui_scale = cfg.overlay.ui_scale;
                live.overlay.opacity = cfg.overlay.opacity;
                live.overlay.hud_pos = cfg.overlay.hud_pos;
                live.overlay.scout_pos = cfg.overlay.scout_pos;
                live.overlay.squad_pos = cfg.overlay.squad_pos;
                live.hud = cfg.hud.clone();
                live.squadron = cfg.squadron.clone();
                live.capture.auto_capture_tab = cfg.capture.auto_capture_tab;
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

        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("wtbot-overlay-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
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
        Ok(result)
    }
}

fn pos_changed(a: [f32; 2], b: [f32; 2]) -> bool {
    (a[0] - b[0]).abs() > 0.01 || (a[1] - b[1]).abs() > 0.01
}

fn ui_config_changed(a: &ClientConfig, b: &ClientConfig) -> bool {
    a.server.url != b.server.url
        || a.war_thunder.locale != b.war_thunder.locale
        || a.overlay.hide_when_unfocused != b.overlay.hide_when_unfocused
        || (a.overlay.ui_scale - b.overlay.ui_scale).abs() > f32::EPSILON
        || (a.overlay.opacity - b.overlay.opacity).abs() > f32::EPSILON
        || pos_changed(a.overlay.hud_pos, b.overlay.hud_pos)
        || pos_changed(a.overlay.scout_pos, b.overlay.scout_pos)
        || pos_changed(a.overlay.squad_pos, b.overlay.squad_pos)
        || a.hud.enabled != b.hud.enabled
        || a.hud.show_speed != b.hud.show_speed
        || a.hud.show_altitude != b.hud.show_altitude
        || a.hud.show_g_load != b.hud.show_g_load
        || a.hud.show_engine_temps != b.hud.show_engine_temps
        || a.hud.show_fuel != b.hud.show_fuel
        || a.squadron.show_scout_panel != b.squadron.show_scout_panel
        || a.squadron.show_positions != b.squadron.show_positions
        || a.squadron.show_ally_bar != b.squadron.show_ally_bar
        || a.squadron.share_self_telemetry != b.squadron.share_self_telemetry
        || a.capture.auto_capture_tab != b.capture.auto_capture_tab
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
