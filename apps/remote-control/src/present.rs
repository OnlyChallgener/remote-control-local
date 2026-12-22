//! Shows decoded frames in the viewer window: a flip-model swap chain, a
//! pixel shader (`torgb.rs`) drawing the picture into the back buffer, and
//! Present. If the shader cannot run, the video processor draws instead.
//!
//! In full screen the frame goes to the screen directly (the compositor
//! skips the window), at the next refresh, a newer frame replacing one still
//! waiting: measured 2026-11-20 on a 120 Hz laptop, 11 ms from Present to
//! the screen and no frame lost, against 15 ms and 11% in a window. Tearing
//! is never asked for: in full screen it would cut the picture across.
//!
//! In a window the desktop compositor takes the newest frame at each
//! refresh, so two frames within one refresh lose the first. There each
//! frame waits for a refresh of its own, Present holding the render thread
//! while the frame before still waits (one refresh at most; frames that came
//! meanwhile give way to the newest). Not when frames come faster than the
//! screen shows them: then every frame would wait a refresh and some would
//! be lost all the same.

use anyhow::{Context, Result};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, RECT, WAIT_OBJECT_0},
        Graphics::{
            Direct3D11::{
                D3D11_BIND_DECODER, D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
                D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, ID3D11RenderTargetView, ID3D11Texture2D,
            },
            Dxgi::{
                Common::{DXGI_ALPHA_MODE_IGNORE, DXGI_FORMAT_AYUV, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC},
                DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT, DXGI_SCALING_NONE, DXGI_SWAP_CHAIN_DESC1,
                DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT, DXGI_SWAP_EFFECT_FLIP_DISCARD,
                DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice1, IDXGIFactory2, IDXGISwapChain1, IDXGISwapChain2,
            },
        },
        System::Threading::WaitForSingleObjectEx,
        UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetClientRect, IsIconic},
    },
    core::Interface,
};

use crate::{
    decode::Picture,
    gpu::Gpu,
    torgb::ToRgb,
    view_scale::{self, Layout, ViewMode},
    vp::{self, Vp},
};

// The wire dimensions may crop decoder padding but must never extend beyond
// the actual decoded surface. This check precedes either rendering path.
pub(crate) fn valid_visible_frame(stream: (u32, u32), desc: &D3D11_TEXTURE2D_DESC) -> bool {
    stream.0 > 0 && stream.1 > 0 && stream.0 <= desc.Width && stream.1 <= desc.Height
}

pub struct Presenter {
    hwnd: HWND,
    window: crate::window::ViewerWindowHandle,
    shown: bool,
    swap: IDXGISwapChain1,
    waitable: Option<HANDLE>,
    wait_acquired: bool,
    cur_latency: u32,
    size: (u32, u32),
    /// None once it failed: the video processor draws from then on.
    shader: Option<ToRgb>,
    nv12_path: Nv12Path,
    ayuv_uses_vp: bool,
    probe: Option<Nv12Probe>,
    rtv: Option<ID3D11RenderTargetView>,
    vp: Option<Vp>,
}

type ProbeKey = (u32, u32, (u32, u32), (u32, u32));

#[derive(Clone, Copy)]
enum Nv12Path {
    Unchecked,
    Retry(ProbeKey, u8),
    Shader(ProbeKey),
    Vp(ProbeKey),
}

enum Probe {
    Match,
    Inconclusive,
    Mismatch { mean_all: f64, mean_bottom: f64 },
}

fn compare_nv12_probe(vp: &[u8], shader: &[u8], w: usize, h: usize) -> Probe {
    let (mut lo, mut hi) = ([u8::MAX; 3], [0u8; 3]);
    let (mut all, mut bottom) = (0u32, 0u32);
    let split = w * (h * 2 / 3);
    for (i, (a, b)) in vp.chunks_exact(4).zip(shader.chunks_exact(4)).enumerate() {
        for c in 0..3 {
            let diff = u32::from(a[c].abs_diff(b[c]));
            all += diff;
            if i >= split { bottom += diff; }
            lo[c] = lo[c].min(a[c]);
            hi[c] = hi[c].max(a[c]);
        }
    }
    let mean_all = all as f64 / (w * h * 3) as f64;
    let mean_bottom = bottom as f64 / ((w * h - split) * 3) as f64;
    if mean_all > 12.0 || mean_bottom > 15.0 {
        Probe::Mismatch { mean_all, mean_bottom }
    } else if (0..3).all(|c| hi[c] - lo[c] < 24) {
        Probe::Inconclusive
    } else {
        Probe::Match
    }
}

fn target_view<'a>(gpu: &Gpu, tex: &ID3D11Texture2D, slot: &'a mut Option<ID3D11RenderTargetView>)
    -> Result<&'a ID3D11RenderTargetView>
{
    if slot.is_none() {
        unsafe { gpu.device.CreateRenderTargetView(tex, None, Some(slot)) }.context("CreateRenderTargetView")?;
    }
    slot.as_ref().context("no render target")
}

const PROBE_SIDE: usize = 64;
const PROBE_ATTEMPTS: u8 = 8;

struct Nv12Probe {
    by_vp: ID3D11Texture2D,
    by_shader: ID3D11Texture2D,
    staging: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    vp: Vp,
}

impl Nv12Probe {
    fn new(gpu: &Gpu, stream: (u32, u32)) -> Result<Self> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: PROBE_SIDE as u32, Height: PROBE_SIDE as u32, MipLevels: 1, ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32, ..Default::default()
        };
        let texture = |d: &D3D11_TEXTURE2D_DESC| {
            let mut t = None;
            unsafe { gpu.device.CreateTexture2D(d, None, Some(&mut t)) }.context("CreateTexture2D(BGRA probe)")?;
            t.context("no BGRA probe texture")
        };
        let by_vp = texture(&desc)?;
        let by_shader = texture(&desc)?;
        let mut rtv = None;
        target_view(gpu, &by_shader, &mut rtv)?;
        let staging = texture(&D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..desc
        })?;
        let vp = Vp::new(gpu, stream, (desc.Width, desc.Height), vp::YUV_709, vp::RGB_FULL)?;
        Ok(Self { by_vp, by_shader, staging, rtv: rtv.expect("created above"), vp })
    }
}

// Compare the same decoder surface through the two pipelines; keep resources only while undecided.
fn probe_nv12(probe: &mut Nv12Probe, gpu: &Gpu, shader: &mut ToRgb, pic: &Picture, stream: (u32, u32), key: ProbeKey, retries: u8)
    -> Result<Nv12Path>
{
    const N: usize = PROBE_SIDE;
    let full = RECT { left: 0, top: 0, right: N as i32, bottom: N as i32 };
    probe.vp.blt_cached(&pic.tex, pic.slice, &probe.by_vp, full).context("VP reference unavailable")?;
    if let Err(e) = shader.draw(gpu, pic, stream, &probe.rtv, full) {
        crate::log!("NV12 probe shader: {e:#}; using video processor");
        return Ok(Nv12Path::Vp(key));
    }
    let read = |src: &ID3D11Texture2D| -> Result<Vec<u8>> {
        let mut out = vec![0u8; N * N * 4];
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        unsafe {
            gpu.ctx.CopyResource(&probe.staging, src);
            gpu.ctx.Map(&probe.staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).context("Map(BGRA probe)")?;
            let pitch = m.RowPitch as usize;
            let valid = !m.pData.is_null() && pitch >= N * 4;
            if valid {
                for (y, row) in out.chunks_exact_mut(N * 4).enumerate() {
                    std::ptr::copy_nonoverlapping(m.pData.cast::<u8>().add(y * pitch), row.as_mut_ptr(), row.len());
                }
            }
            gpu.ctx.Unmap(&probe.staging, 0);
            anyhow::ensure!(valid, "invalid BGRA probe mapping");
        }
        Ok(out)
    };
    Ok(match compare_nv12_probe(&read(&probe.by_vp)?, &read(&probe.by_shader)?, N, N) {
        Probe::Mismatch { mean_all, mean_bottom } => {
            crate::log!("NV12 probe mismatch: BindFlags=0x{:x} ArraySize={} slice={} mean_all={mean_all:.2} mean_bottom={mean_bottom:.2}; using video processor",
                key.0, key.1, pic.slice);
            Nv12Path::Vp(key)
        }
        Probe::Inconclusive if retries + 1 < PROBE_ATTEMPTS => Nv12Path::Retry(key, retries + 1),
        _ => Nv12Path::Shader(key),
    })
}

impl Nv12Path {
    fn use_vp(&mut self, probe: &mut Option<Nv12Probe>, gpu: &Gpu, shader: &mut ToRgb, pic: &Picture, stream: (u32, u32)) -> Result<bool> {
        let desc = &pic.desc;
        if desc.Format != DXGI_FORMAT_NV12 {
            *probe = None;
            *self = Self::Unchecked;
            return Ok(false);
        }
        let key = (desc.BindFlags, desc.ArraySize, (desc.Width, desc.Height), stream);
        let retries = match *self {
            Self::Shader(k) if k == key => return Ok(false),
            Self::Vp(k) if k == key => return Ok(true),
            Self::Retry(k, n) if k == key => n,
            _ => 0,
        };
        let outcome = (|| {
            if retries == 0 || probe.is_none() {
                *probe = Some(Nv12Probe::new(gpu, stream)?);
            }
            probe_nv12(probe.as_mut().expect("created above"), gpu, shader, pic, stream, key, retries)
        })();
        if let Some(e) = gpu.device_removed_reason() {
            probe.take();
            return Err(e.into());
        }
        *self = outcome.unwrap_or_else(|e| {
            crate::log!("NV12 probe unavailable: {e:#}; keeping picture shader");
            Self::Shader(key)
        });
        if !matches!(self, Self::Retry(..)) { probe.take(); }
        Ok(matches!(self, Self::Vp(_)))
    }
}

pub(crate) fn probe_ayuv_vp(gpu: &Gpu) -> Result<()> {
    let size = (64, 64);
    let texture = |format, bind| -> Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0, Height: size.1, Format: format, BindFlags: bind, MipLevels: 1, ArraySize: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT, ..Default::default()
        };
        let mut tex = None;
        unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut tex)) }?;
        tex.context("no VP probe texture")
    };
    let src = texture(DXGI_FORMAT_AYUV, D3D11_BIND_DECODER.0 as u32)?;
    let dst = texture(DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET.0 as u32)?;
    Vp::new(gpu, size, size, vp::YUV_709, vp::RGB_FULL)?.blt(&src, 0, &dst, vp::letterbox(size, size))
}

fn raw_client_size(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut r);
    }
    (r.right - r.left, r.bottom - r.top)
}

fn client_size(hwnd: HWND) -> (u32, u32) {
    let (w, h) = raw_client_size(hwnd);
    (w.max(1) as u32, h.max(1) as u32)
}

/// True when the top-level window owning `hwnd` (a child picture window or root) is minimized.
pub fn is_minimized(hwnd: HWND) -> bool {
    unsafe {
        let root = GetAncestor(hwnd, GA_ROOT);
        let top = if root.is_invalid() { hwnd } else { root };
        IsIconic(top).as_bool()
    }
}

impl Presenter {
    pub fn new(gpu: &Gpu, hwnd: HWND) -> Result<Presenter> {
        unsafe {
            let factory: IDXGIFactory2 = gpu.adapter.GetParent()?;
            let size = client_size(hwnd);
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: size.0,
                Height: size.1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 3,
                Scaling: DXGI_SCALING_NONE,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                Flags: DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32,
                ..Default::default()
            };
            let swap = factory
                .CreateSwapChainForHwnd(&gpu.device, hwnd, &desc, None, None)
                .context("CreateSwapChainForHwnd")?;
            let _ = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
            let shader = match ToRgb::new(gpu) {
                Ok(shader) => Some(shader),
                Err(e) if gpu.is_warp => return Err(e.context("WARP picture shader")),
                Err(e) => {
                    crate::log!("picture shader: {e:#}; using video processor");
                    None
                }
            };
            let waitable = if let Ok(sc2) = swap.cast::<IDXGISwapChain2>() {
                let _ = sc2.SetMaximumFrameLatency(1);
                let h = sc2.GetFrameLatencyWaitableObject();
                (!h.is_invalid()).then_some(h)
            } else {
                if let Ok(d) = gpu.device.cast::<IDXGIDevice1>() {
                    let _ = d.SetMaximumFrameLatency(1);
                }
                None
            };
            Ok(Presenter { hwnd, window: crate::window::bound_handle().context("renderer window is not bound")?, shown: false, swap, waitable, wait_acquired: false, cur_latency: 1, size,
                shader, ayuv_uses_vp: false, nv12_path: Nv12Path::Unchecked, probe: None, rtv: None, vp: None })
        }
    }

    pub fn clear_cache(&mut self) {
        view_scale::unpublish(self.hwnd);
        self.vp = None;
        self.probe = None;
        self.nv12_path = Nv12Path::Unchecked;
        self.ayuv_uses_vp = false;
        if let Some(shader) = &mut self.shader {
            shader.clear_cache();
        }
    }

    /// Waits up to `timeout_ms` for the swap chain's waitable frame-latency
    /// object if not already acquired. Returns `false` on timeout (or wait
    /// failure), in which case `Present` must NOT be called.
    pub fn wait_ready(&mut self, timeout_ms: u32) -> bool {
        let Some(h) = self.waitable else { return true };
        if self.wait_acquired {
            return true;
        }
        let r = unsafe { WaitForSingleObjectEx(h, timeout_ms, false) };
        if r == WAIT_OBJECT_0 {
            self.wait_acquired = true;
            true
        } else {
            false
        }
    }

    /// Replaces the submitted picture, not just its CPU-side cache. Retry on restore/occlusion.
    pub fn blank(&mut self, gpu: &Gpu) -> Result<bool> {
        if is_minimized(self.hwnd) || !self.wait_ready(0) {
            return Ok(false);
        }
        unsafe {
            let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            let mut target = None;
            gpu.device.CreateRenderTargetView(&back, None, Some(&mut target))?;
            gpu.ctx.ClearRenderTargetView(target.as_ref().context("no blanking render target")?, &[0.0, 0.0, 0.0, 1.0]);
            self.wait_acquired = false;
            let hr = self.swap.Present(0, DXGI_PRESENT(0));
            hr.ok().context("blank Present")?;
            let shown = hr == windows::Win32::Foundation::S_OK;
            if shown { view_scale::unpublish(self.hwnd); }
            Ok(shown)
        }
    }

    /// Draws `pic` using the already validated visible `stream` dimensions.
    /// Returns `Ok(None)` when skipped (window minimized, zero-sized, or wait timed out).
    pub fn present(&mut self, gpu: &Gpu, pic: &Picture, stream: (u32, u32)) -> Result<Option<()>> {
        unsafe {
            if is_minimized(self.hwnd) {
                return Ok(None);
            }
            let raw = raw_client_size(self.hwnd);
            if raw.0 <= 0 || raw.1 <= 0 {
                return Ok(None);
            }
            let now = (raw.0 as u32, raw.1 as u32);
            if now != self.size {
                self.vp = None;
                self.rtv = None;
                self.swap
                    .ResizeBuffers(
                        0,
                        now.0,
                        now.1,
                        DXGI_FORMAT_UNKNOWN,
                        DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
                    )
                    .context("ResizeBuffers")?;
                view_scale::unpublish(self.hwnd);
                self.size = now;
            }
            if !self.wait_ready(100) {
                return Ok(None);
            }
            let mut layout = view_scale::layout_for(self.hwnd, stream, self.size, true);
            let back: ID3D11Texture2D = self.swap.GetBuffer(0)?;
            let ayuv = pic.is_ayuv();
            if (ayuv && self.ayuv_uses_vp) || !self.shade(gpu, pic, stream, &back, layout, ayuv)? {
                // Video processors do not promise nearest-neighbour enlargement.
                // Keep native-size conversion available but use Fit for integer zoom.
                layout = view_scale::layout_for(self.hwnd, stream, self.size, false);
                let result = (|| {
                    if self.vp.as_ref().is_none_or(|v| v.input != stream) {
                        self.vp = Some(Vp::new(gpu, stream, self.size, vp::YUV_709, vp::RGB_FULL)?);
                    }
                    self.vp.as_mut().expect("set above").blt_cached(&pic.tex, pic.slice, &back, layout.rect)
                })();
                if let Err(e) = result {
                    if ayuv && crate::gpu::route_rejected(&e) && gpu.device_removed_reason().is_none() {
                        return Err(e.context(crate::decode::AyuvUnavailable));
                    }
                    return Err(e);
                }
                self.ayuv_uses_vp |= ayuv;
            }
            if let Err(e) = self.overlay_cursor(gpu, stream, &back, layout.rect) {
                crate::log!("cursor overlay: {e:#}");
            }
            drop(back);
            let own_refresh = self.shown && self.window.own_refresh();
            let want_latency = if own_refresh { 1 } else { 2 };
            if want_latency != self.cur_latency {
                if let Ok(sc2) = self.swap.cast::<IDXGISwapChain2>() {
                    let _ = sc2.SetMaximumFrameLatency(want_latency);
                }
                self.cur_latency = want_latency;
            }
            self.wait_acquired = false;
            let hr = self.swap.Present(u32::from(own_refresh), DXGI_PRESENT(0));
            hr.ok().context("Present")?;
            if hr != windows::Win32::Foundation::S_OK { return Ok(None); }
            self.shown = true;
            view_scale::published(self.hwnd, layout);
            Ok(Some(()))
        }
    }

    fn shade(&mut self, gpu: &Gpu, pic: &Picture, stream: (u32, u32), back: &ID3D11Texture2D, layout: Layout, ayuv: bool) -> Result<bool> {
        let Some(shader) = self.shader.as_mut() else { return Ok(false); };
        if !gpu.is_warp && self.nv12_path.use_vp(&mut self.probe, gpu, shader, pic, stream)? { return Ok(false); }
        let rtv = match target_view(gpu, back, &mut self.rtv) {
            Ok(rtv) => rtv,
            Err(e) if gpu.is_warp || !crate::gpu::route_rejected(&e) => return Err(e),
            Err(e) => {
                crate::log!("picture render target: {e:#}; the video processor draws");
                return Ok(false);
            }
        };
        if let Err(e) = shader.draw_target(gpu, pic, stream, rtv, layout.rect, self.size, layout.mode != ViewMode::Fit) {
            if gpu.is_warp { return Err(e.context("WARP picture shader")); }
            if !crate::gpu::route_rejected(&e) { return Err(e); }
            crate::log!("picture shader: {e:#}; the video processor draws");
            if !ayuv { self.shader = None; }
            self.probe = None;
            self.rtv = None;
            return Ok(false);
        }
        Ok(true)
    }

    fn overlay_cursor(&mut self, gpu: &Gpu, stream: (u32, u32), back: &ID3D11Texture2D, dest: RECT) -> Result<()> {
        let Some(shader) = self.shader.as_mut() else { return Ok(()); };
        let Some(cur) = crate::window::host_cursor_overlay() else { return Ok(()); };
        let rtv = target_view(gpu, back, &mut self.rtv)?;
        let (tw, th) = crate::window::viewer_cursor_target_size(
            cur.disp_w,
            cur.disp_h,
            stream,
            dest,
            cur.monitor_wh,
        );
        let hx = cur.hot_x as f32 * tw as f32 / cur.width.max(1) as f32;
        let hy = cur.hot_y as f32 * th as f32 / cur.height.max(1) as f32;
        let cx = dest.left as f32 + (cur.x_norm as f32 / 65535.0) * (dest.right - dest.left - 1).max(0) as f32;
        let cy = dest.top as f32 + (cur.y_norm as f32 / 65535.0) * (dest.bottom - dest.top - 1).max(0) as f32;
        shader.draw_cursor(
            gpu,
            rtv,
            cur.shape_id,
            cur.revision,
            cur.width,
            cur.height,
            &cur.bgra,
            cx - hx,
            cy - hy,
            tw as f32,
            th as f32,
            dest,
        )
    }

    /// The window's back buffers need a redraw, even when the host is idle.
    pub fn resized(&self) -> bool {
        if is_minimized(self.hwnd) {
            return false;
        }
        let raw = raw_client_size(self.hwnd);
        raw.0 > 0 && raw.1 > 0 && ((raw.0 as u32, raw.1 as u32) != self.size || view_scale::needs_redraw(self.hwnd))
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        view_scale::unpublish(self.hwnd);
        if let Some(h) = self.waitable {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_frame_never_extends_into_missing_decoder_pixels() {
        for format in [DXGI_FORMAT_NV12, DXGI_FORMAT_AYUV] {
            let desc = D3D11_TEXTURE2D_DESC { Width: 1920, Height: 1088, Format: format, ..Default::default() };
            assert!(valid_visible_frame((1920, 1080), &desc));
            assert!(valid_visible_frame((1919, 1079), &desc));
            assert!(!valid_visible_frame((1921, 1080), &desc));
            assert!(!valid_visible_frame((1920, 1089), &desc));
            assert!(!valid_visible_frame((0, 1080), &desc));
            assert!(!valid_visible_frame((1920, 0), &desc));
            let small = D3D11_TEXTURE2D_DESC { Width: 1280, Height: 720, ..desc };
            assert!(!valid_visible_frame((1920, 1080), &small));
            assert!(valid_visible_frame((1280, 720), &small));
        }
    }

    #[test]
    fn nv12_probe_tolerates_rounding_and_ignores_alpha() {
        let vp = [20, 20, 20, 255, 180, 180, 180, 255];
        let shader = [22, 23, 22, 0, 177, 178, 177, 0];
        assert!(matches!(compare_nv12_probe(&vp, &shader, 1, 2), Probe::Match));
    }

    #[test]
    fn nv12_probe_rejects_compressed_picture_and_tinted_lower_third() {
        let vp: Vec<u8> = (0..6).flat_map(|i| [i * 40; 4]).collect();
        let mut shader: Vec<u8> = (0..4).flat_map(|i| [i * 60; 4]).collect();
        shader.extend([0, 255, 0, 255, 255, 0, 255, 255]);
        assert!(matches!(compare_nv12_probe(&vp, &shader, 1, 6), Probe::Mismatch { .. }));
        let mut bottom = vp.clone();
        for b in &mut bottom[16..] { *b += 16; }
        assert!(matches!(compare_nv12_probe(&vp, &bottom, 1, 6), Probe::Mismatch { .. }));
    }

    #[test]
    fn nv12_probe_rejects_green_shader_even_with_black_reference() {
        assert!(matches!(compare_nv12_probe(&[0, 0, 0, 255], &[0, 77, 0, 255], 1, 1), Probe::Mismatch { .. }));
    }

    #[test]
    fn nv12_probe_needs_spatial_contrast() {
        for frame in [[0; 8], [0, 190, 0, 255, 0, 198, 0, 255]] {
            assert!(matches!(compare_nv12_probe(&frame, &frame, 1, 2), Probe::Inconclusive));
        }
    }
}
