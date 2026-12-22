//! D3D11 device setup shared by capture, encode, decode and display, and the
//! HLSL compiler the shaders share.

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Foundation::{HMODULE, LUID, RECT},
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
                Fxc::D3DCompile, ID3DBlob,
            },
            Direct3D11::{
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
                D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
            },
            Dxgi::{
                CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1,
                IDXGIOutput1,
            },
        },
    },
    core::{Interface, PCSTR},
};

/// Compiles entry point `entry` of the HLSL `src` for `target` (e.g. `ps_5_0`).
/// Each one is compiled once per process: nine of them took about 0.23 s on
/// every new picture, e.g. each display switch (2026-11-28). `src` is static,
/// so its address and length tell the sources apart.
pub fn compile_hlsl(src: &'static str, entry: PCSTR, target: PCSTR) -> Result<Vec<u8>> {
    type Key = (usize, usize, String);
    static CACHE: std::sync::Mutex<Vec<(Key, Vec<u8>)>> = std::sync::Mutex::new(Vec::new());
    let name = unsafe { format!("{}/{}", entry.display(), target.display()) };
    let key = (src.as_ptr() as usize, src.len(), name);
    if let Some((_, code)) = CACHE.lock().unwrap().iter().find(|(k, _)| *k == key) {
        return Ok(code.clone());
    }
    let bytes = unsafe {
        let mut code: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
        if let Err(e) =
            D3DCompile(src.as_ptr() as *const _, src.len(), PCSTR::null(), None, None, entry, target, 0, 0, &mut code, Some(&mut errors))
        {
            let msg = errors.map(|b| {
                let p = std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize());
                String::from_utf8_lossy(p).into_owned()
            });
            bail!("shader {}: {e} {}", key.2, msg.unwrap_or_default());
        }
        let code = code.context("no shader code")?;
        std::slice::from_raw_parts(code.GetBufferPointer() as *const u8, code.GetBufferSize()).to_vec()
    };
    CACHE.lock().unwrap().push((key, bytes.clone()));
    Ok(bytes)
}

/// Only route-specific failures are eligible for a chroma fallback. Device loss,
/// allocation failures and swap-chain errors keep their normal recovery paths.
pub(crate) fn route_rejected(err: &anyhow::Error) -> bool {
    use windows::Win32::{Foundation::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL},
        Graphics::Dxgi::{DXGI_ERROR_INVALID_CALL, DXGI_ERROR_UNSUPPORTED}};
    matches!(err.downcast_ref::<windows::core::Error>().map(|e| e.code()),
        Some(E_FAIL | E_INVALIDARG | E_NOINTERFACE | E_NOTIMPL | DXGI_ERROR_INVALID_CALL | DXGI_ERROR_UNSUPPORTED))
}

pub struct Gpu {
    pub device: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    pub adapter: IDXGIAdapter1,
    pub luid: LUID,
    pub target_luid: LUID,
    pub name: String,
    pub is_warp: bool,
}

// Only idle host devices are pooled. Two live sessions must not interleave
// shader bindings and Dispatch on the same D3D11 immediate context.
static IDLE: std::sync::Mutex<Vec<Gpu>> = std::sync::Mutex::new(Vec::new());

impl Gpu {
    pub(crate) fn park(self) {
        if self.is_warp || self.device_removed_reason().is_some() { return; }
        unsafe { self.ctx.ClearState(); self.ctx.Flush(); }
        let mut idle = IDLE.lock().unwrap();
        if !idle.iter().any(|g| g.luid == self.luid) { idle.push(self); }
    }
    /// A multithreaded device on `adapter`; media operations probe their own support.
    pub fn new(adapter: IDXGIAdapter1) -> Result<Gpu> {
        unsafe {
            let create = |flags| {
                let mut device = None;
                let mut ctx = None;
                D3D11CreateDevice(
                    &adapter,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    flags,
                    Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut ctx),
                )?;
                Ok::<_, windows::core::Error>((device, ctx))
            };
            let (device, ctx) = create(D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT)
                .or_else(|e| {
                    if crate::capture::needs_recheck(e.code()) { return Err(e); }
                    crate::log!("D3D11 video device unavailable ({e}); retrying BGRA on the same adapter");
                    create(D3D11_CREATE_DEVICE_BGRA_SUPPORT)
                })
                .context("D3D11CreateDevice")?;
            let device: ID3D11Device = device.context("no device")?;
            let ctx = ctx.context("no context")?;
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            // Ask WDDM for high GPU scheduling priority (like Sunshine/OBS) so
            // hardware encode/decode is not throttled behind background work.
            if let Ok(dxgi) = device.cast::<IDXGIDevice>() {
                let _ = dxgi.SetGPUThreadPriority(7);
            }
            Self::from_parts(device, ctx, adapter)
        }
    }

    fn from_parts(device: ID3D11Device, ctx: ID3D11DeviceContext, adapter: IDXGIAdapter1) -> Result<Self> {
        let desc = unsafe { adapter.GetDesc1()? };
        let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
        let name = String::from_utf16_lossy(&desc.Description[..len]);
        Ok(Self { device, ctx, adapter, luid: desc.AdapterLuid, target_luid: desc.AdapterLuid, name, is_warp: false })
    }

    /// Borrow the same hardware device and context for a production video-processor probe.
    pub(crate) fn for_device(device: &ID3D11Device) -> Result<Self> {
        unsafe { Self::from_parts(device.clone(), device.GetImmediateContext()?, device.cast::<IDXGIDevice>()?.GetAdapter()?.cast()?) }
    }

    pub fn new_or_warp(adapter: IDXGIAdapter1) -> Result<Gpu> {
        let target_luid = unsafe { adapter.GetDesc1()? }.AdapterLuid;
        let cached = {
            let mut idle = IDLE.lock().unwrap();
            idle.iter().position(|g| g.luid == target_luid).map(|i| idle.swap_remove(i))
        };
        if let Some(mut gpu) = cached && gpu.device_removed_reason().is_none() {
            gpu.adapter = adapter;
            return Ok(gpu);
        }
        Self::new(adapter).or_else(|err| {
            if err.downcast_ref::<windows::core::Error>().is_some_and(|e| crate::capture::needs_recheck(e.code())) {
                return Err(err);
            }
            crate::log!("D3D11 target device unavailable ({err:#}); falling back to WARP");
            let mut gpu = Self::warp().with_context(|| format!("target adapter failed: {err:#}"))?;
            gpu.target_luid = target_luid;
            Ok(gpu)
        })
    }

    /// The adapter that drives the main display (the one at desktop 0,0), and that output.
    pub fn for_primary_output() -> Result<(Gpu, IDXGIOutput1, RECT)> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let mut i = 0;
            while let Ok(adapter) = factory.EnumAdapters1(i) {
                i += 1;
                let mut j = 0;
                while let Ok(output) = adapter.EnumOutputs(j) {
                    j += 1;
                    let d = output.GetDesc()?;
                    let r = d.DesktopCoordinates;
                    if d.AttachedToDesktop.as_bool() && r.left == 0 && r.top == 0 {
                        return Ok((Gpu::new(adapter)?, output.cast()?, r));
                    }
                }
            }
            bail!("{}", crate::monitors::NO_DISPLAY)
        }
    }

    /// The first hardware adapter (for the viewer's decoder and window).
    pub fn default_adapter() -> Result<Gpu> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            Gpu::new(factory.EnumAdapters1(0).context("no graphics adapter")?)
        }
    }

    /// Software WARP D3D11 device fallback when hardware GPUs are unavailable
    /// or repeatedly fail with `DXGI_ERROR_DEVICE_REMOVED`.
    pub fn warp() -> Result<Gpu> {
        unsafe {
            let mut device = None;
            let mut ctx = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
            .context("D3D11CreateDevice(WARP)")?;
            let device: ID3D11Device = device.context("no WARP device")?;
            let ctx = ctx.context("no WARP context")?;
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let adapter: IDXGIAdapter1 = device.cast::<IDXGIDevice>()?.GetAdapter()?.cast()?;
            let desc = adapter.GetDesc1()?;
            let len = desc.Description.iter().position(|&c| c == 0).unwrap_or(desc.Description.len());
            let name = format!("{} (WARP)", String::from_utf16_lossy(&desc.Description[..len]));
            Ok(Gpu { device, ctx, adapter, luid: desc.AdapterLuid, target_luid: desc.AdapterLuid, name, is_warp: true })
        }
    }

    /// Returns the device-removed reason if this D3D11 device has been lost.
    pub fn device_removed_reason(&self) -> Option<windows::core::Error> {
        unsafe { self.device.GetDeviceRemovedReason().err() }
    }

    /// DXGI enumeration order, without opening devices or filtering render-only adapters.
    pub(crate) fn hardware_adapters(factory: &IDXGIFactory1) -> impl Iterator<Item = (LUID, IDXGIAdapter1)> + '_ {
        (0..).map_while(|i| unsafe { factory.EnumAdapters1(i).ok() }).filter_map(|adapter| {
            let desc = unsafe { adapter.GetDesc1().ok()? };
            (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0).then_some((desc.AdapterLuid, adapter))
        })
    }

    pub(crate) fn by_luid(factory: &IDXGIFactory1, luid: LUID) -> Result<Self> {
        let (_, adapter) = Self::hardware_adapters(factory).find(|(id, _)| *id == luid).context("viewer adapter disappeared")?;
        Self::new(adapter)
    }

    /// Other hardware DXGI adapters (host fallback, excluding the capture adapter).
    pub fn fallback_hardware_adapters(exclude_luid: LUID) -> Vec<IDXGIAdapter1> {
        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else { return Vec::new() };
        Self::hardware_adapters(&factory).filter(|(id, _)| *id != exclude_luid).map(|(_, a)| a).collect()
    }
}
