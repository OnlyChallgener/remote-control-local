//! CPU-only capture from the single PipeWire node returned by the portal.
//! Nothing here opens the default remote or enumerates other nodes.
use std::{cell::Cell, io::Cursor, os::fd::OwnedFd, rc::Rc};

use anyhow::{Context, Result, anyhow, ensure};
use pipewire::{self as pw, spa};
use spa::{
    buffer::{ChunkFlags, DataType, meta::MetaVideoCrop},
    param::{ParamType, format::{FormatProperties as Prop, MediaSubtype, MediaType}, video::{VideoFormat, VideoInfoRaw}},
    pod::{self, Pod, Property, Value},
    utils::{Direction, Fraction, Id, Rectangle, SpaTypes},
};
use tokio::io::unix::AsyncFd;

use crate::host::{CaptureSink, Frame};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Area {
    pub width: u32,
    pub height: u32,
    pub x: u32,
    pub y: u32,
    pub full: (u32, u32),
}

impl Area {
    fn new(full: (u32, u32), crop: Option<(i32, i32, u32, u32)>) -> Result<Self> {
        let (x, y, width, height) = crop.unwrap_or((0, 0, full.0, full.1));
        let (x, y) = (u32::try_from(x)?, u32::try_from(y)?);
        ensure!(width > 0 && height > 0 && full.0 <= 8192 && full.1 <= 8192
            && width <= full.0.saturating_sub(x) && height <= full.1.saturating_sub(y),
            "invalid PipeWire crop or dimensions");
        Ok(Self { width, height, x, y, full })
    }

    // The portal wants stream-local logical coordinates, not physical pixels
    // or global monitor positions. Account for any source crop first.
    pub fn logical(self, x: f64, y: f64, size: (u32, u32)) -> (f64, f64) {
        let axis = |point: f64, start: u32, full: u32, logical: u32| {
            (point + start as f64) * (logical - 1) as f64 / full.saturating_sub(1).max(1) as f64
        };
        (axis(x, self.x, self.full.0, size.0), axis(y, self.y, self.full.1, size.1))
    }
}

fn copy_pixels(buffer: Vec<u8>, src: &[u8], pitch: i32, format: VideoFormat, area: Area) -> Result<Frame> {
    let rgb = matches!(format, VideoFormat::RGBA | VideoFormat::RGBx);
    ensure!(rgb || matches!(format, VideoFormat::BGRA | VideoFormat::BGRx), "unsupported PipeWire format");
    let row = area.full.0 as usize * 4;
    let step = if pitch == 0 { row } else { pitch.unsigned_abs() as usize };
    let stride = area.width as usize * 4;
    let rows = area.height as usize;
    let y = if pitch < 0 { area.full.1 - area.y - area.height } else { area.y } as usize;
    let start = y * step + area.x as usize * 4;
    ensure!(step >= row && start + (rows - 1) * step + stride <= src.len(), "short PipeWire plane");
    // libswscale may read up to 16 bytes past the final visible pixel.
    let mut bgra = CaptureSink::pixels(buffer, stride * rows);
    for j in 0..rows {
        let off = start + (if pitch < 0 { rows - 1 - j } else { j }) * step;
        let out = &mut bgra[j * stride..(j + 1) * stride];
        out.copy_from_slice(&src[off..off + stride]);
        if rgb {
            for pixel in out.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
        }
    }
    Ok(Frame { width: area.width, height: area.height, stride, bgra })
}

fn pod_bytes(obj: pod::Object) -> Result<Vec<u8>> {
    Ok(pod::serialize::PodSerializer::serialize(Cursor::new(Vec::new()), &Value::Object(obj))
        .map_err(|_| anyhow!("serialize PipeWire parameters"))?.0.into_inner())
}

fn formats(max_fps: u32) -> Result<Vec<u8>> {
    pod_bytes(pod::object!(SpaTypes::ObjectParamFormat, ParamType::EnumFormat,
        pod::property!(Prop::MediaType, Id, MediaType::Video),
        pod::property!(Prop::MediaSubtype, Id, MediaSubtype::Raw),
        pod::property!(Prop::VideoFormat, Choice, Enum, Id,
            VideoFormat::BGRx, VideoFormat::BGRx, VideoFormat::BGRA, VideoFormat::RGBx, VideoFormat::RGBA),
        pod::property!(Prop::VideoSize, Choice, Range, Rectangle, Rectangle { width: 1920, height: 1080 },
            Rectangle { width: 1, height: 1 }, Rectangle { width: 8192, height: 8192 }),
        pod::property!(Prop::VideoFramerate, Choice, Range, Fraction, Fraction { num: 60, denom: 1 },
            Fraction { num: 0, denom: 1 }, Fraction { num: max_fps, denom: 1 }),
    ))
}

fn configure(stream: &pw::stream::Stream, param: &Pod) -> Result<VideoInfoRaw> {
    let mut info = VideoInfoRaw::default();
    info.parse(param).map_err(|_| anyhow!("invalid PipeWire video format"))?;
    let types = (1 << DataType::MemPtr.as_raw()) | (1 << DataType::MemFd.as_raw());
    let memory = pod_bytes(pod::object!(SpaTypes::ObjectParamBuffers, ParamType::Buffers,
        Property::new(spa::sys::SPA_PARAM_BUFFERS_dataType, Value::Int(types)),
    ))?;
    let crop = pod_bytes(pod::object!(SpaTypes::ObjectParamMeta, ParamType::Meta,
        Property::new(spa::sys::SPA_PARAM_META_type, Value::Id(Id(spa::sys::SPA_META_VideoCrop))),
        Property::new(spa::sys::SPA_PARAM_META_size, Value::Int(size_of::<MetaVideoCrop>() as i32)),
    ))?;
    stream.update_params(&mut [Pod::from_bytes(&memory).context("PipeWire memory")?,
        Pod::from_bytes(&crop).context("PipeWire crop")?])?;
    Ok(info)
}

pub(super) type Geometry = Rc<Cell<Option<Area>>>;

struct Capture {
    format: Option<VideoInfoRaw>,
    geometry: Geometry,
    frames: Rc<CaptureSink>,
    failure: Rc<Cell<Option<anyhow::Error>>>,
}

impl Capture {
    fn process(&self, stream: &pw::stream::Stream) -> Result<()> {
        let Some(mut buf) = stream.dequeue_buffer() else { return Ok(()) };
        if (self.frames.paused)() { return Ok(()) }
        let Some(format) = &self.format else { return Ok(()) };
        // Drop only raw frames when the encoder is behind, never encoded references.
        let Ok(slot) = self.frames.frames.try_reserve() else { return Ok(()) };
        let crop = buf.find_meta::<MetaVideoCrop>().map(|m| m.meta_region())
            .filter(|m| m.is_valid()).map(|m| (m.position().x, m.position().y, m.size().width, m.size().height));
        let area = Area::new((format.size().width, format.size().height), crop)?;
        let [plane] = buf.datas_mut() else { return Err(anyhow!("expected a packed, single-plane PipeWire frame")) };
        ensure!(matches!(plane.type_(), DataType::MemPtr | DataType::MemFd)
            && !plane.as_raw().chunk.is_null(), "invalid PipeWire CPU plane");
        let chunk = plane.chunk();
        if chunk.size() == 0 || chunk.flags().contains(ChunkFlags::CORRUPTED) {
            return Ok(());
        }
        let (offset, size, stride) = (chunk.offset() as usize, chunk.size() as usize, chunk.stride());
        let data = plane.data().context("PipeWire did not map a CPU buffer")?;
        ensure!(!data.is_empty(), "empty PipeWire mapping");
        let src = data[offset % data.len()..].get(..size).context("truncated PipeWire chunk")?;
        let frame = copy_pixels(self.frames.pool.try_recv().unwrap_or_default(), src, stride, format.format(), area)?;
        self.geometry.set(Some(area));
        slot.send(frame);
        Ok(())
    }
}

pub(super) async fn run(fd: OwnedFd, node: u32, frames: Rc<CaptureSink>, geometry: Geometry) -> Result<()> {
    pw::init();
    let main = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&main, None)?;
    let core = context.connect_fd_rc(fd, None)?;
    let stream = pw::stream::StreamBox::new(&core, "Remote Control",
        pw::properties::properties! { *pw::keys::MEDIA_TYPE => "Video", *pw::keys::MEDIA_CATEGORY => "Capture", *pw::keys::MEDIA_ROLE => "Screen" })?;
    let failure = Rc::new(Cell::new(None));
    let state = Capture { frames, geometry, format: None, failure: failure.clone() };
    let _listener = stream.add_local_listener_with_user_data(state)
        .state_changed(|_, state, _, new| match new {
            pw::stream::StreamState::Error(e) => state.failure.set(Some(anyhow!("PipeWire: {e}"))),
            pw::stream::StreamState::Unconnected => state.failure.set(Some(anyhow!("PipeWire disconnected"))),
            _ => {}
        })
        .param_changed(|stream, state, id, param| {
            if id == ParamType::Format.as_raw() {
                state.geometry.set(None);
                state.format = match param.map(|p| configure(stream, p)).transpose() {
                    Ok(info) => info,
                    Err(e) => { state.failure.set(Some(e)); None }
                };
            }
        })
        .process(|stream, state| {
            if let Err(e) = state.process(stream) { state.failure.set(Some(e)); }
        }).register()?;
    let fmt = formats(if crate::codec::hw_requested() { 144 } else { 60 })?;
    let flags = pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS;
    stream.connect(Direction::Input, Some(node), flags, &mut [Pod::from_bytes(&fmt).context("PipeWire format")?])?;
    // SAFETY: the loop owns this stable fd and outlives the registration.
    let io = unsafe { AsyncFd::register_with_interest(main.loop_().fd(), tokio::io::Interest::READABLE) }
        .map_err(std::io::Error::from)?;
    loop {
        let mut ready = io.readable().await?;
        let n = main.loop_().iterate(pw::loop_::Timeout::None);
        if let Some(err) = failure.take() { return Err(err); }
        ensure!(n >= 0 || n == -libc::EINTR, "PipeWire dispatch failed: {n}");
        if n == 0 { ready.clear_ready(); }
        tokio::task::yield_now().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stride_crop_geometry_and_format_changes() -> Result<()> {
        let area = Area::new((3, 2), Some((1, 0, 2, 2)))?;
        let src: Vec<_> = (0u8..28).collect();
        let frame = copy_pixels(vec![0xff; 512], &src, 16, VideoFormat::BGRA, area)?;
        assert_eq!(&frame.bgra[..8], &src[4..12]);
        assert_eq!(&frame.bgra[8..16], &src[20..28]);
        assert_eq!(frame.bgra.len(), 16 + 16);
        assert_eq!(&frame.bgra[16..], &[0; 16]);
        let flipped = copy_pixels(Vec::new(), &src, -16, VideoFormat::RGBx, area)?;
        assert_eq!(&flipped.bgra[..4], &[22, 21, 20, 23]);
        assert_eq!(area.logical(0., 1., (5, 3)), (2., 2.));
        assert!(copy_pixels(Vec::new(), &src[..27], 16, VideoFormat::BGRA, area).is_err());
        assert!(Area::new((3, 2), Some((1, 0, 3, 2))).is_err());
        assert!(Area::new((3, 2), Some((-1, 0, 1, 1))).is_err());
        assert!(Pod::from_bytes(&formats(60)?).is_some());
        Ok(())
    }
}
