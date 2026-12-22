//! H.264 and HEVC decoding with the Media Foundation decoders that ship with Windows,
//! running on the GPU (D3D11) with a CPU software MFT fallback that uploads NV12
//! frames to a D3D11 texture when hardware decoding is unavailable or unstable.
//! Low-latency mode makes it hand out each frame as soon as it is decoded instead
//! of keeping a reorder buffer.

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Graphics::{
            Direct3D11::{
                D3D11_BIND_DECODER, D3D11_BIND_SHADER_RESOURCE, D3D11_CPU_ACCESS_WRITE,
                D3D11_FORMAT_SUPPORT_SHADER_SAMPLE, D3D11_MAP_WRITE, D3D11_MAPPED_SUBRESOURCE,
                D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
                ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, ID3D11VideoDevice,
            },
            Dxgi::Common::{DXGI_FORMAT_AYUV, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC},
        },
        Media::MediaFoundation::*,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
    },
    core::{GUID, Interface},
};

use crate::{
    gpu::Gpu,
    mf::{self, Codec, pack},
};

/// A decoded frame: one slice of the decoder's texture array (or slice 0 of an uploaded NV12 texture).
pub struct Picture {
    pub tex: ID3D11Texture2D,
    pub slice: u32,
    pub(crate) desc: D3D11_TEXTURE2D_DESC,
    /// Holding the hardware sample keeps the decoder from reusing its texture.
    _sample: Option<IMFSample>,
}

/// Only this chroma profile failed; never discard functioning HEVC 4:2:0 for it.
#[derive(Debug)]
pub(crate) struct AyuvUnavailable;
impl std::fmt::Display for AyuvUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("HEVC 4:4:4 AYUV output unavailable") }
}
impl std::error::Error for AyuvUnavailable {}

impl Picture {
    pub(crate) fn new(tex: ID3D11Texture2D, slice: u32, sample: Option<IMFSample>) -> Self {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { tex.GetDesc(&mut desc) };
        Self { tex, slice, desc, _sample: sample }
    }

    pub(crate) fn is_ayuv(&self) -> bool { self.desc.Format == DXGI_FORMAT_AYUV }
}

enum Mode {
    Hardware {
        _mgr: IMFDXGIDeviceManager,
    },
    Software {
        ctx: ID3D11DeviceContext,
        staging_ring: Option<SoftwareUpload>,
        output_sample: Option<(IMFSample, IMFMediaBuffer)>,
        out_buf_size: u32,
        provides_samples: bool,
        default_stride: u32,
    },
}

struct SoftwareUpload {
    size: (u32, u32),
    staging: [ID3D11Texture2D; 2],
    next: usize,
    texture: ID3D11Texture2D,
}

pub struct Decoder {
    mft: IMFTransform,
    mode: Mode,
    device: ID3D11Device,
    size: (u32, u32),
    expect_444: bool,
    index: i64,
}

impl Decoder {
    pub fn new(device: &ID3D11Device, width: u32, height: u32, codec: Codec) -> Result<Decoder> {
        Self::for_stream(device, width, height, codec, false)
    }

    pub(crate) fn for_stream(device: &ID3D11Device, width: u32, height: u32, codec: Codec, expect_444: bool) -> Result<Self> {
        mf::init_thread()?;
        unsafe {
            let mft = create_mft(codec)?;
            let attrs = mft.GetAttributes()?;
            if attrs.GetUINT32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
                bail!("the {} decoder cannot use D3D11", codec.name());
            }
            attrs.SetUINT32(&MF_LOW_LATENCY, 1)?;
            let mgr = mf::attach_device(&mft, device)?;
            set_input_type(&mft, width, height, codec)?;
            let mut d = Decoder {
                mft,
                mode: Mode::Hardware { _mgr: mgr },
                device: device.clone(),
                size: (width, height),
                expect_444,
                index: 0,
            };
            d.pick_output(false)?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(d)
        }
    }

    /// CPU software decoder using the built-in Media Foundation MFT without binding
    /// a D3D11 device manager; decoded NV12 frames are uploaded onto `gpu`.
    pub fn new_software(gpu: &Gpu, width: u32, height: u32, codec: Codec) -> Result<Decoder> {
        mf::init_thread()?;
        unsafe {
            let mft = create_mft(codec)?;
            if let Ok(attrs) = mft.GetAttributes() {
                let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            set_input_type(&mft, width, height, codec)?;
            let mut d = Decoder {
                mft,
                mode: Mode::Software {
                    ctx: gpu.ctx.clone(),
                    staging_ring: None,
                    output_sample: None,
                    out_buf_size: 0,
                    provides_samples: false,
                    default_stride: width,
                },
                device: gpu.device.clone(),
                size: (width, height),
                expect_444: false,
                index: 0,
            };
            d.pick_output(false)?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(d)
        }
    }

    pub fn is_software(&self) -> bool {
        matches!(self.mode, Mode::Software { .. })
    }

    /// Whether this machine can decode `codec` on `device` (for HEVC Windows
    /// needs the "HEVC Video Extensions" package from the Store).
    pub fn available(device: &ID3D11Device, codec: Codec) -> Result<()> {
        Decoder::new(device, 1920, 1080, codec).map(drop)
    }

    /// Fast startup probe for Windows HEVC hardware decoding: checks that the
    /// GPU exposes `D3D11_DECODER_PROFILE_HEVC_VLD_MAIN` with NV12 and that the
    /// Store "HEVC Video Extensions" MFT activates and reports D3D11 awareness,
    /// without allocating 1080p DXVA surfaces or starting a dummy stream.
    pub fn probe_hevc(device: &ID3D11Device) -> Result<()> {
        const HEVC_VLD_MAIN: GUID = GUID::from_u128(0x5b11d51b_2f4c_4452_bcc3_09f2a1160cc0);
        mf::init_thread()?;
        unsafe {
            let vd = device.cast::<ID3D11VideoDevice>().context("ID3D11VideoDevice unavailable")?;
            let has_profile = (0..vd.GetVideoDecoderProfileCount())
                .any(|i| vd.GetVideoDecoderProfile(i).is_ok_and(|g| g == HEVC_VLD_MAIN));
            if !has_profile || !vd.CheckVideoDecoderFormat(&HEVC_VLD_MAIN, DXGI_FORMAT_NV12).is_ok_and(|b| b.as_bool()) {
                bail!("GPU does not support HEVC hardware decoding");
            }
            let mft = create_mft(Codec::Hevc)?;
            let aware = mft.GetAttributes().and_then(|a| a.GetUINT32(&MF_SA_D3D11_AWARE)).unwrap_or(0);
            if let Ok(s) = mft.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
            if aware == 0 {
                bail!("the HEVC decoder cannot use D3D11");
            }
        }
        Ok(())
    }

    /// Codec bits advertised by a viewer on this device.
    pub fn probe_hevc_caps(device: &ID3D11Device) -> Result<u8> {
        use crate::proto::{CAN_HEVC, CAN_HEVC444};
        Self::probe_hevc(device)?;
        Ok(CAN_HEVC | if Self::can_444(device) { CAN_HEVC444 } else { 0 })
    }

    /// Main 4:4:4 DXVA output plus at least one real AYUV presentation route.
    pub fn can_444(device: &ID3D11Device) -> bool {
        const HEVC_MAIN_444: GUID = GUID::from_u128(0x4008018f_f537_4b36_98cf_61af8a2c1a33);
        unsafe {
            let Ok(vd) = device.cast::<ID3D11VideoDevice>() else { return false };
            let has = (0..vd.GetVideoDecoderProfileCount()).any(|i| vd.GetVideoDecoderProfile(i).is_ok_and(|g| g == HEVC_MAIN_444));
            if !has || !vd.CheckVideoDecoderFormat(&HEVC_MAIN_444, DXGI_FORMAT_AYUV).is_ok_and(|b| b.as_bool()) {
                return false;
            }
            crate::torgb::ToRgb::can_sample_ayuv(device)
                || Gpu::for_device(device).is_ok_and(|gpu| crate::present::probe_ayuv_vp(&gpu).is_ok())
        }
    }

    /// The decoder may initially list only NV12 before parsing the first access unit.
    fn pick_output(&mut self, stream_change: bool) -> Result<()> {
        unsafe {
            let types: Vec<IMFMediaType> = (0..).map_while(|i| self.mft.GetOutputAvailableType(0, i).ok()).collect();
            if stream_change && self.expect_444 && !types.iter().any(|t| mf::subtype(t) == Some(MFVideoFormat_AYUV)) {
                return Err(anyhow::Error::new(AyuvUnavailable).context("MFT stream change did not offer AYUV"));
            }
            let software = self.is_software();
            let candidates: &[(GUID, windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT)] = if software {
                &[(MFVideoFormat_NV12, DXGI_FORMAT_NV12)]
            } else if self.expect_444 {
                &[(MFVideoFormat_AYUV, DXGI_FORMAT_AYUV), (MFVideoFormat_NV12, DXGI_FORMAT_NV12)]
            } else {
                &[(MFVideoFormat_NV12, DXGI_FORMAT_NV12), (MFVideoFormat_AYUV, DXGI_FORMAT_AYUV)]
            };
            let (t, format) = candidates
                .iter()
                .find_map(|(f, d)| types.iter().find(|t| mf::subtype(t) == Some(*f)).map(|t| (t, *d)))
                .context("decoder has no NV12 or AYUV output")?;
            if !software {
                // Pictures the viewer's shader can read without a copy, where the
                // graphics card allows it.
                let readable = self.device.CheckFormatSupport(format).is_ok_and(|s| s & D3D11_FORMAT_SUPPORT_SHADER_SAMPLE.0 as u32 != 0);
                let bind = D3D11_BIND_DECODER.0 as u32 | if readable { D3D11_BIND_SHADER_RESOURCE.0 as u32 } else { 0 };
                if let Ok(a) = self.mft.GetOutputStreamAttributes(0) {
                    let _ = a.SetUINT32(&MF_SA_D3D11_BINDFLAGS, bind);
                }
            }
            self.mft.SetOutputType(0, t, 0).context("decoder SetOutputType")?;
            if let Ok(v) = t.GetUINT64(&MF_MT_FRAME_SIZE) {
                self.size = ((v >> 32) as u32, v as u32);
            }
            if let Mode::Software { out_buf_size, provides_samples, default_stride, output_sample, .. } = &mut self.mode {
                let info = self.mft.GetOutputStreamInfo(0).context("decoder GetOutputStreamInfo")?;
                let flags = info.dwFlags;
                *provides_samples = (flags
                    & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32))
                    != 0;
                let stride = t
                    .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                    .map(|v| (v as i32).unsigned_abs())
                    .ok()
                    .filter(|&s| s >= self.size.0)
                    .unwrap_or(self.size.0);
                *default_stride = stride;
                let min_nv12 = stride.saturating_mul(self.size.1.saturating_mul(3) / 2);
                *out_buf_size = info.cbSize.max(min_nv12).max(1);
                *output_sample = None; // The old sample belongs to the previous output type.
            }
            Ok(())
        }
    }

    /// Feeds one frame; returns the newest decoded picture, if any came out.
    pub fn decode(&mut self, data: &[u8]) -> Result<Option<Picture>> {
        let sample = mf::sample_from_bytes(data, self.index * 166_667)?;
        self.index += 1;
        let mut last = None;
        unsafe {
            if let Err(e) = self.mft.ProcessInput(0, &sample, 0) {
                if e.code() != MF_E_NOTACCEPTING {
                    return Err(e).context("decoder ProcessInput");
                }
                last = self.drain()?;
                self.mft.ProcessInput(0, &sample, 0).context("decoder ProcessInput")?;
            }
        }
        Ok(self.drain()?.or(last))
    }

    fn drain(&mut self) -> Result<Option<Picture>> {
        let mut last = None;
        loop {
            unsafe {
                let provided = match &mut self.mode {
                    Mode::Software { provides_samples: false, out_buf_size, output_sample, .. } => {
                        if output_sample.is_none() {
                            let s = mf::create_sample()?;
                            let b = mf::create_memory_buffer(*out_buf_size)?;
                            s.AddBuffer(&b)?;
                            *output_sample = Some((s, b));
                        }
                        let (s, b) = output_sample.as_ref().expect("created above");
                        b.SetCurrentLength(0)?;
                        s.DeleteAllItems()?;
                        s.SetSampleFlags(0)?;
                        Some(s.clone())
                    }
                    _ => None,
                };
                let mut buf = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: std::mem::ManuallyDrop::new(provided),
                    ..Default::default()
                }];
                let mut status = 0u32;
                let r = self.mft.ProcessOutput(0, &mut buf, &mut status);
                let sample = std::mem::ManuallyDrop::take(&mut buf[0].pSample);
                drop(std::mem::ManuallyDrop::take(&mut buf[0].pEvents));
                match r {
                    Ok(()) => {}
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(last),
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.pick_output(true)?;
                        continue;
                    }
                    Err(e) => return Err(e).context("decoder ProcessOutput"),
                }
                let sample = sample.context("decoder gave no sample")?;
                last = Some(if self.is_software() {
                    self.upload_software_sample(&sample)?
                } else {
                    let dxgi: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast().context("decoder output is not on the GPU")?;
                    let mut p = std::ptr::null_mut();
                    dxgi.GetResource(&ID3D11Texture2D::IID, &mut p)?;
                    let tex = ID3D11Texture2D::from_raw(p);
                    let pic = Picture::new(tex, dxgi.GetSubresourceIndex()?, Some(sample));
                    if self.expect_444 && !pic.is_ayuv() {
                        return Err(anyhow::Error::new(AyuvUnavailable).context("MFT returned a non-AYUV texture for a 4:4:4 stream"));
                    }
                    pic
                });
            }
        }
    }

    fn upload_software_sample(&mut self, sample: &IMFSample) -> Result<Picture> {
        let (w, h) = (self.size.0 & !1, self.size.1 & !1);
        if w == 0 || h == 0 {
            bail!("invalid software decoded frame size {}x{}", self.size.0, self.size.1);
        }
        let Mode::Software { ctx, staging_ring, default_stride, .. } = &mut self.mode else {
            unreachable!();
        };
        unsafe {
            if staging_ring.as_ref().is_none_or(|u| u.size != (w, h)) {
                let sd = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                    MiscFlags: 0,
                };
                let stage = || -> Result<ID3D11Texture2D> {
                    let mut st = None;
                    self.device.CreateTexture2D(&sd, None, Some(&mut st)).context("CreateTexture2D(sw staging)")?;
                    st.context("no sw staging texture")
                };

                let readable = self
                    .device
                    .CheckFormatSupport(DXGI_FORMAT_NV12)
                    .is_ok_and(|s| s & D3D11_FORMAT_SUPPORT_SHADER_SAMPLE.0 as u32 != 0);
                let ud = D3D11_TEXTURE2D_DESC {
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: if readable { D3D11_BIND_SHADER_RESOURCE.0 as u32 } else { 0 },
                    CPUAccessFlags: 0,
                    ..sd
                };
                let mut up = None;
                self.device.CreateTexture2D(&ud, None, Some(&mut up)).context("CreateTexture2D(sw NV12)")?;
                *staging_ring = Some(SoftwareUpload {
                    size: (w, h), staging: [stage()?, stage()?], next: 0, texture: up.context("no sw NV12 texture")?,
                });
            }
            let ring = staging_ring.as_mut().expect("created above");
            let st = &ring.staging[ring.next];
            let up = &ring.texture;

            let buf = sample.ConvertToContiguousBuffer().context("software decoder buffer")?;
            let (src_ptr, src_pitch, locked_2d) = if let Ok(buf2d) = buf.cast::<IMF2DBuffer>() {
                let mut ptr = std::ptr::null_mut();
                let mut pitch = 0i32;
                buf2d.Lock2D(&mut ptr, &mut pitch).context("Lock2D")?;
                (ptr as *const u8, pitch.unsigned_abs() as usize, Some(buf2d))
            } else {
                let mut ptr = std::ptr::null_mut();
                let mut len = 0u32;
                buf.Lock(&mut ptr, None, Some(&mut len)).context("Lock")?;
                let pitch = (*default_stride).max(w) as usize;
                let need = pitch.saturating_mul(h as usize * 3 / 2);
                if (len as usize) < need {
                    let _ = buf.Unlock();
                    bail!("software decoder NV12 buffer too small ({len} < {need})");
                }
                (ptr as *const u8, pitch, None)
            };

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            let map_res = ctx.Map(st, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped)).context("Map(sw staging)");
            if let Ok(()) = map_res {
                let dst_pitch = mapped.RowPitch as usize;
                let dst = mapped.pData as *mut u8;
                let row_bytes = w as usize;
                let total_rows = h as usize * 3 / 2;
                for row in 0..total_rows {
                    std::ptr::copy_nonoverlapping(
                        src_ptr.add(row * src_pitch),
                        dst.add(row * dst_pitch),
                        row_bytes,
                    );
                }
                ctx.Unmap(st, 0);
            }
            if let Some(buf2d) = locked_2d {
                let _ = buf2d.Unlock2D();
            } else {
                let _ = buf.Unlock();
            }
            map_res?;

            ctx.CopyResource(up, st);
            ring.next ^= 1;
            Ok(Picture::new(up.clone(), 0, None))
        }
    }
}

unsafe fn set_input_type(mft: &IMFTransform, width: u32, height: u32, codec: Codec) -> Result<()> {
    unsafe {
        let input = mf::create_media_type()?;
        input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        input.SetGUID(&MF_MT_SUBTYPE, &codec.subtype())?;
        input.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
        input.SetUINT64(&MF_MT_FRAME_RATE, pack(60, 1))?;
        input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        mft.SetInputType(0, &input, 0).context("decoder SetInputType")
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(s) = self.mft.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
        }
    }
}

/// The decoder Windows has for `codec`, best first. For HEVC that is the one
/// from the "HEVC Video Extensions" package (Microsoft Store); without the
/// package there is none.
fn create_mft(codec: Codec) -> Result<IMFTransform> {
    if codec == Codec::H264 {
        return unsafe { CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER) }.context("H.264 decoder");
    }
    let list = mf::find_mfts(MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_ALL, codec.subtype(), MFVideoFormat_NV12, None)?;
    let mut err = anyhow::anyhow!("no {} decoder installed", codec.name());
    for a in &list {
        match unsafe { a.ActivateObject::<IMFTransform>() } {
            Ok(m) => return Ok(m),
            Err(e) => err = anyhow::Error::from(e).context(format!("{} decoder {}", codec.name(), mf::friendly_name(a))),
        }
    }
    Err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_h264_decoder_round_trips_on_warp() {
        let gpu = Gpu::warp().expect("WARP D3D11 device should initialize");
        assert!(gpu.device_removed_reason().is_none());

        let mut enc = crate::encode::Encoder::new_software(320, 180, 30, 1_000_000)
            .expect("software H.264 encoder should initialize");
        let mut dec = Decoder::new_software(&gpu, 320, 180, Codec::H264)
            .expect("software H.264 decoder should initialize");
        assert!(dec.is_software());

        let mut nv12 = vec![0x80u8; 320 * 180 * 3 / 2];
        let mut to_rgb = crate::torgb::ToRgb::new(&gpu).expect("ToRgb shader should initialize on WARP");
        let rt_desc = D3D11_TEXTURE2D_DESC {
            Width: 320,
            Height: 180,
            MipLevels: 1,
            ArraySize: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let rtv = unsafe {
            let mut rt = None;
            gpu.device.CreateTexture2D(&rt_desc, None, Some(&mut rt)).expect("CreateTexture2D(RT)");
            let rt = rt.expect("render target texture");
            let mut v = None;
            gpu.device.CreateRenderTargetView(&rt, None, Some(&mut v)).expect("CreateRenderTargetView");
            v.expect("render target view")
        };
        let dest = windows::Win32::Foundation::RECT { left: 0, top: 0, right: 320, bottom: 180 };

        let mut decoded = 0usize;
        for i in 0..8u8 {
            nv12[..320 * 180].fill(24 + i * 20);
            if let Some(frame) = enc.encode_nv12(&nv12).expect("software encode")
                && let Some(pic) = dec.decode(&frame.data).expect("software decode")
            {
                assert_eq!(pic.slice, 0);
                to_rgb.draw(&gpu, &pic, (320, 180), &rtv, dest).expect("ToRgb draw on WARP");
                decoded += 1;
            }
        }
        assert!(decoded >= 1, "software H.264 decoder should emit decoded NV12 textures on WARP");
    }
}
