//! Media Foundation helpers shared by the encoder and decoder.

mod api;
use api::{MfApi, MfInitError};
use std::ffi::c_void;

use anyhow::{Context, Result};
use windows::{
    Win32::{
        Foundation::LUID,
        Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D},
        Media::MediaFoundation::{
            ICodecAPI, IMFActivate, IMFAttributes, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample,
            IMFTransform, MFMediaType_Video,
            MFT_ENUM_ADAPTER_LUID, MFT_ENUM_FLAG, MFT_FRIENDLY_NAME_Attribute, MFT_MESSAGE_SET_D3D_MANAGER,
            MFT_REGISTER_TYPE_INFO, MFVideoFormat_H264, MFVideoFormat_HEVC,
        },
        System::{
            Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree},
            Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_UI4, VT_UI8},
        },
    },
    core::{BOOL, GUID, HRESULT, Interface, PWSTR, Type},
};

/// COM (multithreaded) for this thread, Media Foundation for the process.
pub(crate) fn init_thread() -> Result<(), MfInitError> {
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    MfApi::get().map(|_| ())
}

// The factory must return one owned reference of the requested interface type.
unsafe fn com<T: Interface>(make: impl FnOnce(*mut *mut c_void) -> HRESULT) -> windows::core::Result<T> {
    let mut raw = std::ptr::null_mut();
    make(&mut raw).ok()?;
    unsafe { T::from_abi(raw) }
}

pub fn create_sample() -> Result<IMFSample> {
    let api = MfApi::get()?;
    unsafe { com(|out| (api.sample)(out)) }.context("MFCreateSample")
}

pub fn create_media_type() -> Result<IMFMediaType> {
    let api = MfApi::get()?;
    unsafe { com(|out| (api.media_type)(out)) }.context("MFCreateMediaType")
}

pub fn create_memory_buffer(size: u32) -> Result<IMFMediaBuffer> {
    let api = MfApi::get()?;
    unsafe { com(|out| (api.memory_buffer)(size, out)) }.context("MFCreateMemoryBuffer")
}

fn variant(vt: windows::Win32::System::Variant::VARENUM, val: VARIANT_0_0_0) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: std::mem::ManuallyDrop::new(VARIANT_0_0 {
                vt,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: val,
            }),
        },
    }
}

pub fn set_u32(codec: &ICodecAPI, key: &GUID, v: u32) -> Result<()> {
    let var = variant(VT_UI4, VARIANT_0_0_0 { ulVal: v });
    unsafe { codec.SetValue(key, &var) }.map_err(Into::into)
}

pub fn set_u64(codec: &ICodecAPI, key: &GUID, v: u64) -> Result<()> {
    let var = variant(VT_UI8, VARIANT_0_0_0 { ullVal: v });
    unsafe { codec.SetValue(key, &var) }.map_err(Into::into)
}

pub fn set_bool(codec: &ICodecAPI, key: &GUID, v: bool) -> Result<()> {
    let var = variant(VT_BOOL, VARIANT_0_0_0 { boolVal: windows::Win32::Foundation::VARIANT_BOOL(if v { -1 } else { 0 }) });
    unsafe { codec.SetValue(key, &var) }.map_err(Into::into)
}

/// The integer in a VARIANT the codec API hands out, if it holds one.
fn variant_u64(v: &VARIANT) -> Option<u64> {
    unsafe {
        let inner = &v.Anonymous.Anonymous;
        let val = &inner.Anonymous;
        Some(match inner.vt {
            VT_UI4 => val.ulVal as u64,
            VT_UI8 => val.ullVal,
            VT_BOOL => (val.boolVal.0 != 0) as u64,
            windows::Win32::System::Variant::VT_I4 => val.lVal as u64,
            _ => return None,
        })
    }
}

pub fn get_u64(codec: &ICodecAPI, key: &GUID) -> Option<u64> {
    unsafe { codec.GetValue(key) }.ok().as_ref().and_then(variant_u64)
}

/// (supported, can be changed while encoding). Both answer S_FALSE for "no",
/// which the windows crate would count as success.
pub fn support(codec: &ICodecAPI, key: &GUID) -> (bool, bool) {
    unsafe {
        let vt = Interface::vtable(codec);
        let s = (vt.IsSupported)(Interface::as_raw(codec), key) == windows::Win32::Foundation::S_OK;
        let m = (vt.IsModifiable)(Interface::as_raw(codec), key) == windows::Win32::Foundation::S_OK;
        (s, m)
    }
}

/// (min, max, step) the codec reports for a property with a linear range.
pub fn range(codec: &ICodecAPI, key: &GUID) -> Option<(u64, u64, u64)> {
    let (mut lo, mut hi, mut step) = (VARIANT::default(), VARIANT::default(), VARIANT::default());
    unsafe { codec.GetParameterRange(key, &mut lo, &mut hi, &mut step) }.ok()?;
    Some((variant_u64(&lo)?, variant_u64(&hi)?, variant_u64(&step).unwrap_or(0)))
}

/// Lets `mft` use `device` for hardware work. Keep the manager alive as long as the MFT.
pub fn attach_device(mft: &IMFTransform, device: &ID3D11Device) -> Result<IMFDXGIDeviceManager> {
    unsafe {
        let mut token = 0u32;
        let api = MfApi::get()?;
        let mgr: IMFDXGIDeviceManager = com(|out| (api.device_manager)(&mut token, out)).context("MFCreateDXGIDeviceManager")?;
        mgr.ResetDevice(device, token).context("ResetDevice")?;
        mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize).context("SET_D3D_MANAGER")?;
        Ok(mgr)
    }
}

pub fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

pub fn sample_from_texture(tex: &ID3D11Texture2D, time_100ns: i64, dur_100ns: i64) -> Result<IMFSample> {
    unsafe {
        let api = MfApi::get()?;
        let buf: IMFMediaBuffer = com(|out| (api.surface_buffer)(&ID3D11Texture2D::IID, tex.as_raw(), 0, BOOL(0), out))
            .context("MFCreateDXGISurfaceBuffer")?;
        let s = create_sample()?;
        s.AddBuffer(&buf)?;
        s.SetSampleTime(time_100ns)?;
        s.SetSampleDuration(dur_100ns)?;
        Ok(s)
    }
}

/// Creates an MF sample with a `len`-byte memory buffer and lets `fill` write
/// directly into the locked buffer, avoiding an intermediate CPU copy.
pub fn sample_from_writer(len: usize, time_100ns: i64, fill: impl FnOnce(&mut [u8])) -> Result<IMFSample> {
    unsafe {
        let buf: IMFMediaBuffer = create_memory_buffer(len as u32)?;
        let mut p = std::ptr::null_mut();
        buf.Lock(&mut p, None, None)?;
        fill(std::slice::from_raw_parts_mut(p, len));
        buf.Unlock()?;
        buf.SetCurrentLength(len as u32)?;
        let s = create_sample()?;
        s.AddBuffer(&buf)?;
        s.SetSampleTime(time_100ns)?;
        Ok(s)
    }
}

pub fn sample_from_bytes(data: &[u8], time_100ns: i64) -> Result<IMFSample> {
    sample_from_writer(data.len(), time_100ns, |dst| dst.copy_from_slice(data))
}

pub fn bytes_from_sample(s: &IMFSample) -> Result<Vec<u8>> {
    unsafe {
        let buf = s.ConvertToContiguousBuffer()?;
        let mut p = std::ptr::null_mut();
        let mut len = 0u32;
        buf.Lock(&mut p, None, Some(&mut len))?;
        let v = std::slice::from_raw_parts(p, len as usize).to_vec();
        buf.Unlock()?;
        Ok(v)
    }
}

pub fn subtype(t: &IMFMediaType) -> Option<GUID> {
    unsafe { t.GetGUID(&windows::Win32::Media::MediaFoundation::MF_MT_SUBTYPE).ok() }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
}

impl Codec {
    pub fn subtype(self) -> GUID {
        match self {
            Codec::H264 => MFVideoFormat_H264,
            Codec::Hevc => MFVideoFormat_HEVC,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::Hevc => "HEVC",
        }
    }

    /// The NAL unit type of a header byte.
    pub fn nal_type(self, header: u8) -> u8 {
        match self {
            Codec::H264 => header & 0x1f,
            Codec::Hevc => (header >> 1) & 0x3f,
        }
    }

    /// Parameter sets required together by a fresh decoder.
    pub fn is_stream_header(self, nal_type: u8) -> bool {
        match self {
            Codec::H264 => matches!(nal_type, 7 | 8),
            Codec::Hevc => matches!(nal_type, 32..=34),
        }
    }

    /// Whether `nal_type` is a CBR filler data NAL unit (H.264 type 12, HEVC FD_NUT type 38).
    pub fn is_filler(self, nal_type: u8) -> bool {
        match self {
            Codec::H264 => nal_type == 12,
            Codec::Hevc => nal_type == 38,
        }
    }
}

/// MFTs of `category` that take `input` and give `output`, best first;
/// with `luid`, only those on that graphics adapter.
pub fn find_mfts(category: GUID, flags: MFT_ENUM_FLAG, input: GUID, output: GUID, luid: Option<LUID>) -> Result<Vec<IMFActivate>> {
    unsafe {
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: input };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: output };
        let api = MfApi::get()?;
        let attrs: IMFAttributes = com(|out| (api.attributes)(out, 1)).context("MFCreateAttributes")?;
        if let Some(luid) = luid {
            let b = std::slice::from_raw_parts(&luid as *const LUID as *const u8, size_of::<LUID>());
            attrs.SetBlob(&MFT_ENUM_ADAPTER_LUID, b)?;
        }
        let mut pp: *mut *mut c_void = std::ptr::null_mut();
        let mut n = 0u32;
        (api.enum_mfts)(category, flags.0 as u32, &input, &output, attrs.as_raw(), &mut pp, &mut n).ok().context("MFTEnum2")?;
        anyhow::ensure!(n == 0 || !pp.is_null(), "MFTEnum2 returned a count without an array");
        let mut out = Vec::new();
        for i in 0..n as usize {
            let raw = *pp.add(i);
            if !raw.is_null() { out.push(IMFActivate::from_raw(raw)); }
        }
        if !pp.is_null() {
            CoTaskMemFree(Some(pp as *const _));
        }
        Ok(out)
    }
}

pub fn friendly_name(a: &IMFActivate) -> String {
    unsafe {
        let mut p = PWSTR::null();
        let mut len = 0u32;
        if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut p, &mut len).is_err() {
            return "unknown".into();
        }
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Removes CBR filler data NAL units (H.264 type 12, HEVC type 38) from an Annex B
/// stream in-place, returning the number of bytes removed (start codes included).
/// Performs zero allocations, and zero byte moves when filler is absent or trailing.
pub fn strip_filler_nalus(data: &mut Vec<u8>, codec: Codec) -> usize {
    let old_len = data.len();
    let mut write = 0usize;
    let mut keep_from = 0usize;
    let mut in_filler = false;
    let mut prev_body = 0usize;
    let mut i = 0usize;
    while i + 3 < old_len {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let sc_start = if i > prev_body && data[i - 1] == 0 { i - 1 } else { i };
            let is_filler = codec.is_filler(codec.nal_type(data[i + 3]));
            if !in_filler && is_filler {
                if write != keep_from {
                    data.copy_within(keep_from..sc_start, write);
                }
                write += sc_start - keep_from;
                in_filler = true;
            } else if in_filler && !is_filler {
                keep_from = sc_start;
                in_filler = false;
            }
            i += 3;
            prev_body = i;
        } else {
            i += 1;
        }
    }
    if !in_filler {
        if write == 0 && keep_from == 0 {
            return 0;
        }
        if write != keep_from {
            data.copy_within(keep_from..old_len, write);
        }
        write += old_len - keep_from;
    }
    data.truncate(write);
    old_len - write
}

/// Bytes taken by filler data NAL units (type 12), start codes included.
/// CBR encoders pad frames with them; a decoder ignores them.
pub fn filler_bytes(b: &[u8]) -> usize {
    nal_units(b).filter(|u| u.first().is_some_and(|h| h & 0x1f == 12)).map(|u| u.len() + 3).sum()
}

/// The NAL units of an Annex B stream, without start codes.
pub fn nal_units(b: &[u8]) -> impl Iterator<Item = &[u8]> {
    let prefix = |bytes: &[u8]| bytes.windows(3).position(|p| p == [0, 0, 1]);
    let mut remaining = prefix(b).map(|i| &b[i + 3..]);
    std::iter::from_fn(move || {
        let unit = remaining.take()?;
        Some(match prefix(unit) {
            Some(i) => {
                remaining = Some(&unit[i + 3..]);
                let end = i - usize::from(i > 0 && unit[i - 1] == 0);
                &unit[..end]
            }
            None => unit,
        })
    })
}

/// Read chroma_format_idc from an Annex B HEVC SPS, without consuming the picture.
pub fn hevc_chroma_format(data: &[u8]) -> Option<u8> {
    let sps = nal_units(data).find(|u| u.len() > 2 && Codec::Hevc.nal_type(u[0]) == 33)?;
    if sps[0] & 0x80 != 0 || sps[1] & 7 == 0 { return None; }
    let mut zeros = 0;
    let rbsp = sps[2..].iter().copied().filter(move |&b| {
        if zeros == 2 && b == 3 { zeros = 0; return false; }
        zeros = if b == 0 { (zeros + 1).min(2) } else { 0 };
        true
    });
    let mut bits = rbsp.flat_map(|b| (0..8).rev().map(move |i| (b >> i) & 1));
    bits.nth(3)?; // sps_video_parameter_set_id
    let layers = (bits.next()? << 2 | bits.next()? << 1 | bits.next()?) as usize;
    if layers > 6 { return None; }
    bits.nth(96)?; // temporal nesting flag, general profile_tier_level
    if layers > 0 {
        let mut skip = 0;
        for _ in 0..layers {
            skip += 88 * bits.next()? as usize + 8 * bits.next()? as usize;
        }
        bits.nth(2 * (8 - layers) + skip - 1)?;
    }
    fn ue(bits: &mut impl Iterator<Item = u8>) -> Option<u32> {
        let mut n = 0;
        while bits.next()? == 0 {
            n += 1;
            if n > 31 { return None; }
        }
        let mut value = 1u32;
        for _ in 0..n { value = value << 1 | bits.next()? as u32; }
        Some(value - 1)
    }
    if ue(&mut bits)? > 15 { return None; } // sps_seq_parameter_set_id
    let chroma = ue(&mut bits)?;
    (chroma <= 3).then_some(chroma as u8)
}

/// Types of the NAL units in an Annex B byte stream.
pub fn nal_types(b: &[u8], codec: Codec) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < b.len() {
        if b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1 {
            out.push(codec.nal_type(b[i + 3]));
            i += 3;
        } else {
            i += 1;
        }
    }
    out
}

/// Minimum Annex B NAL length (codec NAL header + at least 1 payload byte) to avoid
/// accepting header-only truncated NALs as valid parameter sets or IDR slices.
fn min_nal_len(codec: Codec) -> usize {
    match codec {
        Codec::H264 => 2,
        Codec::Hevc => 3,
    }
}

/// Check the first coded slice of this access unit, even if the MFT omitted CleanPoint.
pub fn has_idr(b: &[u8], codec: Codec) -> bool {
    let min_len = min_nal_len(codec);
    for unit in nal_units(b) {
        let Some(&first) = unit.first() else { continue };
        let t = codec.nal_type(first);
        match codec {
            Codec::H264 if (1..=5).contains(&t) => return t == 5 && unit.len() >= min_len,
            Codec::Hevc if t <= 31 => return matches!(t, 19 | 20) && unit.len() >= min_len,
            _ => {}
        }
    }
    false
}

/// Never mix a partial set from one access unit with a different cached set.
pub fn has_stream_header(b: &[u8], codec: Codec) -> bool {
    let min_len = min_nal_len(codec);
    let mut mask = 0u8;
    for unit in nal_units(b) {
        if unit.len() < min_len { continue; }
        let t = codec.nal_type(unit[0]);
        match (codec, t) {
            (Codec::H264, 7) => mask |= 1,
            (Codec::H264, 8) => mask |= 2,
            (Codec::Hevc, 32) => mask |= 1,
            (Codec::Hevc, 33) => mask |= 2,
            (Codec::Hevc, 34) => mask |= 4,
            _ => {}
        }
    }
    match codec {
        Codec::H264 => mask == 0b11,
        Codec::Hevc => mask == 0b111,
    }
}

/// Extract only complete Annex B parameter sets, never the picture, AUD or SEI.
pub fn stream_header(b: &[u8], codec: Codec) -> Vec<u8> {
    let min_len = min_nal_len(codec);
    let mut header = Vec::new();
    if has_stream_header(b, codec) {
        for unit in nal_units(b) {
            if unit.len() >= min_len && codec.is_stream_header(codec.nal_type(unit[0])) {
                header.extend_from_slice(&[0, 0, 0, 1]);
                header.extend_from_slice(unit);
            }
        }
    }
    header
}

#[cfg(test)]
mod tests {
    #[test]
    fn hevc444_sps_chroma() {
        // Prefixes of libx265 8-bit SPS units for the same 64x64 synthetic blue frame.
        let nv12 = [0,0,1,0x42,1,1,1,0x60,0,0,3,0,0x90,0,0,3,0,0,3,0,0x1e,0xa0];
        let ayuv = [0,0,0,1,0x42,1,1,4,8,0,0,3,0,0x9e,8,0,0,3,0,0,0x1e,0x90,4];
        assert_eq!(super::hevc_chroma_format(&nv12), Some(1));
        assert_eq!(super::hevc_chroma_format(&ayuv), Some(3));
        assert_eq!(super::hevc_chroma_format(&ayuv[..ayuv.len()-2]), None);
        assert_eq!(super::hevc_chroma_format(&[0,0,1,0x26,1,0x80]), None);
    }
    #[test]
    fn finds_nal_types() {
        use super::Codec;
        let b = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9];
        assert_eq!(super::nal_types(&b, Codec::H264), vec![7, 8, 5]);
        // VPS, SPS, PPS, IDR_W_RADL
        let h = [0, 0, 0, 1, 0x40, 1, 0, 0, 1, 0x42, 1, 0, 0, 1, 0x44, 1, 0, 0, 1, 0x26, 1];
        assert_eq!(super::nal_types(&h, Codec::Hevc), vec![32, 33, 34, 19]);
        assert!(Codec::Hevc.is_stream_header(32) && Codec::H264.is_stream_header(7));
    }

    #[test]
    fn extracts_only_complete_parameter_sets_and_identifies_idr() {
        use super::{Codec::*, has_idr, stream_header};
        let avc = [0, 0, 1, 9, 16, 0, 0, 0, 1, 0x67, 42, 0, 0, 1, 0x68, 2, 0, 0, 1, 0x65, 9];
        assert_eq!(stream_header(&avc, H264), [0, 0, 0, 1, 0x67, 42, 0, 0, 0, 1, 0x68, 2]);
        assert!(stream_header(&avc[..11], H264).is_empty());
        assert!(has_idr(&avc, H264));
        assert!(!has_idr(&[0, 0, 1, 0x41, 5], H264));

        let hevc = [0, 0, 1, 64, 1, 5, 0, 0, 1, 66, 1, 6, 0, 0, 1, 68, 1, 7, 0, 0, 1, 38, 1, 8];
        assert_eq!(super::nal_types(&stream_header(&hevc, Hevc), Hevc), [32, 33, 34]);
        assert!(stream_header(&hevc[..12], Hevc).is_empty());
        assert!(stream_header(&hevc[6..], Hevc).is_empty());
        assert!(has_idr(&hevc, Hevc));
        assert!(has_idr(&[0, 0, 0, 1, 40, 1, 8], Hevc));
        assert!(!has_idr(&[0, 0, 1, 42, 1, 8], Hevc));

        // Header-only truncated NALs must never count as valid parameter sets or IDR.
        assert!(stream_header(&[0, 0, 1, 0x67, 0, 0, 1, 0x68], H264).is_empty());
        assert!(!has_idr(&[0, 0, 1, 0x65], H264));
        assert!(stream_header(&[0, 0, 1, 64, 1, 0, 0, 1, 66, 1, 0, 0, 1, 68, 1], Hevc).is_empty());
        assert!(!has_idr(&[0, 0, 1, 38, 1], Hevc));
    }

    #[test]
    fn empty_and_adjacent_annex_b_units() {
        assert_eq!(super::nal_units(&[2, 3]).count(), 0);
        let b = [9, 0, 0, 1, 0, 0, 0, 1, 5, 0, 0, 1];
        assert_eq!(super::nal_units(&b).collect::<Vec<_>>(), [&[][..], &[5], &[]]);
    }

    #[test]
    fn counts_filler() {
        let b = [0, 0, 0, 1, 0x65, 9, 9, 0, 0, 0, 1, 0x0c, 0xff, 0xff, 0x80];
        let units: Vec<&[u8]> = super::nal_units(&b).collect();
        assert_eq!(units, vec![&[0x65, 9, 9][..], &[0x0c, 0xff, 0xff, 0x80][..]]);
        assert_eq!(super::filler_bytes(&b), 7);
    }

    #[test]
    fn strips_h264_and_hevc_filler_nalus() {
        use super::Codec;
        let mut h264 = vec![
            0, 0, 0, 1, 0x67, 1, 2, // SPS (type 7)
            0, 0, 1, 0x0c, 0xff, 0xff, 0x80, // Filler (type 12, 3-byte start code)
            0, 0, 0, 1, 0x65, 9, 8, // IDR (type 5)
            0, 0, 0, 1, 0x0c, 0xff, 0x80, // Filler (type 12, 4-byte start code)
        ];
        let removed = super::strip_filler_nalus(&mut h264, Codec::H264);
        assert_eq!(removed, 14);
        assert_eq!(h264, vec![0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x65, 9, 8]);
        assert_eq!(super::strip_filler_nalus(&mut h264, Codec::H264), 0);

        let mut hevc = vec![
            0, 0, 0, 1, 0x40, 0x01, 0xaa, // VPS (type 32)
            0, 0, 0, 1, 0x4c, 0x01, 0xff, 0xff, 0x80, // FD_NUT (type 38 = 0x4c >> 1)
            0, 0, 1, 0x26, 0x01, 0xbb, // IDR_W_RADL (type 19)
        ];
        let removed = super::strip_filler_nalus(&mut hevc, Codec::Hevc);
        assert_eq!(removed, 9);
        assert_eq!(hevc, vec![0, 0, 0, 1, 0x40, 0x01, 0xaa, 0, 0, 1, 0x26, 0x01, 0xbb]);

        // Trailing-only filler: truncates in-place with zero moves.
        let mut trailing = vec![0, 0, 0, 1, 0x65, 9, 8, 0, 0, 0, 1, 0x0c, 0xff, 0x80];
        assert_eq!(super::strip_filler_nalus(&mut trailing, Codec::H264), 7);
        assert_eq!(trailing, vec![0, 0, 0, 1, 0x65, 9, 8]);

        // Leading + consecutive fillers.
        let mut leading = vec![
            0, 0, 0, 1, 0x0c, 0xff,
            0, 0, 1, 0x0c, 0x80,
            0, 0, 0, 1, 0x65, 7,
        ];
        assert_eq!(super::strip_filler_nalus(&mut leading, Codec::H264), 11);
        assert_eq!(leading, vec![0, 0, 0, 1, 0x65, 7]);

        // All filler.
        let mut all_filler = vec![0, 0, 0, 1, 0x0c, 0xff, 0x80];
        assert_eq!(super::strip_filler_nalus(&mut all_filler, Codec::H264), 7);
        assert!(all_filler.is_empty());
    }

    #[test]
    fn has_stream_header_matches_nal_types() {
        use super::Codec;
        let cases: &[&[u8]] = &[
            &[],
            &[0, 0, 1],
            &[1, 2, 3, 4, 5],
            // H.264 P-frame only
            &[0, 0, 0, 1, 0x41, 0x9a, 0x24],
            // H.264 IDR without SPS
            &[0, 0, 0, 1, 0x65, 0x88, 0x84],
            // H.264 SPS (4-byte start code) + PPS + IDR
            &[0, 0, 0, 1, 0x67, 0x64, 0x00, 0, 0, 1, 0x68, 0xee, 0, 0, 0, 1, 0x65, 0x88],
            // H.264 AUD + SPS (3-byte start code)
            &[0, 0, 1, 0x09, 0x10, 0, 0, 1, 0x67, 0x42],
            // Back-to-back start code edge case
            &[0, 0, 1, 0, 0, 1, 0x67, 0x42],
            // HEVC IDR without VPS
            &[0, 0, 0, 1, 0x26, 0x01, 0xaa],
            // HEVC SPS + PPS without VPS
            &[0, 0, 0, 1, 0x42, 0x01, 0, 0, 1, 0x44, 0x01],
            // HEVC VPS + SPS + PPS + IDR (with payload bytes)
            &[0, 0, 0, 1, 0x40, 0x01, 0xaa, 0, 0, 1, 0x42, 0x01, 0xbb, 0, 0, 1, 0x44, 0x01, 0xcc, 0, 0, 1, 0x26, 0x01, 0xdd],
            // HEVC header-only truncated VPS + SPS + PPS + IDR (must be rejected)
            &[0, 0, 0, 1, 0x40, 0x01, 0, 0, 1, 0x42, 0x01, 0, 0, 1, 0x44, 0x01, 0, 0, 1, 0x26, 0x01],
            // HEVC AUD followed by VPS
            &[0, 0, 1, 0x46, 0x01, 0x50, 0, 0, 0, 1, 0x40, 0x01, 0xaa],
        ];
        for &b in cases {
            for codec in [Codec::H264, Codec::Hevc] {
                let min_len = super::min_nal_len(codec);
                let nals: Vec<u8> = super::nal_units(b)
                    .filter(|u| u.len() >= min_len)
                    .map(|u| codec.nal_type(u[0]))
                    .collect();
                let expected = match codec {
                    Codec::H264 => (7..=8).all(|t| nals.contains(&t)),
                    Codec::Hevc => (32..=34).all(|t| nals.contains(&t)),
                };
                assert_eq!(super::has_stream_header(b, codec), expected, "codec={codec:?}, bytes={b:02x?}");
            }
        }
    }
}
