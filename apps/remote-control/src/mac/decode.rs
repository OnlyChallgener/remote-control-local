//! macOS viewer: H.264 / HEVC decoding with VideoToolbox. The host sends
//! Annex B with the parameter sets in front of key frames; a new set starts a
//! new decompression session. Pictures come out as BGRA IOSurfaces, which
//! the window shows as they are.

use std::{
    ffi::c_void,
    sync::{Arc, Mutex},
};

use anyhow::{Result, bail};

use crate::{macmedia::*, mf};

/// A decoded picture (a retained `CVPixelBuffer`, IOSurface-backed BGRA).
pub struct Picture(pub Cf);

impl Picture {
    pub fn pixel_buffer(&self) -> CVPixelBufferRef {
        self.0.ptr() as CVPixelBufferRef
    }
}

enum Out {
    Picture(Cf),
    Dropped,
    Failed(OSStatus),
}

struct Slot {
    out: Mutex<Option<Out>>,
}

unsafe extern "C" fn on_picture(
    refcon: *mut c_void,
    _frame: *mut c_void,
    status: OSStatus,
    flags: u32,
    image: CVPixelBufferRef,
    _pts: CMTime,
    _duration: CMTime,
) {
    if refcon.is_null() {
        return;
    }
    let slot = unsafe { &*(refcon as *const Slot) };
    let r = if status != 0 {
        Out::Failed(status)
    } else if flags & kVTDecodeInfo_FrameDropped != 0 || image.is_null() {
        Out::Dropped
    } else {
        Out::Picture(Cf::retain(image as CFTypeRef))
    };
    *slot.out.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
}

struct Session {
    session: VTDecompressionSessionRef,
    format: Cf,
    slot: Arc<Slot>,
    refcon: *const Slot,
    hevc: bool,
    params: Vec<Vec<u8>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            VTDecompressionSessionWaitForAsynchronousFrames(self.session);
            VTDecompressionSessionInvalidate(self.session);
            CFRelease(self.session as CFTypeRef);
            drop(Arc::from_raw(self.refcon));
        }
    }
}

#[derive(Default)]
pub struct Decoder {
    s: Option<Session>,
    avcc: Vec<u8>,
}

unsafe impl Send for Decoder {}

fn is_param_set(t: u8, hevc: bool) -> bool {
    if hevc { matches!(t, 32..=34) } else { matches!(t, 7 | 8) }
}

/// Access unit delimiters and filler: nothing to decode.
fn skip(t: u8, hevc: bool) -> bool {
    if hevc { matches!(t, 35 | 38) } else { matches!(t, 9 | 12) }
}

impl Session {
    fn clear_out(&self) {
        *self.slot.out.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn take_out(&self) -> Option<Out> {
        self.slot.out.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    fn new(params: Vec<Vec<u8>>, hevc: bool) -> Result<Session> {
        let ptrs: Vec<*const u8> = params.iter().map(|p| p.as_ptr()).collect();
        let sizes: Vec<usize> = params.iter().map(|p| p.len()).collect();
        let mut fmt: CMFormatDescriptionRef = std::ptr::null_mut();
        let st = unsafe {
            if hevc {
                CMVideoFormatDescriptionCreateFromHEVCParameterSets(
                    std::ptr::null(),
                    params.len(),
                    ptrs.as_ptr(),
                    sizes.as_ptr(),
                    4,
                    std::ptr::null(),
                    &mut fmt,
                )
            } else {
                CMVideoFormatDescriptionCreateFromH264ParameterSets(std::ptr::null(), params.len(), ptrs.as_ptr(), sizes.as_ptr(), 4, &mut fmt)
            }
        };
        if st != 0 || fmt.is_null() {
            bail!("the stream's parameter sets were not accepted ({st})");
        }
        let format = Cf(fmt as CFTypeRef);
        let attrs = Dict::new();
        let pf = cf_i32(kCVPixelFormatType_32BGRA as i32);
        let io = Dict::new();
        unsafe {
            attrs.set(kCVPixelBufferPixelFormatTypeKey, pf.ptr());
            attrs.set(kCVPixelBufferIOSurfacePropertiesKey, io.ptr());
            attrs.set(kCVPixelBufferMetalCompatibilityKey, cf_bool(true));
        }
        let slot = Arc::new(Slot { out: Mutex::new(None) });
        let refcon = Arc::into_raw(Arc::clone(&slot));
        let cb = VTDecompressionOutputCallbackRecord { callback: on_picture, refcon: refcon as *mut c_void };
        let mut session: VTDecompressionSessionRef = std::ptr::null_mut();
        let st = unsafe {
            VTDecompressionSessionCreate(std::ptr::null(), fmt, std::ptr::null(), attrs.ptr(), &cb, &mut session)
        };
        if st != 0 || session.is_null() {
            unsafe { drop(Arc::from_raw(refcon)) };
            bail!("VideoToolbox could not start decoding {} ({st})", if hevc { "HEVC" } else { "H.264" });
        }
        let s = Session { session, format, slot, refcon, hevc, params };
        unsafe { VTSessionSetProperty(s.session, kVTDecompressionPropertyKey_RealTime, cf_bool(true)) };
        let dims = unsafe { CMVideoFormatDescriptionGetDimensions(s.format.ptr() as CMFormatDescriptionRef) };
        crate::log!("decoding {}x{} {} with VideoToolbox", dims.width, dims.height, if s.hevc { "HEVC" } else { "H.264" });
        Ok(s)
    }
}

impl Decoder {
    fn finish_decoded_out(&mut self, key: bool) -> Result<Option<Picture>> {
        let out = self.s.as_ref().and_then(Session::take_out);
        match out {
            Some(Out::Picture(pb)) => Ok(Some(Picture(pb))),
            Some(Out::Dropped) => {
                if key {
                    self.s = None;
                }
                Ok(None)
            }
            None => Ok(None),
            Some(Out::Failed(st)) => {
                self.s = None;
                bail!("VideoToolbox could not decode a frame ({st})")
            }
        }
    }

    /// One frame (Annex B). `Ok(None)`: nothing to show yet (no key frame
    /// seen, or the decoder held it back): ask the host for a key frame.
    pub fn decode(&mut self, data: &[u8], hevc: bool, key: bool) -> Result<Option<Picture>> {
        let codec = if hevc { mf::Codec::Hevc } else { mf::Codec::H264 };
        let mut params = Vec::new();
        let avcc = &mut self.avcc;
        avcc.clear();
        avcc.reserve(data.len());
        for nal in mf::nal_units(data) {
            if nal.is_empty() {
                continue;
            }
            let t = codec.nal_type(nal[0]);
            if is_param_set(t, hevc) {
                params.push(nal.to_vec());
            } else if !skip(t, hevc) {
                let Ok(len) = u32::try_from(nal.len()) else {
                    bail!("NAL unit too large ({} bytes)", nal.len());
                };
                avcc.extend_from_slice(&len.to_be_bytes());
                avcc.extend_from_slice(nal);
            }
        }
        if !params.is_empty() && self.s.as_ref().is_none_or(|s| s.params != params || s.hevc != hevc) {
            self.s = None;
            self.s = Some(Session::new(params, hevc)?);
        }
        let Some(s) = self.s.as_ref() else {
            return Ok(None);
        };
        if s.hevc != hevc {
            self.s = None;
            return Ok(None);
        }
        if avcc.is_empty() {
            return Ok(None);
        }
        unsafe {
            let mut bb: CMBlockBufferRef = std::ptr::null_mut();
            let st = CMBlockBufferCreateWithMemoryBlock(
                std::ptr::null(),
                std::ptr::null_mut(),
                avcc.len(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                avcc.len(),
                0,
                &mut bb,
            );
            if st != 0 || bb.is_null() {
                bail!("CMBlockBufferCreateWithMemoryBlock: {st}");
            }
            let bb = Cf(bb as CFTypeRef);
            let st = CMBlockBufferReplaceDataBytes(avcc.as_ptr() as *const c_void, bb.ptr() as CMBlockBufferRef, 0, avcc.len());
            if st != 0 {
                bail!("CMBlockBufferReplaceDataBytes: {st}");
            }
            let mut sb: CMSampleBufferRef = std::ptr::null_mut();
            let size = avcc.len();
            let st = CMSampleBufferCreateReady(
                std::ptr::null(),
                bb.ptr() as CMBlockBufferRef,
                s.format.ptr() as CMFormatDescriptionRef,
                1,
                0,
                std::ptr::null(),
                1,
                &size,
                &mut sb,
            );
            if st != 0 || sb.is_null() {
                bail!("CMSampleBufferCreateReady: {st}");
            }
            let sb = Cf(sb as CFTypeRef);
            s.clear_out();
            let mut info = 0u32;
            // Flags 0: decode now, on this thread (one frame in, one out).
            let st = VTDecompressionSessionDecodeFrame(s.session, sb.ptr() as CMSampleBufferRef, 0, std::ptr::null_mut(), &mut info);
            if st != 0 {
                // -12909 (bad data) and the like: start again at the next key frame.
                self.s = None;
                bail!("VideoToolbox could not decode a frame ({st})");
            }
            if info & kVTDecodeInfo_Asynchronous != 0 {
                let st = VTDecompressionSessionWaitForAsynchronousFrames(s.session);
                if st != 0 {
                    self.s = None;
                    bail!("VideoToolbox failed waiting for async frame ({st})");
                }
            }
        }
        self.finish_decoded_out(key)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::encode::{EncOptions, Encoder, PixelBuffer};

    fn make_h264_keyframe() -> Vec<u8> {
        let pb = PixelBuffer::nv12(320, 180).expect("create NV12 pixel buffer");
        pb.fill(|x, y| (((x + y) % 200) as u8 + 16, 128, 128));
        let mut enc = Encoder::new(
            320,
            180,
            30,
            1_000_000,
            EncOptions { codec: mf::Codec::H264, ..Default::default() },
        )
        .expect("create H.264 encoder");
        let encoded = enc.encode(pb.0, Duration::from_secs(2)).expect("encode frame").expect("keyframe output");
        assert!(encoded.key, "first encoded frame should be a keyframe");
        encoded.data
    }

    #[test]
    fn on_picture_ignores_null_refcon() {
        unsafe {
            on_picture(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                0,
                std::ptr::null_mut(),
                CMTime::invalid(),
                CMTime::invalid(),
            );
        }
    }

    #[test]
    fn on_picture_maps_status_and_drop_flags() {
        let slot = Slot { out: Mutex::new(None) };
        let refcon = &slot as *const Slot as *mut c_void;

        // status != 0 -> Out::Failed(status)
        unsafe {
            on_picture(refcon, std::ptr::null_mut(), -12909, 0, std::ptr::null_mut(), CMTime::invalid(), CMTime::invalid());
        }
        assert!(matches!(slot.out.lock().unwrap().take(), Some(Out::Failed(-12909))));

        // status == 0 && image.is_null() -> Out::Dropped
        unsafe {
            on_picture(refcon, std::ptr::null_mut(), 0, 0, std::ptr::null_mut(), CMTime::invalid(), CMTime::invalid());
        }
        assert!(matches!(slot.out.lock().unwrap().take(), Some(Out::Dropped)));

        // kVTDecodeInfo_FrameDropped -> Out::Dropped (even with a non-null image)
        let pb = PixelBuffer::nv12(16, 16).expect("create pixel buffer");
        unsafe {
            on_picture(
                refcon,
                std::ptr::null_mut(),
                0,
                kVTDecodeInfo_FrameDropped,
                pb.0,
                CMTime::invalid(),
                CMTime::invalid(),
            );
        }
        assert!(matches!(slot.out.lock().unwrap().take(), Some(Out::Dropped)));

        // status == 0 && flags == 0 && !image.is_null() -> Out::Picture
        unsafe {
            on_picture(
                refcon,
                std::ptr::null_mut(),
                0,
                0,
                pb.0,
                CMTime::invalid(),
                CMTime::invalid(),
            );
        }
        assert!(matches!(slot.out.lock().unwrap().take(), Some(Out::Picture(_))));
    }

    #[test]
    fn on_picture_handles_poisoned_mutex_without_panic() {
        let slot = Arc::new(Slot { out: Mutex::new(None) });
        let slot_bg = Arc::clone(&slot);
        let _ = std::thread::spawn(move || {
            let _guard = slot_bg.out.lock().unwrap();
            panic!("poison slot mutex");
        })
        .join();
        assert!(slot.out.is_poisoned());

        let refcon = Arc::as_ptr(&slot) as *mut c_void;
        unsafe {
            on_picture(refcon, std::ptr::null_mut(), -12909, 0, std::ptr::null_mut(), CMTime::invalid(), CMTime::invalid());
        }
        assert!(matches!(slot.out.lock().unwrap_or_else(|e| e.into_inner()).take(), Some(Out::Failed(-12909))));
    }

    #[test]
    fn decode_corrupt_frame_resets_session_without_uaf_and_recovers() {
        let keyframe = make_h264_keyframe();
        let mut dec = Decoder::default();

        // End-to-end integration test: verify that a corrupt frame triggers an
        // error reset without UAF and that a subsequent keyframe recovers cleanly.
        // The `Out::Failed` callback branch itself is deterministically covered by
        // `finish_decoded_out_handles_all_outcomes_without_uaf`.

        // 1. Valid keyframe initializes session and produces a picture.
        let pic = dec.decode(&keyframe, false, true).expect("decode valid keyframe");
        assert!(pic.is_some(), "expected decoded picture for valid keyframe");
        assert!(dec.s.is_some());

        // 2. Corrupt IDR slice NAL triggers error/drop reset without UAF/SIGSEGV.
        let corrupt = [0x00, 0x00, 0x00, 0x01, 0x65, 0xff, 0xff, 0xff, 0xff, 0xde, 0xad, 0xbe, 0xef];
        let res = dec.decode(&corrupt, false, true);
        assert!(matches!(res, Err(_) | Ok(None)), "expected error or drop on corrupt IDR slice, got picture");
        assert!(dec.s.is_none(), "session should be reset after corrupt IDR failure/drop");

        // 3. Subsequent valid keyframe rebuilds session and decodes cleanly.
        let pic2 = dec.decode(&keyframe, false, true).expect("recover with valid keyframe");
        assert!(pic2.is_some(), "expected decoded picture after recovery");
        assert!(dec.s.is_some());
    }

    #[test]
    fn finish_decoded_out_handles_all_outcomes_without_uaf() {
        let keyframe = make_h264_keyframe();
        let mut dec = Decoder::default();
        let pic = dec
            .decode(&keyframe, false, true)
            .expect("decode valid keyframe")
            .expect("expected decoded picture for valid keyframe");
        assert!(dec.s.is_some());

        // 1. Empty slot -> Ok(None), session stays active.
        dec.s.as_ref().expect("active session").clear_out();
        let out = dec.finish_decoded_out(false).expect("empty slot should return Ok(None)");
        assert!(out.is_none());
        assert!(dec.s.is_some());

        // 2. Real CVPixelBuffer via on_picture -> Ok(Some(_)), session stays active.
        let refcon = dec.s.as_ref().expect("active session").refcon as *mut c_void;
        unsafe {
            on_picture(
                refcon,
                std::ptr::null_mut(),
                0,
                0,
                pic.pixel_buffer(),
                CMTime::invalid(),
                CMTime::invalid(),
            );
        }
        let out = dec.finish_decoded_out(false).expect("picture should return Ok(Some)");
        assert!(out.is_some());
        assert!(dec.s.is_some());

        // 3. Dropped non-keyframe -> Ok(None), session stays active.
        let refcon = dec.s.as_ref().expect("active session").refcon as *mut c_void;
        unsafe {
            on_picture(
                refcon,
                std::ptr::null_mut(),
                0,
                kVTDecodeInfo_FrameDropped,
                std::ptr::null_mut(),
                CMTime::invalid(),
                CMTime::invalid(),
            );
        }
        let out = dec.finish_decoded_out(false).expect("dropped non-key should return Ok(None)");
        assert!(out.is_none());
        assert!(dec.s.is_some());

        // 4. Dropped keyframe -> Ok(None), session is reset.
        let refcon = dec.s.as_ref().expect("active session").refcon as *mut c_void;
        unsafe {
            on_picture(
                refcon,
                std::ptr::null_mut(),
                0,
                kVTDecodeInfo_FrameDropped,
                std::ptr::null_mut(),
                CMTime::invalid(),
                CMTime::invalid(),
            );
        }
        let out = dec.finish_decoded_out(true).expect("dropped key should return Ok(None)");
        assert!(out.is_none());
        assert!(dec.s.is_none(), "session should be reset when a keyframe is dropped");

        // 5. Rebuild session, then inject status != 0 -> Err, session is reset without UAF.
        let pic2 = dec.decode(&keyframe, false, true).expect("rebuild session with keyframe");
        assert!(pic2.is_some());
        let refcon = dec.s.as_ref().expect("active session").refcon as *mut c_void;
        unsafe {
            on_picture(
                refcon,
                std::ptr::null_mut(),
                -12909,
                0,
                std::ptr::null_mut(),
                CMTime::invalid(),
                CMTime::invalid(),
            );
        }
        let err = dec.finish_decoded_out(false);
        assert!(err.is_err(), "expected Err on Out::Failed");
        assert!(dec.s.is_none(), "session should be reset on Out::Failed");

        // 6. Session can still be recreated cleanly afterwards.
        let pic3 = dec.decode(&keyframe, false, true).expect("recover with valid keyframe");
        assert!(pic3.is_some());
        assert!(dec.s.is_some());
    }
}
