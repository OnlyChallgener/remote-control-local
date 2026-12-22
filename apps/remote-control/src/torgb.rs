//! Viewer: the decoded picture (NV12, or AYUV for 4:4:4) into the BGRA back
//! buffer, scaled and letterboxed, with a pixel shader on the 3D engine.
//!
//! The D3D11 video processor did this before. On Intel Arc it runs on the
//! video engine next to the decoder and took 5-6 ms a frame at 2880x1920
//! (measured 2026-11-20 with PresentMon: the video engine busy 8.4 ms a
//! frame with a 1440p stream, 6.6 ms with 720p), so at 120 frames a second
//! the engine was nearly full and every frame reached the screen 8 ms late.
//! The shader takes well under a millisecond on any D3D11 GPU.
//!
//! Colours as the host makes them (`nv12.rs`, `yuv444.rs`): BT.709, limited
//! range, 4:2:0 chroma sited left. Scaling: exact at 1:1, Catmull-Rom when
//! enlarging or shrinking mildly (> 0.70, e.g. maximized / 85% windows so text
//! stays crisp), explicit pixel replication for integer zoom, and 2x2 or
//! 4x4 box supersampling when shrinking further (so
//! fine text does not shimmer).

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Foundation::RECT,
        Graphics::{
            Direct3D::{
                D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, D3D11_SRV_DIMENSION_TEXTURE2D,
                D3D11_SRV_DIMENSION_TEXTURE2DARRAY,
            },
            Direct3D11::{
                D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_DECODER, D3D11_BIND_SHADER_RESOURCE, D3D11_BLEND_DESC, D3D11_BLEND_INV_SRC_ALPHA,
                D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD, D3D11_BUFFER_DESC,
                D3D11_COLOR_WRITE_ENABLE_ALL, D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                D3D11_RASTERIZER_DESC, D3D11_RENDER_TARGET_BLEND_DESC, D3D11_SAMPLER_DESC,
                D3D11_SHADER_RESOURCE_VIEW_DESC, D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_SUBRESOURCE_DATA,
                D3D11_TEX2D_ARRAY_SRV, D3D11_TEX2D_SRV, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE2D_DESC,
                D3D11_USAGE_DEFAULT, D3D11_USAGE_IMMUTABLE, D3D11_VIEWPORT, ID3D11BlendState, ID3D11Buffer,
                ID3D11PixelShader, ID3D11RasterizerState, ID3D11RenderTargetView, ID3D11SamplerState,
                ID3D11Device, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
            },
            Dxgi::Common::{
                DXGI_FORMAT, DXGI_FORMAT_AYUV, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R8_UNORM,
                DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC,
            },
        },
    },
    core::{Interface, s},
};

use crate::{decode::Picture, gpu::{Gpu, compile_hlsl}};

const HLSL: &str = r#"
Texture2DArray<float>  t_y      : register(t0);
Texture2DArray<float2> t_uv     : register(t1);
Texture2DArray<float4> t_ayuv   : register(t2);
Texture2D<float4>      t_cursor : register(t3);
SamplerState smp : register(s0);

cbuffer consts : register(b0) {
    float2 src_px;   // the picture's visible size, in its pixels
    float2 inv_tex;  // 1 / the texture's size (it may be larger than the picture)
    float2 dst_off;  // top left of the picture in the back buffer
    float2 scale;    // picture pixels per back buffer pixel
    float  mode;     // 0 exact or bilinear, 1 enlarge, 2 shrink 2x2, 3 shrink 4x4, 4 pixel replication
    float3 pad;
};

float4 vs_main(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}

float3 to_rgb(float3 yuv) {
    float y = (yuv.x - 16.0 / 255.0) * (255.0 / 219.0);
    float u = (yuv.y - 128.0 / 255.0) * (255.0 / 224.0);
    float v = (yuv.z - 128.0 / 255.0) * (255.0 / 224.0);
    return saturate(float3(y + 1.5748 * v, y - 0.1873 * u - 0.4681 * v, y + 1.8556 * u));
}

// Picture pixel coordinates (pixel i's centre at i + 0.5), kept inside the
// visible picture: the texture's padding holds anything.
float2 inside(float2 p, float lo) { return clamp(p, lo, src_px - lo); }

float luma(float2 p) { return t_y.SampleLevel(smp, float3(inside(p, 0.5) * inv_tex, 0), 0); }

// Chroma sample j sits on luma pixel 2j (left sited), the texture puts it half
// a luma pixel further right: sample there. Its texel centres are 1 luma
// pixel in from the edges.
float2 chroma(float2 p) { return t_uv.SampleLevel(smp, float3(inside(p + float2(0.5, 0.0), 1.0) * inv_tex, 0), 0); }

float3 nv12(float2 p) { return float3(luma(p), chroma(p)); }

// AYUV in memory is V, U, Y, A: the view's R, G, B, A.
float3 ayuv(float2 p) { return t_ayuv.SampleLevel(smp, float3(inside(p, 0.5) * inv_tex, 0), 0).bgr; }

// Catmull-Rom from 5 bilinear samples: the weights folded into positions, the
// four corners (which weigh little) left out.
void cr_taps(float2 p, out float2 t0, out float2 t12, out float2 t3, out float2 w0, out float2 w12, out float2 w3) {
    float2 t1 = floor(p - 0.5) + 0.5;
    float2 f = p - t1;
    w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    float2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    float2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    w3 = f * f * (-0.5 + 0.5 * f);
    w12 = w1 + w2;
    t0 = t1 - 1.0;
    t12 = t1 + w2 / w12;
    t3 = t1 + 2.0;
}

float luma_cr(float2 p) {
    float2 t0, t12, t3, w0, w12, w3;
    cr_taps(p, t0, t12, t3, w0, w12, w3);
    float wt = w12.x * w0.y, wl = w0.x * w12.y, wm = w12.x * w12.y, wr = w3.x * w12.y, wb = w12.x * w3.y;
    float s = luma(float2(t12.x, t0.y)) * wt + luma(float2(t0.x, t12.y)) * wl + luma(t12) * wm
            + luma(float2(t3.x, t12.y)) * wr + luma(float2(t12.x, t3.y)) * wb;
    return s / (wt + wl + wm + wr + wb);
}

float3 ayuv_cr(float2 p) {
    float2 t0, t12, t3, w0, w12, w3;
    cr_taps(p, t0, t12, t3, w0, w12, w3);
    float wt = w12.x * w0.y, wl = w0.x * w12.y, wm = w12.x * w12.y, wr = w3.x * w12.y, wb = w12.x * w3.y;
    float3 s = ayuv(float2(t12.x, t0.y)) * wt + ayuv(float2(t0.x, t12.y)) * wl + ayuv(t12) * wm
             + ayuv(float2(t3.x, t12.y)) * wr + ayuv(float2(t12.x, t3.y)) * wb;
    return s / (wt + wl + wm + wr + wb);
}

float2 src_pos(float4 pos) { return (pos.xy - dst_off) * scale; }

// D3D supplies a half-pixel SV_Position. At integer zoom, all pixels in
// one output block map to the same visible picture pixel, never padding.
int2 replicated_pixel(float2 p) { return int2(clamp(floor(p), 0.0, src_px - 1.0)); }

float4 ps_nv12(float4 pos : SV_Position) : SV_Target {
    float2 p = src_pos(pos);
    float3 yuv;
    if (mode >= 3.5) {
        int2 pixel = replicated_pixel(p);
        // Preserve the original NV12 chroma reconstruction, but do it at the
        // selected luma centre for the whole output block. This remains 4:2:0.
        yuv = float3(t_y.Load(int4(pixel, 0, 0)), chroma(float2(pixel) + 0.5));
    } else if (mode < 0.5) {
        yuv = nv12(p);
    } else if (mode < 1.5) {
        yuv = float3(luma_cr(p), chroma(p));
    } else {
        int n = mode < 2.5 ? 2 : 4;
        yuv = 0;
        for (int j = 0; j < n; j++)
            for (int i = 0; i < n; i++)
                yuv += nv12(p + (float2(i, j) + 0.5 - n * 0.5) / n * scale);
        yuv /= n * n;
    }
    return float4(to_rgb(yuv), 1.0);
}

float4 ps_ayuv(float4 pos : SV_Position) : SV_Target {
    float2 p = src_pos(pos);
    float3 yuv;
    if (mode >= 3.5) {
        yuv = t_ayuv.Load(int4(replicated_pixel(p), 0, 0)).bgr;
    } else if (mode < 0.5) {
        yuv = ayuv(p);
    } else if (mode < 1.5) {
        yuv = ayuv_cr(p);
    } else {
        int n = mode < 2.5 ? 2 : 4;
        yuv = 0;
        for (int j = 0; j < n; j++)
            for (int i = 0; i < n; i++)
                yuv += ayuv(p + (float2(i, j) + 0.5 - n * 0.5) / n * scale);
        yuv /= n * n;
    }
    return float4(to_rgb(yuv), 1.0);
}

float4 ps_cursor(float4 pos : SV_Position) : SV_Target {
    return t_cursor.SampleLevel(smp, (pos.xy - dst_off) * scale, 0);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Default)]
struct Consts {
    src_px: [f32; 2],
    inv_tex: [f32; 2],
    dst_off: [f32; 2],
    scale: [f32; 2],
    mode: f32,
    pad: [f32; 3],
}

/// Shader views of one picture: luma and chroma planes, or the AYUV picture.
enum Views {
    Nv12(ID3D11ShaderResourceView, ID3D11ShaderResourceView),
    Ayuv(ID3D11ShaderResourceView),
}

/// A texture the shader can read, for decoders whose own textures it cannot.
struct Readable {
    tex: ID3D11Texture2D,
    key: (u32, u32, DXGI_FORMAT),
    views: Views,
}

pub struct ToRgb {
    vs: ID3D11VertexShader,
    ps_nv12: ID3D11PixelShader,
    ps_ayuv: ID3D11PixelShader,
    ps_cursor: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    rast: ID3D11RasterizerState,
    blend_alpha: ID3D11BlendState,
    video_consts: ID3D11Buffer,
    cursor_consts: ID3D11Buffer,
    last_video: Option<Consts>,
    last_cursor: Option<Consts>,
    /// Views of the decoder's textures: (texture, slice, the draw that last used them, views).
    cache: Vec<(usize, u32, u64, Views)>,
    draws: u64,
    copy: Option<Readable>,
    rejected_layout: Option<(u32, u32, DXGI_FORMAT, u32, u32)>,
    cursor_tex: Vec<((u32, u64, u16, u16), ID3D11ShaderResourceView)>,
}

/// Views unused for this many draws go: the decoder that made the texture is
/// gone (it cycles through its few textures much faster), and the views
/// would keep its textures alive.
const UNUSED_DRAWS: u64 = 64;

/// How to sample: exact at 1:1, Catmull-Rom when enlarging or shrinking mildly
/// (> 0.70, covering windowed/maximized scaling without box-blurring text),
/// and 2x2 / 4x4 supersampling for stronger downscales to prevent shimmer.
fn mode(ratio: f64, pixel_replication: bool) -> f32 {
    if pixel_replication {
        4.0
    } else if (ratio - 1.0).abs() < 0.002 {
        0.0
    } else if ratio > 0.70 {
        1.0
    } else if ratio >= 0.5 {
        2.0
    } else {
        3.0
    }
}

/// Warms `gpu::compile_hlsl`'s process-wide shader bytecode cache on a
/// background thread (pure CPU, no HWND or D3D11 device needed).
pub fn precompile() {
    let _ = compile_hlsl(HLSL, s!("vs_main"), s!("vs_5_0"));
    let _ = compile_hlsl(HLSL, s!("ps_nv12"), s!("ps_5_0"));
    let _ = compile_hlsl(HLSL, s!("ps_ayuv"), s!("ps_5_0"));
    let _ = compile_hlsl(HLSL, s!("ps_cursor"), s!("ps_5_0"));
}

impl ToRgb {
    pub fn new(gpu: &Gpu) -> Result<ToRgb> {
        unsafe {
            let vs_blob = compile_hlsl(HLSL, s!("vs_main"), s!("vs_5_0"))?;
            let nv12_blob = compile_hlsl(HLSL, s!("ps_nv12"), s!("ps_5_0"))?;
            let ayuv_blob = compile_hlsl(HLSL, s!("ps_ayuv"), s!("ps_5_0"))?;
            let cur_blob = compile_hlsl(HLSL, s!("ps_cursor"), s!("ps_5_0"))?;
            let mut vs = None;
            gpu.device.CreateVertexShader(&vs_blob, None, Some(&mut vs)).context("CreateVertexShader")?;
            let mut ps_nv12 = None;
            gpu.device.CreatePixelShader(&nv12_blob, None, Some(&mut ps_nv12)).context("CreatePixelShader(NV12)")?;
            let mut ps_ayuv = None;
            gpu.device.CreatePixelShader(&ayuv_blob, None, Some(&mut ps_ayuv)).context("CreatePixelShader(AYUV)")?;
            let mut ps_cursor = None;
            gpu.device.CreatePixelShader(&cur_blob, None, Some(&mut ps_cursor)).context("CreatePixelShader(Cursor)")?;
            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            gpu.device.CreateSamplerState(&sd, Some(&mut sampler)).context("CreateSamplerState")?;
            let rd = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: false.into(),
                ..Default::default()
            };
            let mut rast = None;
            gpu.device.CreateRasterizerState(&rd, Some(&mut rast)).context("CreateRasterizerState")?;
            let mut bd_alpha = D3D11_BLEND_DESC::default();
            bd_alpha.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend_alpha = None;
            gpu.device.CreateBlendState(&bd_alpha, Some(&mut blend_alpha)).context("CreateBlendState")?;
            let bd = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Consts>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let constants = || -> Result<ID3D11Buffer> {
                let mut buffer = None;
                gpu.device.CreateBuffer(&bd, None, Some(&mut buffer)).context("CreateBuffer")?;
                buffer.context("no constant buffer")
            };
            Ok(ToRgb {
                vs: vs.context("no vs")?,
                ps_nv12: ps_nv12.context("no ps")?,
                ps_ayuv: ps_ayuv.context("no ps")?,
                ps_cursor: ps_cursor.context("no ps_cursor")?,
                sampler: sampler.context("no sampler")?,
                rast: rast.context("no rast")?,
                blend_alpha: blend_alpha.context("no blend")?,
                video_consts: constants()?,
                cursor_consts: constants()?,
                last_video: None,
                last_cursor: None,
                cache: Vec::new(),
                draws: 0,
                copy: None,
                rejected_layout: None,
                cursor_tex: Vec::with_capacity(8),
            })
        }
    }

    fn views(device: &ID3D11Device, tex: &ID3D11Texture2D, format: DXGI_FORMAT, slice: u32) -> Result<Views> {
        let srv = |f: DXGI_FORMAT| -> Result<ID3D11ShaderResourceView> {
            let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: f,
                ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2DARRAY,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2DArray: D3D11_TEX2D_ARRAY_SRV { MostDetailedMip: 0, MipLevels: 1, FirstArraySlice: slice, ArraySize: 1 },
                },
            };
            let mut v = None;
            unsafe { device.CreateShaderResourceView(tex, Some(&desc), Some(&mut v)) }.context("CreateShaderResourceView")?;
            v.context("no view")
        };
        Ok(match format {
            DXGI_FORMAT_NV12 => Views::Nv12(srv(DXGI_FORMAT_R8_UNORM)?, srv(DXGI_FORMAT_R8G8_UNORM)?),
            DXGI_FORMAT_AYUV => Views::Ayuv(srv(DXGI_FORMAT_R8G8B8A8_UNORM)?),
            f => bail!("picture in format {}, not NV12 or AYUV", f.0),
        })
    }

    fn readable(device: &ID3D11Device, key: (u32, u32, DXGI_FORMAT)) -> Result<Readable> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: key.0, Height: key.1, Format: key.2, MipLevels: 1, ArraySize: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, ..Default::default()
        };
        let mut tex = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex)) }.context("CreateTexture2D for the picture")?;
        let tex = tex.context("no readable texture")?;
        let views = Self::views(device, &tex, key.2, 0)?;
        Ok(Readable { tex, key, views })
    }

    pub(crate) fn can_sample_ayuv(device: &ID3D11Device) -> bool {
        Self::readable(device, (64, 64, DXGI_FORMAT_AYUV)).is_ok()
    }

    /// The views to read `pic` through: the decoder's own texture if shaders
    /// may read it, else a copy.
    fn views_for(&mut self, gpu: &Gpu, pic: &Picture, desc: &D3D11_TEXTURE2D_DESC) -> Result<&Views> {
        self.draws += 1;
        let now = self.draws;
        self.cache.retain(|e| now - e.2 < UNUSED_DRAWS);
        let key = (desc.Width, desc.Height, desc.Format);
        let layout = (desc.Width, desc.Height, desc.Format, desc.BindFlags, desc.ArraySize);
        // IMFDXGIBuffer reports a subresource index. Decoder output has one mip; never
        // use an arbitrary subresource as an array slice or issue an incompatible copy.
        anyhow::ensure!(desc.MipLevels == 1 && desc.SampleDesc.Count == 1 && pic.slice < desc.ArraySize, "invalid decoder surface layout");
        if desc.BindFlags & D3D11_BIND_SHADER_RESOURCE.0 as u32 != 0
            && !(desc.Format == DXGI_FORMAT_AYUV && desc.ArraySize > 1 && desc.BindFlags & D3D11_BIND_DECODER.0 as u32 != 0)
            && self.rejected_layout != Some(layout)
        {
            let ptr = pic.tex.as_raw() as usize;
            if let Some(at) = self.cache.iter().position(|e| e.0 == ptr && e.1 == pic.slice) {
                self.cache[at].2 = now;
                return Ok(&self.cache[at].3);
            }
            match Self::views(&gpu.device, &pic.tex, desc.Format, pic.slice) {
                Ok(views) => {
                    self.cache.push((ptr, pic.slice, now, views));
                    return Ok(&self.cache.last().expect("inserted above").3);
                }
                Err(e) if crate::gpu::route_rejected(&e) && gpu.device_removed_reason().is_none() => {
                    self.rejected_layout = Some(layout);
                }
                Err(e) => return Err(e),
            }
        }
        if self.copy.as_ref().is_none_or(|c| c.key != key) {
            self.copy = Some(Self::readable(&gpu.device, key)?);
        }
        let c = self.copy.as_ref().expect("made above");
        unsafe { gpu.ctx.CopySubresourceRegion(&c.tex, 0, 0, 0, 0, &pic.tex, pic.slice, None) };
        Ok(&c.views)
    }

    /// Drops cached SRVs of decoder textures (e.g. when the decoder is rebuilt).
    pub fn clear_cache(&mut self) {
        self.cache.clear();
        self.rejected_layout = None;
        self.copy = None;
        self.cursor_tex.clear();
    }

    /// Draws the top-left `stream` pixels of `pic` into `dest` of the target;
    /// the rest of the target becomes black.
    pub fn draw(&mut self, gpu: &Gpu, pic: &Picture, stream: (u32, u32), rtv: &ID3D11RenderTargetView, dest: RECT) -> Result<()> {
        self.draw_inner(gpu, pic, stream, rtv, dest, true, false)
    }

    /// Like [`Self::draw`], but skips clearing the render target when `dest`
    /// covers the entire `rt_size` back buffer.
    pub fn draw_target(
        &mut self,
        gpu: &Gpu,
        pic: &Picture,
        stream: (u32, u32),
        rtv: &ID3D11RenderTargetView,
        dest: RECT,
        rt_size: (u32, u32),
        pixel_replication: bool,
    ) -> Result<()> {
        let needs_clear = dest.left > 0 || dest.top > 0 || dest.right < rt_size.0 as i32 || dest.bottom < rt_size.1 as i32;
        self.draw_inner(gpu, pic, stream, rtv, dest, needs_clear, pixel_replication)
    }

    fn draw_inner(
        &mut self,
        gpu: &Gpu,
        pic: &Picture,
        stream: (u32, u32),
        rtv: &ID3D11RenderTargetView,
        dest: RECT,
        needs_clear: bool,
        pixel_replication: bool,
    ) -> Result<()> {
        const NONE_SRVS: [Option<ID3D11ShaderResourceView>; 2] = [None, None];
        let desc = &pic.desc;
        let (dw, dh) = ((dest.right - dest.left).max(1) as f32, (dest.bottom - dest.top).max(1) as f32);
        let (sw, sh) = (stream.0 as f32, stream.1 as f32);
        let consts = Consts {
            src_px: [sw, sh],
            inv_tex: [1.0 / desc.Width.max(1) as f32, 1.0 / desc.Height.max(1) as f32],
            dst_off: [dest.left as f32, dest.top as f32],
            scale: [sw / dw, sh / dh],
            mode: mode((dw / sw).min(dh / sh) as f64, pixel_replication),
            pad: [0.0; 3],
        };
        if self.last_video != Some(consts) {
            unsafe { gpu.ctx.UpdateSubresource(&self.video_consts, 0, None, &consts as *const _ as *const _, 0, 0) };
            self.last_video = Some(consts);
        }
        let (nv12, srvs, count) = match self.views_for(gpu, pic, desc)? {
            Views::Nv12(y, uv) => (true, [Some(y.clone()), Some(uv.clone())], 2),
            Views::Ayuv(a) => (false, [Some(a.clone()), None], 1),
        };
        let (ps, first) = if nv12 { (&self.ps_nv12, 0) } else { (&self.ps_ayuv, 2) };
        unsafe {
            let c = &gpu.ctx;
            if needs_clear {
                c.ClearRenderTargetView(rtv, &[0.0, 0.0, 0.0, 1.0]);
            }
            c.IASetInputLayout(None);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.vs, None);
            c.RSSetState(&self.rast);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: dest.left as f32,
                TopLeftY: dest.top as f32,
                Width: dw,
                Height: dh,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            c.OMSetBlendState(None, None, u32::MAX);
            c.OMSetDepthStencilState(None, 0);
            c.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            c.PSSetShader(ps, None);
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.PSSetConstantBuffers(0, Some(&[Some(self.video_consts.clone())]));
            c.PSSetShaderResources(first, Some(&srvs[..count]));
            c.Draw(3, 0);
            // Let go of the picture, so the decoder may write it again.
            c.PSSetShaderResources(first, Some(&NONE_SRVS[..count]));
            c.OMSetRenderTargets(Some(&[None]), None);
        }
        Ok(())
    }

    /// Alpha-blends a BGRA cursor image onto `rtv` at `(dst_x, dst_y)` with size `(dst_w, dst_h)`,
    /// clipped to `clip_dest`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_cursor(
        &mut self,
        gpu: &Gpu,
        rtv: &ID3D11RenderTargetView,
        shape_id: u32,
        revision: u64,
        src_w: u16,
        src_h: u16,
        bgra: &[u8],
        dst_x: f32,
        dst_y: f32,
        dst_w: f32,
        dst_h: f32,
        clip_dest: RECT,
    ) -> Result<()> {
        if src_w == 0 || src_h == 0 || dst_w <= 0.0 || dst_h <= 0.0 || bgra.len() < src_w as usize * src_h as usize * 4 {
            return Ok(());
        }
        let vx0 = dst_x.floor().max(clip_dest.left as f32);
        let vy0 = dst_y.floor().max(clip_dest.top as f32);
        let vx1 = (dst_x + dst_w).ceil().min(clip_dest.right as f32);
        let vy1 = (dst_y + dst_h).ceil().min(clip_dest.bottom as f32);
        if vx1 <= vx0 || vy1 <= vy0 {
            return Ok(());
        }
        let key = (shape_id, revision, src_w, src_h);
        let at = if let Some(i) = self.cursor_tex.iter().position(|e| e.0 == key) {
            i
        } else {
            let td = D3D11_TEXTURE2D_DESC {
                Width: src_w as u32,
                Height: src_h as u32,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: bgra.as_ptr() as *const _,
                SysMemPitch: src_w as u32 * 4,
                SysMemSlicePitch: 0,
            };
            let mut tex = None;
            unsafe { gpu.device.CreateTexture2D(&td, Some(&init), Some(&mut tex)) }.context("cursor CreateTexture2D")?;
            let tex = tex.context("no cursor tex")?;
            let sdesc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 },
                },
            };
            let mut srv = None;
            unsafe { gpu.device.CreateShaderResourceView(&tex, Some(&sdesc), Some(&mut srv)) }.context("cursor SRV")?;
            let srv = srv.context("no cursor SRV")?;
            if self.cursor_tex.len() == 8 {
                self.cursor_tex.remove(0);
            }
            self.cursor_tex.push((key, srv));
            self.cursor_tex.len() - 1
        };
        let srv = &self.cursor_tex[at].1;
        let consts = Consts {
            src_px: [src_w as f32, src_h as f32],
            inv_tex: [1.0, 1.0],
            dst_off: [dst_x, dst_y],
            scale: [1.0 / dst_w, 1.0 / dst_h],
            mode: 0.0,
            pad: [0.0; 3],
        };
        if self.last_cursor != Some(consts) {
            unsafe { gpu.ctx.UpdateSubresource(&self.cursor_consts, 0, None, &consts as *const _ as *const _, 0, 0) };
            self.last_cursor = Some(consts);
        }
        const NONE_SRV: [Option<ID3D11ShaderResourceView>; 1] = [None];
        unsafe {
            let c = &gpu.ctx;
            c.IASetInputLayout(None);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.vs, None);
            c.RSSetState(&self.rast);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: vx0,
                TopLeftY: vy0,
                Width: vx1 - vx0,
                Height: vy1 - vy0,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            c.OMSetBlendState(&self.blend_alpha, None, u32::MAX);
            c.OMSetDepthStencilState(None, 0);
            c.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            c.PSSetShader(&self.ps_cursor, None);
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.PSSetConstantBuffers(0, Some(&[Some(self.cursor_consts.clone())]));
            c.PSSetShaderResources(3, Some(&[Some(srv.clone())]));
            c.Draw(3, 0);
            c.PSSetShaderResources(3, Some(&NONE_SRV));
            c.OMSetBlendState(None, None, u32::MAX);
            c.OMSetRenderTargets(Some(&[None]), None);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn explicit_integer_sampling_does_not_change_fit_at_the_same_size() {
        for ratio in [1.0, 2.0, 3.0] {
            assert_eq!(super::mode(ratio, true), 4.0);
        }
        assert_eq!(super::mode(2.0, false), 1.0);
    }

    #[test]
    fn integer_sampling_shaders_compile_on_windows() {
        use super::{compile_hlsl, HLSL, s};
        compile_hlsl(HLSL, s!("ps_nv12"), s!("ps_5_0")).expect("NV12 replication must compile");
        compile_hlsl(HLSL, s!("ps_ayuv"), s!("ps_5_0")).expect("AYUV replication must compile");
    }

    #[test]
    fn warp_replicates_odd_visible_nv12_pixels_and_clears_margins() -> anyhow::Result<()> {
        use super::*;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_MAP_READ,
            D3D11_MAPPED_SUBRESOURCE, D3D11_USAGE_STAGING,
        };

        let gpu = Gpu::warp()?;
        let mut rgb = ToRgb::new(&gpu)?;
        // Padded NV12 surface: 3x3 visible, 4x4 allocated, non-uniform luma and chroma.
        let nv12 = [
            30u8, 55, 80, 240, 65, 95, 125, 240, 100, 135, 170, 240, 240, 240, 240, 240,
            112, 144, 144, 112, 120, 136, 136, 120,
        ];
        const SAMPLE: DXGI_SAMPLE_DESC = DXGI_SAMPLE_DESC { Count: 1, Quality: 0 };
        let tex = |d: D3D11_TEXTURE2D_DESC, init: Option<&D3D11_SUBRESOURCE_DATA>| -> Result<ID3D11Texture2D> {
            let mut out = None;
            unsafe { gpu.device.CreateTexture2D(&d, init.map(|i| i as *const _), Some(&mut out)) }?;
            out.context("missing test texture")
        };

        let source = tex(D3D11_TEXTURE2D_DESC {
            Width: 4, Height: 4, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_NV12,
            SampleDesc: SAMPLE, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        }, Some(&D3D11_SUBRESOURCE_DATA {
            pSysMem: nv12.as_ptr().cast(), SysMemPitch: 4, SysMemSlicePitch: nv12.len() as u32,
        }))?;
        let pic = Picture::new(source, 0, None);
        assert!(crate::present::valid_visible_frame((3, 3), &pic.desc));
        assert!(!crate::present::valid_visible_frame((5, 3), &pic.desc));
        assert!(!crate::present::valid_visible_frame((3, 5), &pic.desc));
        let td = D3D11_TEXTURE2D_DESC {
            Width: 8, Height: 8, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: SAMPLE, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            ..Default::default()
        };
        let image = tex(td, None)?;
        let staging = tex(D3D11_TEXTURE2D_DESC {
            Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..td
        }, None)?;
        let mut rtv = None;
        unsafe { gpu.device.CreateRenderTargetView(&image, None, Some(&mut rtv)) }?;
        let target = rtv.context("missing test RTV")?;
        let read = |rgb: &mut ToRgb, dest: RECT, replication: bool| -> Result<[[u8; 4]; 64]> {
            rgb.draw_target(&gpu, &pic, (3, 3), &target, dest, (8, 8), replication)?;
            let mut out = [[0u8; 4]; 64];
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                gpu.ctx.CopyResource(&staging, &image);
                gpu.ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                let valid = !mapped.pData.is_null() && mapped.RowPitch >= 32;
                if valid {
                    for (i, row) in out.chunks_exact_mut(8).enumerate() {
                        std::ptr::copy_nonoverlapping(
                            mapped.pData.cast::<u8>().add(i * mapped.RowPitch as usize),
                            row.as_mut_ptr().cast::<u8>(), 32,
                        );
                    }
                }
                gpu.ctx.Unmap(&staging, 0);
                anyhow::ensure!(valid, "invalid test staging mapping");
            }
            Ok(out)
        };
        let native = read(&mut rgb, RECT { left: 0, top: 0, right: 3, bottom: 3 }, false)?;
        let integer = read(&mut rgb, RECT { left: 1, top: 1, right: 7, bottom: 7 }, true)?;
        assert_ne!(native[0], native[1], "the source should not be flat");
        for y in 0..8 {
            for x in 0..8 {
                let px = integer[y * 8 + x];
                if (1..7).contains(&x) && (1..7).contains(&y) {
                    let native_px = native[(y - 1) / 2 * 8 + (x - 1) / 2];
                    for c in 0..4 {
                        assert!(native_px[c].abs_diff(px[c]) <= 1, "replicated pixel mismatch at ({x}, {y})");
                    }
                    assert_eq!(px, integer[((y - 1) / 2 * 2 + 1) * 8 + ((x - 1) / 2 * 2 + 1)]);
                } else {
                    assert_eq!(px, [0, 0, 0, 255], "margin not cleared at ({x}, {y})");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn sampling_follows_the_scale() {
        assert_eq!(super::mode(1.0, false), 0.0, "1:1 is exact");
        assert_eq!(super::mode(1.5, false), 1.0, "enlarging");
        assert_eq!(super::mode(0.92, false), 1.0, "maximized window mild downscale stays sharp");
        assert_eq!(super::mode(0.85, false), 1.0, "default window mild downscale stays sharp");
        assert_eq!(super::mode(0.65, false), 2.0, "moderate downscale uses 2x2 supersampling");
        assert_eq!(super::mode(0.3, false), 3.0, "shrinking a lot");
    }
}
