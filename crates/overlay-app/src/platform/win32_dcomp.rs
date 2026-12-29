//! Native Windows DirectComposition + DX12 premultiplied-alpha presenter.
//!
//! `wgpu` 24's DX12 surface backend hardcodes `DXGI_ALPHA_MODE_IGNORE` on
//! `DXGI_SWAP_EFFECT_FLIP_DISCARD` swapchains (`CreateSwapChainForHwnd`), which Windows DWM
//! always composites as 100% opaque — turning `wgpu::Color::TRANSPARENT` into a solid black
//! fullscreen window.
//!
//! This module creates a genuine `IDCompositionDevice` + `IDCompositionTarget` +
//! `IDCompositionVisual` bound to a DXGI `CreateSwapChainForComposition` swapchain with
//! `DXGI_FORMAT_B8G8R8A8_UNORM` and `DXGI_ALPHA_MODE_PREMULTIPLIED`, matching `egui_wgpu`'s
//! premultiplied-alpha gamma framebuffer bit-for-bit with zero CPU readback.

use windows::Win32::Foundation::{BOOL, HWND};
use windows::Win32::Graphics::Direct3D12::{ID3D12CommandQueue, ID3D12Resource};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, DXGI_ERROR_DEVICE_REMOVED,
    DXGI_ERROR_DEVICE_RESET, DXGI_PRESENT, DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1,
    DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_USAGE_RENDER_TARGET_OUTPUT,
    IDXGIDevice, IDXGIFactory2, IDXGIOutput, IDXGISwapChain3,
};
use windows::core::{IUnknown, Interface as _};

const SWAP_CHAIN_BUFFER_COUNT: u32 = 2;

/// DirectComposition swapchain presenter providing true per-pixel GPU alpha transparency on
/// Windows 10 and Windows 11.
///
/// Field drop order is intentional: `swap_chain` drops after `Drop::drop` detaches it from
/// `visual`, followed by `visual`, `_target`, `dcomp_device`, and `_factory`.
pub(crate) struct DirectCompPresenter {
    swap_chain: IDXGISwapChain3,
    visual: IDCompositionVisual,
    _target: IDCompositionTarget,
    dcomp_device: IDCompositionDevice,
    _factory: IDXGIFactory2,
    width: u32,
    height: u32,
}

impl DirectCompPresenter {
    /// Creates a DirectComposition visual tree and premultiplied-alpha DXGI composition swapchain
    /// bound to `hwnd` and presenting from `raw_queue`.
    pub(crate) fn new(
        hwnd: HWND,
        raw_queue: &ID3D12CommandQueue,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        let w = width.max(1);
        let h = height.max(1);

        // SAFETY: Standard Win32 DXGI + DirectComposition COM initialization on a live HWND
        // owned by our UI thread and a live D3D12 command queue owned by our wgpu Device.
        unsafe {
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))
                .map_err(|err| format!("CreateDXGIFactory2 failed: {err}"))?;
            let dcomp_device: IDCompositionDevice = DCompositionCreateDevice(None::<&IDXGIDevice>)
                .map_err(|err| format!("DCompositionCreateDevice failed: {err}"))?;
            let target = dcomp_device
                .CreateTargetForHwnd(hwnd, BOOL(1))
                .map_err(|err| format!("IDCompositionDevice::CreateTargetForHwnd failed: {err}"))?;
            let visual = dcomp_device
                .CreateVisual()
                .map_err(|err| format!("IDCompositionDevice::CreateVisual failed: {err}"))?;

            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                Stereo: false.into(),
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: SWAP_CHAIN_BUFFER_COUNT,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                Flags: 0,
            };

            let swap_chain1 = factory
                .CreateSwapChainForComposition(raw_queue, &desc, None::<&IDXGIOutput>)
                .map_err(|err| format!("CreateSwapChainForComposition failed: {err}"))?;
            let swap_chain: IDXGISwapChain3 = swap_chain1
                .cast()
                .map_err(|err| format!("IDXGISwapChain3 cast failed: {err}"))?;

            visual
                .SetContent(&swap_chain)
                .map_err(|err| format!("IDCompositionVisual::SetContent failed: {err}"))?;
            target
                .SetRoot(&visual)
                .map_err(|err| format!("IDCompositionTarget::SetRoot failed: {err}"))?;
            dcomp_device
                .Commit()
                .map_err(|err| format!("IDCompositionDevice::Commit failed: {err}"))?;

            Ok(Self {
                swap_chain,
                visual,
                _target: target,
                dcomp_device,
                _factory: factory,
                width: w,
                height: h,
            })
        }
    }

    pub(crate) const fn width(&self) -> u32 {
        self.width
    }

    pub(crate) const fn height(&self) -> u32 {
        self.height
    }

    /// Acquires the current swapchain backbuffer and wraps it in a per-frame `wgpu::Texture`
    /// starting in `D3D12_RESOURCE_STATE_COMMON` (`PRESENT`).
    pub(crate) fn acquire_frame_texture(
        &self,
        device: &wgpu::Device,
    ) -> Result<(wgpu::Texture, ID3D12Resource), String> {
        // SAFETY: `self.swap_chain` is live and `backbuffer` is a valid BGRA8 swapchain texture
        // currently in `D3D12_RESOURCE_STATE_COMMON` (`PRESENT`).
        unsafe {
            let idx = self.swap_chain.GetCurrentBackBufferIndex();
            let backbuffer: ID3D12Resource = self
                .swap_chain
                .GetBuffer(idx)
                .map_err(|err| format!("IDXGISwapChain3::GetBuffer({idx}) failed: {err}"))?;
            let extent = wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            };
            let hal_tex = wgpu::hal::dx12::Device::texture_from_raw(
                backbuffer.clone(),
                wgpu::TextureFormat::Bgra8Unorm,
                wgpu::TextureDimension::D2,
                extent,
                1,
                1,
            );
            let wgpu_tex = device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                hal_tex,
                &wgpu::TextureDescriptor {
                    label: Some("wtbot-dcomp-backbuffer"),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                },
            );
            Ok((wgpu_tex, backbuffer))
        }
    }

    /// Encodes the mandatory `D3D12_RESOURCE_STATE_RENDER_TARGET -> D3D12_RESOURCE_STATE_PRESENT`
    /// barrier before calling [`Self::present`].
    pub(crate) fn encode_present_barrier(
        &self,
        device: &wgpu::Device,
        backbuffer: &ID3D12Resource,
    ) -> wgpu::CommandBuffer {
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("wtbot-dcomp-present-barrier"),
        });
        let extent = wgpu::Extent3d {
            width: self.width,
            height: self.height,
            depth_or_array_layers: 1,
        };
        // SAFETY: `backbuffer` was just rendered as a `COLOR_TARGET` (`RENDER_TARGET`) in the
        // preceding command buffer on the same queue; transition it back to `PRESENT` (`COMMON`).
        unsafe {
            let hal_tex = wgpu::hal::dx12::Device::texture_from_raw(
                backbuffer.clone(),
                wgpu::TextureFormat::Bgra8Unorm,
                wgpu::TextureDimension::D2,
                extent,
                1,
                1,
            );
            enc.as_hal_mut::<wgpu::hal::api::Dx12, _, _>(|hal_enc_opt| {
                if let Some(hal_enc) = hal_enc_opt {
                    use wgpu::hal::CommandEncoder as _;
                    hal_enc.transition_textures(std::iter::once(wgpu::hal::TextureBarrier {
                        texture: &hal_tex,
                        range: wgpu::ImageSubresourceRange::default(),
                        usage: wgpu::hal::StateTransition {
                            from: wgpu::hal::TextureUses::COLOR_TARGET,
                            to: wgpu::hal::TextureUses::PRESENT,
                        },
                    }));
                }
            });
        }
        enc.finish()
    }

    /// Presents the completed premultiplied-alpha frame to DirectComposition with VSync.
    pub(crate) fn present(&self) -> Result<(), String> {
        // SAFETY: Backbuffer has been transitioned to `PRESENT` on the owning queue.
        let hr = unsafe { self.swap_chain.Present(1, DXGI_PRESENT(0)) };
        if hr.is_err() {
            if hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET {
                return Err(format!(
                    "DXGI device removed/reset during DirectComposition Present ({hr})"
                ));
            }
            return Err(format!("DirectComposition Present failed: {hr}"));
        }
        Ok(())
    }

    /// Resizes the composition swapchain after draining all GPU work and deferred COM handles.
    pub(crate) fn resize(
        &mut self,
        device: &wgpu::Device,
        width: u32,
        height: u32,
    ) -> Result<(), String> {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h {
            return Ok(());
        }
        // Drain all in-flight command buffers and deferred wgpu texture destructions so zero
        // external COM references to swapchain backbuffers remain before `ResizeBuffers`.
        device.poll(wgpu::Maintain::Wait);
        device.poll(wgpu::Maintain::Poll);

        // SAFETY: All backbuffer COM refs held by previous frames have been released.
        unsafe {
            self.swap_chain
                .ResizeBuffers(
                    SWAP_CHAIN_BUFFER_COUNT,
                    w,
                    h,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )
                .map_err(|err| format!("DirectComposition ResizeBuffers({w}x{h}) failed: {err}"))?;
            let _ = self.dcomp_device.Commit();
        }
        self.width = w;
        self.height = h;
        Ok(())
    }
}

impl Drop for DirectCompPresenter {
    fn drop(&mut self) {
        // SAFETY: Detach swapchain from the visual tree and commit before releasing COM interfaces.
        unsafe {
            let _ = self.visual.SetContent(None::<&IUnknown>);
            let _ = self.dcomp_device.Commit();
        }
    }
}
