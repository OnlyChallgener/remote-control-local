//! Capture of one display. Each new screen image is copied into a texture we
//! own, so it can be encoded later (or again, for a key frame) after the
//! capture's frame has gone back.
//!
//! On the user's desktop the image comes from Windows.Graphics.Capture with
//! the pointer left out (`wgc`): in this process, or in the service's helper
//! from an agent running as the console user. On the Winlogon desktop (lock,
//! login and UAC screens), or when WGC fails, from DXGI desktop duplication,
//! which draws the pointer into the image while a window is dragged.

use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use windows::{
    Win32::{
        Foundation::S_OK,
        Graphics::{
            Direct3D11::{
                D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
                ID3D11Texture2D,
            },
            Dxgi::{
                Common::{
                    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
                },
                DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_INVALID_CALL, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
                IDXGIOutput1, IDXGIOutput5, IDXGIOutputDuplication, IDXGIResource,
            },
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection,
                DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC, SRCCOPY,
                SelectObject,
            },
        },
        System::Performance::QueryPerformanceCounter,
    },
    core::Interface,
};

use crate::{
    gpu::Gpu,
    log,
    wgc::{Agent, Wgc},
};

/// Keep desktop/session and device errors intact across optional HDR and GPU retries.
pub(crate) fn needs_recheck(hr: windows::core::HRESULT) -> bool {
    use windows::Win32::{Foundation::E_ACCESSDENIED, Graphics::Dxgi::{
        DXGI_ERROR_ACCESS_DENIED, DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET,
        DXGI_ERROR_NOT_CURRENTLY_AVAILABLE, DXGI_ERROR_SESSION_DISCONNECTED,
    }};
    matches!(hr, E_ACCESSDENIED | DXGI_ERROR_ACCESS_DENIED | DXGI_ERROR_SESSION_DISCONNECTED | DXGI_ERROR_ACCESS_LOST
        | DXGI_ERROR_NOT_CURRENTLY_AVAILABLE | DXGI_ERROR_DEVICE_HUNG | DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET)
}

pub enum Grab {
    /// A new image is in `Capture::image`. `present_qpc` is when the screen
    /// was updated, in QueryPerformanceCounter ticks.
    New { present_qpc: i64 },
    Timeout,
    /// Desktop switch, mode change or similar: create a new `Capture`.
    Lost,
    /// DXGI surface pixel format did not match the capture's expected HDR/SDR
    /// mode (e.g. Winlogon delivering BGRA8 while HDR metadata still reports HDR).
    FormatMismatch { actual_fp16: bool },
}

/// Diagnostic counters collected during DXGI duplication attempts so logs
/// distinguish static/pointer-only desktops (`zero_present_ok`) from pure
/// `DXGI_ERROR_WAIT_TIMEOUT` stalls.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct DxgiDiag {
    pub wait_timeouts: u32,
    pub zero_present_ok: u32,
    pub mouse_only_updates: u32,
    pub zero_accumulated: u32,
}

/// Rate limit for the GDI `BitBlt` fallback backend (10 fps is plenty for
/// static Winlogon / lock screens while keeping CPU/PCIe overhead minimal).
const GDI_FRAME_INTERVAL: Duration = Duration::from_millis(100);

struct GdiCapture {
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    dc_mem: HDC,
    bmp: HBITMAP,
    old_bmp: HGDIOBJ,
    bits: *const u8,
    last_grab: Option<Instant>,
    consecutive_black: u32,
    reported_all_black: bool,
}

// `GdiCapture` is owned and used exclusively by the single `capture` thread.
unsafe impl Send for GdiCapture {}

impl Drop for GdiCapture {
    fn drop(&mut self) {
        unsafe {
            if !self.dc_mem.is_invalid() {
                if !self.old_bmp.is_invalid() {
                    let _ = SelectObject(self.dc_mem, self.old_bmp);
                }
                if !self.bmp.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(self.bmp.0));
                }
                let _ = DeleteDC(self.dc_mem);
            }
        }
    }
}

enum Source {
    Dxgi { dupl: IDXGIOutputDuplication, diag: DxgiDiag },
    Wgc(Wgc),
    Agent(Agent),
    Gdi(GdiCapture),
}

pub struct Capture {
    src: Source,
    image: Option<ID3D11Texture2D>,
    /// `image` holds a grabbed image.
    grabbed: bool,
    pub width: u32,
    pub height: u32,
    /// Degrees clockwise the image must be turned to look like the display:
    /// a rotated display is duplicated in its unrotated (panel) orientation
    /// (WGC's image is upright).
    pub rotation: u16,
    /// Display HDR status and SDR white-level scale (`1.0 = 80 nits`).
    pub hdr_info: crate::hdr::DisplayHdrInfo,
    /// Whether captured textures are `DXGI_FORMAT_R16G16B16A16_FLOAT` scRGB
    /// (HDR) instead of `DXGI_FORMAT_B8G8R8A8_UNORM` (SDR).
    pub fp16: bool,
}

/// A texture with the requested format that GPU shaders and video processors can read.
pub fn surface_texture(gpu: &Gpu, w: u32, h: u32, format: DXGI_FORMAT, misc: u32) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: misc,
    };
    let mut t = None;
    unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut t))? };
    t.context("CreateTexture2D")
}

/// A BGRA texture the video processor can read and write.
pub fn bgra_texture(gpu: &Gpu, w: u32, h: u32, misc: u32) -> Result<ID3D11Texture2D> {
    surface_texture(gpu, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, misc)
}

/// A 16-bit float scRGB texture for HDR desktop capture.
pub fn fp16_texture(gpu: &Gpu, w: u32, h: u32, misc: u32) -> Result<ID3D11Texture2D> {
    surface_texture(gpu, w, h, DXGI_FORMAT_R16G16B16A16_FLOAT, misc)
}

/// The display's device name (`\\.\DISPLAY1`).
pub fn device_name(output: &IDXGIOutput1) -> Result<String> {
    let d = unsafe { output.GetDesc()? };
    let len = d.DeviceName.iter().position(|&c| c == 0).unwrap_or(d.DeviceName.len());
    Ok(String::from_utf16_lossy(&d.DeviceName[..len]))
}

impl Capture {
    /// DXGI desktop duplication. Uses `DuplicateOutput1` with FP16 support when
    /// HDR is active on the display so HDR desktops are captured in linear scRGB
    /// and tone-mapped on the GPU without clipping or washed-out colors.
    pub fn dxgi(gpu: &Gpu, output: &IDXGIOutput1) -> Result<Capture> {
        Self::dxgi_with_hdr(gpu, output, true)
    }

    /// DXGI desktop duplication with optional FP16 HDR capture. When
    /// `allow_fp16` is false, opens plain SDR `DuplicateOutput` with `fp16 = false`.
    pub fn dxgi_with_hdr(gpu: &Gpu, output: &IDXGIOutput1, allow_fp16: bool) -> Result<Capture> {
        let hdr_info = if allow_fp16 {
            device_name(output)
                .map(|n| crate::hdr::query_display_hdr(&n, output))
                .unwrap_or_else(|_| crate::hdr::DisplayHdrInfo::sdr())
        } else {
            crate::hdr::DisplayHdrInfo::sdr()
        };
        unsafe {
            let dupl = if allow_fp16
                && hdr_info.hdr_enabled
                && let Ok(out5) = output.cast::<IDXGIOutput5>()
            {
                let fmts = [DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_FORMAT_B8G8R8A8_UNORM];
                out5.DuplicateOutput1(&gpu.device, 0, &fmts)
                    .or_else(|e| if needs_recheck(e.code()) { Err(e) } else { output.DuplicateOutput(&gpu.device) })
                    .context("DuplicateOutput")?
            } else {
                output.DuplicateOutput(&gpu.device).context("DuplicateOutput")?
            };
            let dd = dupl.GetDesc();
            let (w, h) = (dd.ModeDesc.Width, dd.ModeDesc.Height);
            let fp16 = allow_fp16 && dd.ModeDesc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT;
            Ok(Capture {
                src: Source::Dxgi { dupl, diag: DxgiDiag::default() },
                image: None,
                grabbed: false,
                width: w,
                height: h,
                rotation: crate::monitors::rotation_degrees(dd.Rotation),
                hdr_info,
                fp16,
            })
        }
    }

    /// GDI `BitBlt` fallback capture for a display (SDR `B8G8R8A8_UNORM`).
    /// Only for unrestricted desktop capture: these pixels come from a rectangle
    /// in virtual-screen coordinates, not a surface bound to an output.
    pub fn gdi(output: &IDXGIOutput1) -> Result<Capture> {
        unsafe {
            let desc = output.GetDesc().context("IDXGIOutput1::GetDesc")?;
            let rc = desc.DesktopCoordinates;
            let width = (rc.right - rc.left).max(1) as u32;
            let height = (rc.bottom - rc.top).max(1) as u32;
            let hdc_screen = GetDC(None);
            if hdc_screen.is_invalid() {
                anyhow::bail!("GetDC(NULL) failed");
            }
            let dc_mem = CreateCompatibleDC(Some(hdc_screen));
            let _ = ReleaseDC(None, hdc_screen);
            if dc_mem.is_invalid() {
                anyhow::bail!("CreateCompatibleDC failed");
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    // Negative height = top-down DIB so UpdateSubresource is upright.
                    biHeight: -(height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = match CreateDIBSection(Some(dc_mem), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) {
                Ok(b) if !b.is_invalid() && !bits_ptr.is_null() => b,
                Ok(_) => {
                    let _ = DeleteDC(dc_mem);
                    anyhow::bail!("CreateDIBSection returned null");
                }
                Err(e) => {
                    let _ = DeleteDC(dc_mem);
                    return Err(e).context("CreateDIBSection");
                }
            };
            let old_bmp = SelectObject(dc_mem, HGDIOBJ(bmp.0));
            Ok(Capture {
                src: Source::Gdi(GdiCapture {
                    left: rc.left,
                    top: rc.top,
                    width,
                    height,
                    dc_mem,
                    bmp,
                    old_bmp,
                    bits: bits_ptr as *const u8,
                    last_grab: None,
                    consecutive_black: 0,
                    reported_all_black: false,
                }),
                image: None,
                grabbed: false,
                width,
                height,
                rotation: 0,
                hdr_info: crate::hdr::DisplayHdrInfo::sdr(),
                fp16: false,
            })
        }
    }

    /// WGC in this process (it must not be SYSTEM).
    pub fn wgc(gpu: &Gpu, output: &IDXGIOutput1) -> Result<Capture> {
        let hdr_info = device_name(output)
            .map(|n| crate::hdr::query_display_hdr(&n, output))
            .unwrap_or_else(|_| crate::hdr::DisplayHdrInfo::sdr());
        let monitor = unsafe { output.GetDesc()? }.Monitor;
        let w = Wgc::start(gpu, monitor, hdr_info.hdr_enabled)?;
        let (width, height, fp16) = (w.width, w.height, w.fp16);
        Ok(Capture {
            src: Source::Wgc(w),
            image: None,
            grabbed: false,
            width,
            height,
            rotation: 0,
            hdr_info,
            fp16,
        })
    }

    /// WGC in an agent running as the console user (for the service's helper).
    /// `prev`: the last capture's agent, moved to this display when it still runs.
    pub fn agent(gpu: &Gpu, output: &IDXGIOutput1, prev: Option<Agent>, deadline: Instant) -> Result<Capture> {
        let dev = device_name(output)?;
        let hdr_info = crate::hdr::query_display_hdr(&dev, output);
        let a = Agent::open(gpu, &dev, prev, deadline)?;
        let (width, height, fp16) = (a.width, a.height, a.fp16);
        Ok(Capture {
            src: Source::Agent(a),
            image: None,
            grabbed: false,
            width,
            height,
            rotation: 0,
            hdr_info,
            fp16,
        })
    }

    /// Single-window WGC in this process (`CreateForWindow`).
    pub fn wgc_window(gpu: &Gpu, hwnd_raw: u64) -> Result<Capture> {
        let hwnd = windows::Win32::Foundation::HWND(hwnd_raw as usize as *mut _);
        let w = Wgc::start_window(gpu, hwnd)?;
        let (width, height, fp16) = (w.width, w.height, w.fp16);
        Ok(Capture {
            src: Source::Wgc(w),
            image: None,
            grabbed: false,
            width,
            height,
            rotation: 0,
            hdr_info: crate::hdr::DisplayHdrInfo::sdr(),
            fp16,
        })
    }

    /// Single-window WGC in the console-user capture agent (for the service's helper).
    pub fn agent_window(gpu: &Gpu, output: &IDXGIOutput1, hwnd_raw: u64, prev: Option<Agent>, deadline: Instant) -> Result<Capture> {
        let dev = device_name(output)?;
        let target = format!("window:{hwnd_raw}|{dev}");
        let a = Agent::open(gpu, &target, prev, deadline)?;
        let (width, height, fp16) = (a.width, a.height, a.fp16);
        Ok(Capture {
            src: Source::Agent(a),
            image: None,
            grabbed: false,
            width,
            height,
            rotation: 0,
            hdr_info: crate::hdr::DisplayHdrInfo::sdr(),
            fp16,
        })
    }

    /// Staging texture holding the last grabbed frame, allocated on first use
    /// in the matching pixel format (`R16G16B16A16_FLOAT` for HDR, `B8G8R8A8_UNORM` for SDR).
    pub fn image(&mut self, gpu: &Gpu) -> Result<&ID3D11Texture2D> {
        if self.image.is_none() {
            let tex = if self.fp16 {
                fp16_texture(gpu, self.width, self.height, 0)?
            } else {
                bgra_texture(gpu, self.width, self.height, 0)?
            };
            self.image = Some(tex);
        }
        Ok(self.image.as_ref().expect("created above"))
    }

    /// The agent behind this capture, kept for the next one (see `Agent::open`).
    pub fn into_agent(self) -> Option<Agent> {
        match self.src {
            Source::Agent(a) => Some(a),
            _ => None,
        }
    }

    pub(crate) fn set_target_fps(&mut self, fps: u32, refresh_hz: u32) -> Result<()> {
        match &mut self.src {
            Source::Wgc(w) => {
                w.set_target_fps(fps, refresh_hz);
                Ok(())
            }
            Source::Agent(a) => a.set_target_fps(fps, refresh_hz),
            Source::Dxgi { .. } | Source::Gdi(_) => Ok(()),
        }
    }

    /// Pauses or resumes the console-user WGC capture agent when active;
    /// no-op for in-process WGC or DXGI duplication.
    pub fn set_paused(&mut self, paused: bool) {
        if let Source::Agent(a) = &mut self.src {
            a.set_paused(paused);
        }
    }

    /// Whether the image comes from WGC (without the pointer).
    #[cfg(test)]
    pub fn is_wgc(&self) -> bool {
        matches!(self.src, Source::Wgc(_) | Source::Agent(_))
    }

    /// Whether the image comes from the GDI `BitBlt` fallback backend.
    pub fn is_gdi(&self) -> bool {
        matches!(self.src, Source::Gdi(_))
    }

    /// Diagnostic counters when capturing via DXGI duplication.
    pub fn dxgi_diag(&self) -> Option<DxgiDiag> {
        match &self.src {
            Source::Dxgi { diag, .. } => Some(*diag),
            _ => None,
        }
    }

    /// What the image comes from, for the log.
    pub fn kind(&self) -> &'static str {
        match self.src {
            Source::Dxgi { .. } => "DXGI duplication",
            Source::Wgc(_) => "WGC",
            Source::Agent(_) => "WGC in the user's agent",
            Source::Gdi(_) => "GDI BitBlt fallback",
        }
    }

    /// The image's size once turned upright.
    pub fn upright_size(&self) -> (u32, u32) {
        if self.rotation % 180 == 90 { (self.height, self.width) } else { (self.width, self.height) }
    }

    /// Shared ring textures when capturing via `wgc::Agent`, so shaders can
    /// read directly from the acquired slot without copying into `self.image`.
    pub fn agent_ring(&self) -> Option<Vec<ID3D11Texture2D>> {
        match &self.src {
            Source::Agent(a) => Some(a.ring_textures()),
            _ => None,
        }
    }

    /// Grabs directly from `wgc::Agent` without copying into `self.image`.
    pub fn grab_agent_with(&mut self, timeout_ms: u32, on_slot: impl FnMut(usize)) -> Option<Result<Grab>> {
        match &self.src {
            Source::Agent(a) => Some(a.grab_with(timeout_ms, on_slot)),
            _ => None,
        }
    }

    /// For a new picture from this capture: a still screen brings no new
    /// image, so the last one is used again. With `wgc::Agent` straight from
    /// its slot (`on_slot`, as in `grab_agent_with`), else it is still in
    /// `image`. False if there is none (a new one comes with the next update).
    pub fn again(&self, on_slot: impl FnOnce(usize)) -> bool {
        match &self.src {
            Source::Agent(a) => a.again_with(on_slot),
            _ => false,
        }
    }

    /// `image` holds the last grabbed image (see `again`).
    pub fn has_image(&self) -> bool {
        self.grabbed
    }

    pub fn grab(&mut self, gpu: &Gpu, timeout_ms: u32) -> Result<Grab> {
        if self.image.is_none() {
            let tex = if self.fp16 {
                fp16_texture(gpu, self.width, self.height, 0)?
            } else {
                bgra_texture(gpu, self.width, self.height, 0)?
            };
            self.image = Some(tex);
        }
        let image = self.image.as_ref().expect("created above");
        let expected_fp16 = self.fp16;
        let g = match &mut self.src {
            Source::Dxgi { dupl, diag } => grab_dxgi(dupl, diag, image, expected_fp16, gpu, timeout_ms),
            Source::Wgc(w) => w.grab(gpu, image, timeout_ms),
            Source::Agent(a) => a.grab(gpu, image, timeout_ms),
            Source::Gdi(gdi) => grab_gdi(gdi, image, gpu, timeout_ms),
        };
        if matches!(g, Ok(Grab::New { .. })) {
            self.grabbed = true;
        }
        g
    }
}

/// Distinguish AcquireNextFrame from the same HRESULT while opening DXGI.
#[derive(Debug)]
pub(crate) struct AcquireFrameInvalidCall;

impl std::fmt::Display for AcquireFrameInvalidCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AcquireNextFrame (DXGI_ERROR_INVALID_CALL)")
    }
}

struct FrameGuard<'a>(&'a IDXGIOutputDuplication);

impl Drop for FrameGuard<'_> {
    fn drop(&mut self) {
        // The projected ReleaseFrame() folds all successful HRESULTs into Ok(()).
        let hr = unsafe { (Interface::vtable(self.0).ReleaseFrame)(Interface::as_raw(self.0)) };
        if hr != S_OK {
            log!("DXGI ReleaseFrame returned HRESULT=0x{:08X}", hr.0);
        }
    }
}

/// Per Microsoft's `IDXGIOutputDuplication::AcquireNextFrame` contract, a
/// desktop image update is present only when `LastPresentTime != 0`. Accepting
/// `LastPresentTime == 0` on a fresh duplication (e.g. idle Winlogon right
/// after RDP disconnect) copies an uninitialized all-black surface and blocks
/// composition-nudge recovery.
fn dxgi_frame_is_fresh(last_present_time: i64) -> bool {
    last_present_time != 0
}

fn grab_dxgi(
    dupl: &IDXGIOutputDuplication,
    diag: &mut DxgiDiag,
    image: &ID3D11Texture2D,
    expected_fp16: bool,
    gpu: &Gpu,
    timeout_ms: u32,
) -> Result<Grab> {
    unsafe {
        let acquired = {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match dupl.AcquireNextFrame(timeout_ms, &mut info, &mut res) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    diag.wait_timeouts = diag.wait_timeouts.saturating_add(1);
                    return Ok(Grab::Timeout);
                }
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => return Ok(Grab::Lost),
                Err(e) if e.code() == DXGI_ERROR_INVALID_CALL => return Err(e).context(AcquireFrameInvalidCall),
                Err(e) => return Err(e).context("AcquireNextFrame"),
            }
            (info, res)
        };
        // `_guard` is declared before `(info, res)`, so `res` and `tex` are always
        // released before `ReleaseFrame()` runs—including on error return.
        let _guard = FrameGuard(dupl);
        let (info, res) = acquired;
        let fresh = dxgi_frame_is_fresh(info.LastPresentTime);
        if !fresh {
            diag.zero_present_ok = diag.zero_present_ok.saturating_add(1);
            if info.LastMouseUpdateTime != 0 {
                diag.mouse_only_updates = diag.mouse_only_updates.saturating_add(1);
            }
            if info.AccumulatedFrames == 0 {
                diag.zero_accumulated = diag.zero_accumulated.saturating_add(1);
            }
        }
        if fresh {
            let tex: ID3D11Texture2D = res.context("DXGI returned a frame without a texture")?.cast()?;
            let mut td = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut td);
            let actual_fp16 = td.Format == DXGI_FORMAT_R16G16B16A16_FLOAT;
            if actual_fp16 != expected_fp16 {
                // Display toggled HDR/SDR or driver switched surface format:
                // rebuild capture + shader views cleanly instead of silently
                // failing CopyResource due to mismatched formats.
                return Ok(Grab::FormatMismatch { actual_fp16 });
            }
            gpu.ctx.CopyResource(image, &tex);
        }
        Ok(if fresh { Grab::New { present_qpc: info.LastPresentTime } } else { Grab::Timeout })
    }
}

/// Fast 32x32 grid check on a top-down 32bpp BGRX buffer to detect an all-black
/// framebuffer (e.g. DPMS-off monitor or disconnected RDP WDDM surface).
fn is_bgrx_all_black(buf: &[u8], width: u32, height: u32) -> bool {
    if width == 0 || height == 0 || buf.len() < (width as usize) * (height as usize) * 4 {
        return true;
    }
    let samples_x = width.min(32);
    let samples_y = height.min(32);
    for sy in 0..samples_y {
        let y = ((sy as u64 * height as u64) / samples_y as u64) as usize;
        let row = y * (width as usize) * 4;
        for sx in 0..samples_x {
            let x = ((sx as u64 * width as u64) / samples_x as u64) as usize;
            let off = row + x * 4;
            if (buf[off] | buf[off + 1] | buf[off + 2]) != 0 {
                return false;
            }
        }
    }
    true
}

fn grab_gdi(gdi: &mut GdiCapture, image: &ID3D11Texture2D, gpu: &Gpu, timeout_ms: u32) -> Result<Grab> {
    if let Some(prev) = gdi.last_grab {
        let elapsed = prev.elapsed();
        if elapsed < GDI_FRAME_INTERVAL {
            let rem = GDI_FRAME_INTERVAL - elapsed;
            let cap_wait = Duration::from_millis(timeout_ms as u64);
            if cap_wait < rem {
                if !cap_wait.is_zero() {
                    std::thread::sleep(cap_wait);
                }
                return Ok(Grab::Timeout);
            }
            std::thread::sleep(rem);
        }
    }
    unsafe {
        let hdc_screen = GetDC(None);
        if hdc_screen.is_invalid() {
            anyhow::bail!("GetDC(NULL) failed while capturing desktop");
        }
        let ok = BitBlt(
            gdi.dc_mem,
            0,
            0,
            gdi.width as i32,
            gdi.height as i32,
            Some(hdc_screen),
            gdi.left,
            gdi.top,
            SRCCOPY | CAPTUREBLT,
        );
        let _ = ReleaseDC(None, hdc_screen);
        ok.context("BitBlt desktop capture")?;
        gdi.last_grab = Some(Instant::now());
        let byte_len = (gdi.width as usize) * (gdi.height as usize) * 4;
        let slice = std::slice::from_raw_parts(gdi.bits, byte_len);
        if is_bgrx_all_black(slice, gdi.width, gdi.height) {
            gdi.consecutive_black = gdi.consecutive_black.saturating_add(1);
            if gdi.consecutive_black == 3 && !gdi.reported_all_black {
                gdi.reported_all_black = true;
                log!(
                    "GDI fallback: 3 consecutive all-black frames on {}x{} at ({}, {}); \
                     physical display may be powered off, DPMS asleep, or stalled after RDP disconnect",
                    gdi.width,
                    gdi.height,
                    gdi.left,
                    gdi.top
                );
            }
        } else {
            gdi.consecutive_black = 0;
        }
        gpu.ctx.UpdateSubresource(image, 0, None, gdi.bits as *const _, gdi.width * 4, 0);
        let mut qpc = 0i64;
        let _ = QueryPerformanceCounter(&mut qpc);
        Ok(Grab::New { present_qpc: qpc })
    }
}

#[cfg(test)]
mod tests {
    use super::{Capture, Grab, dxgi_frame_is_fresh, is_bgrx_all_black};

    #[test]
    fn dxgi_zero_last_present_time_is_never_treated_as_fresh() {
        assert!(!dxgi_frame_is_fresh(0));
        assert!(dxgi_frame_is_fresh(1));
        assert!(dxgi_frame_is_fresh(123_456_789));
    }

    #[test]
    fn bgrx_black_detector_ignores_alpha_and_detects_non_black_pixels() {
        let mut buf = vec![0u8; 64 * 64 * 4];
        // Alpha-only bytes (0xFF) with zero RGB are still black.
        for px in buf.chunks_exact_mut(4) {
            px[3] = 0xFF;
        }
        assert!(is_bgrx_all_black(&buf, 64, 64));

        // Setting a single sampled pixel's B/G/R channel makes it non-black.
        let off = (32 * 64 + 32) * 4;
        buf[off + 1] = 12;
        assert!(!is_bgrx_all_black(&buf, 64, 64));
    }

    #[test]
    fn gdi_fallback_captures_live_display_into_d3d11_texture() {
        let state = crate::monitors::Selection::default();
        let mut gpu = None;
        let Ok((output, _rect, _)) = crate::monitors::open_with_gpu(&state, &mut gpu) else {
            return;
        };
        let gpu = gpu.expect("gpu initialized by open_with_gpu");
        let mut cap = Capture::gdi(&output).expect("Capture::gdi must open on active display");
        assert!(cap.is_gdi());
        assert!(!cap.is_wgc());
        assert!(!cap.fp16);
        assert!(cap.width > 0 && cap.height > 0);
        let grab = cap.grab(&gpu, 200).expect("GDI grab must succeed");
        match grab {
            Grab::New { present_qpc } => assert!(present_qpc > 0),
            _ => panic!("expected Grab::New on first GDI BitBlt grab"),
        }
        assert!(cap.has_image());
    }
}
