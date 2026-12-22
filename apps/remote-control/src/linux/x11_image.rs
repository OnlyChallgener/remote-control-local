//! One local MIT-SHM 1.2 segment per authorized root. Reading the server's
//! descriptor straight into the outgoing frame needs no SysV IDs or raw pointers.
use std::{fs::File, os::unix::fs::FileExt};

use anyhow::{Context, Result, ensure};
use x11rb::{
    connection::Connection,
    protocol::{
        randr::{ConnectionExt as _, NotifyMask},
        shm::ConnectionExt as _,
        xproto::{ConnectionExt as _, ImageFormat, ImageOrder, Screen, VisualClass},
    },
    rust_connection::RustConnection,
};

use crate::host::Frame;

pub(super) struct Image<'a> {
    conn: &'a RustConnection,
    root: u32,
    segment: u32,
    file: File,
    pub width: u16,
    pub height: u16,
}

impl<'a> Image<'a> {
    pub fn new(conn: &'a RustConnection, screen: &Screen) -> Result<Self> {
        let setup = conn.setup();
        let visual = screen.allowed_depths.iter().flat_map(|d| &d.visuals)
            .find(|v| v.visual_id == screen.root_visual).context("missing X11 root visual")?;
        ensure!(setup.image_byte_order == ImageOrder::LSB_FIRST
            && visual.class == VisualClass::TRUE_COLOR
            && (visual.red_mask, visual.green_mask, visual.blue_mask) == (0xff0000, 0xff00, 0xff)
            && setup.pixmap_formats.iter().any(|f| f.depth == screen.root_depth && f.bits_per_pixel == 32),
            "X11 capture requires an 8-bit BGRX TrueColor root");

        let root = screen.root;
        conn.randr_select_input(root, NotifyMask::SCREEN_CHANGE | NotifyMask::CRTC_CHANGE | NotifyMask::OUTPUT_CHANGE)?.check()?;
        let geometry = conn.get_geometry(root)?.reply()?;
        let (width, height) = (geometry.width, geometry.height);
        let monitors = conn.randr_get_monitors(root, true)?.reply()?;
        ensure!(!monitors.monitors.is_empty(), "no active RandR outputs");
        ensure!(width > 0 && height > 0 && width <= i16::MAX as u16 && height <= i16::MAX as u16,
            "unsupported X11 root size {width}x{height}");
        let bytes = u32::from(width) * u32::from(height) * 4;
        ensure!(bytes <= 256 * 1024 * 1024, "X11 frame exceeds capture buffer limit");

        let version = conn.shm_query_version()?.reply()?;
        ensure!((version.major_version, version.minor_version) >= (1, 2), "MIT-SHM 1.2 required");
        let segment = conn.generate_id()?;
        let reply = conn.shm_create_segment(segment, bytes, false)?.reply()
            .context("cannot allocate a local MIT-SHM segment")?;
        Ok(Self { conn, root, width, height, segment, file: reply.shm_fd.into() })
    }

    pub fn capture(&self, buffer: Vec<u8>) -> Result<Frame> {
        let width = u32::from(self.width);
        let height = u32::from(self.height);
        let stride = width as usize * 4;
        let len = stride * height as usize;
        let reply = self.conn.shm_get_image(self.root, 0, 0, self.width, self.height,
            u32::MAX, ImageFormat::Z_PIXMAP.into(), self.segment, 0)?.reply()?;
        ensure!(reply.size as usize == len, "unexpected MIT-SHM row layout");
        let mut bgra = crate::host::CaptureSink::pixels(buffer, len);
        self.file.read_exact_at(&mut bgra[..len], 0)?;
        Ok(Frame { width, height, stride, bgra })
    }
}

impl Drop for Image<'_> {
    fn drop(&mut self) {
        let _ = self.conn.shm_detach(self.segment);
        let _ = self.conn.flush();
    }
}
