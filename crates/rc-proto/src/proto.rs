//! Messages on the control stream and the header in front of each video frame.
//! All integers are big-endian.
//!
//! Control stream (reliable, opened by the viewer): each message is
//! `u32 length` + `u8 type` + body, where length counts the type byte and body.
//! Type numbers: 1-19 core, 20-29 clipboard, 30-39 cursor, 40-49 keyboard,
//! 50-59 service mode, 60-69 meeting (on its own ALPN, see `meet`), 70-79 displays,
//! 80-89 audio, 90-99 gamepad.

use anyhow::{Result, bail};
use std::net::{IpAddr, SocketAddr};

/// 3: the hello carries a device proof; the host may ask its user first.
pub const ALPN: &[u8] = b"rc/desktop/3";
/// Meeting between the cores of two devices (`Msg::MeetHi` and its answers).
pub const MEET_ALPN: &[u8] = b"rc/meet/1";

/// Maximum number of unverified WAN hints in an optional Meet trailer.
pub const MAX_MEET_WAN_CANDIDATES: usize = 4;
const MEET_WAN_V1: &[u8; 3] = b"WA\x01";

pub const EVENT_NONE: u8 = 0;
/// I put you in my device list.
pub const EVENT_REMEMBER: u8 = 1;
/// I deleted you from my device list.
pub const EVENT_FORGET: u8 = 2;
/// I want us to remember each other (you are not in my list yet).
pub const EVENT_ASK: u8 = 3;
/// I did not agree to remember each other.
pub const EVENT_NO: u8 = 4;
/// Authenticated sender has a file offer for this peer.
pub const EVENT_FILES_PENDING: u8 = 5;

/// I have not met you (no code, not on my LAN, not in my list).
pub const REFUSE_UNKNOWN: u8 = 1;
/// I deleted you from my device list.
pub const REFUSE_FORGOTTEN: u8 = 2;
/// The connection code is over an hour old and was never used.
pub const REFUSE_CODE_EXPIRED: u8 = 3;
/// Another device used the connection code first.
pub const REFUSE_CODE_USED: u8 = 4;
/// The code was revoked, or its sender restarted since.
pub const REFUSE_CODE_UNKNOWN: u8 = 5;
/// The batch enrollment code has expired.
pub const REFUSE_BATCH_EXPIRED: u8 = 6;
/// The batch enrollment code has reached its maximum device count.
pub const REFUSE_BATCH_FULL: u8 = 7;
/// The batch enrollment code was revoked or does not match the active slot.
pub const REFUSE_BATCH_INVALID: u8 = 8;

/// Application close codes on the desktop connection (0 is a normal end).
/// The host has not met the viewer (no connection code, not on its LAN, not
/// in its device list).
pub const CLOSE_NOT_MET: u32 = 1;
pub const CLOSE_BUSY: u32 = 2;
/// The host's computer is restarting, shutting down or signing out.
pub const CLOSE_SHUTDOWN: u32 = 3;
/// The host program was closed or stopped (the service, the lobby, Ctrl+C).
pub const CLOSE_STOPPED: u32 = 4;
/// The host's user said no (now or earlier in this run).
pub const CLOSE_DENIED: u32 = 5;
/// Nobody answered the host's confirmation within 30 s.
pub const CLOSE_NO_ANSWER: u32 = 6;
/// The host is locked or at the login screen and the viewer is not one of its own computers.
pub const CLOSE_LOCKED: u32 = 7;
/// Only a public relay was left between the two for too long.
pub const CLOSE_NO_DIRECT: u32 = 8;
/// The host's user clicked "disconnect".
pub const CLOSE_DISCONNECTED: u32 = 9;
/// The host node is handing off to/from the background service and will be back shortly.
pub const CLOSE_HANDOFF: u32 = 10;
/// A pinned display disappeared or cannot be shown (including privacy mode).
pub const CLOSE_DISPLAY_UNAVAILABLE: u32 = 11;
/// The authorized session could not produce video; reconnecting is not a recovery strategy.
pub const CLOSE_CAPTURE_FAILED: u32 = 12;
/// Another auto-accept authorized device manually took over this remote session.
pub const CLOSE_TAKEN_OVER: u32 = 13;
/// The viewer closed the window or ended the session intentionally.
pub const CLOSE_USER_EXIT: u32 = 14;
/// The host is rebinding the privacy screen and the viewer should reconnect.
pub const CLOSE_PRIVACY_REBIND: u32 = 15;
/// The host's display layout is transiently busy; the viewer should retry shortly.
pub const CLOSE_LAYOUT_BUSY: u32 = 16;
/// A newer generation of the same logical session replaced this connection.
pub const CLOSE_REPLACED: u32 = 17;


/// Largest control message accepted. Bulk data (clipboard) goes on its own streams.
pub const MAX_MSG: usize = 1 << 20;

/// First byte of a unidirectional stream: what it carries.
pub const STREAM_CLIPBOARD: u8 = 1;
/// First byte of a bidirectional stream: a file of the other side's copied files (`clipfiles`).
pub const STREAM_FILE: u8 = 2;
/// First byte of a unidirectional stream: lossless PCM audio frames (`audio`).
pub const STREAM_AUDIO: u8 = 3;
/// First byte of a unidirectional auxiliary stream: low-priority `AppIcon` / `WindowThumb` frames.
pub const STREAM_AUX: u8 = 4;
/// First byte of a cancellable unidirectional recovery keyframe stream.
pub const STREAM_KEYFRAME: u8 = 5;

/// Video payload header: flags, stream width, stream height, host time from
/// the screen update to the encoded frame in microseconds.
pub const FRAME_HDR: usize = 1 + 2 + 2 + 4;
const F_KEY: u8 = 1;
const F_HEVC: u8 = 2;
const F_444: u8 = 4;

/// Hello capability bits: what the viewer can decode besides H.264.
pub const CAN_HEVC: u8 = 1;
/// HEVC Main 4:4:4, decoded to AYUV and drawn (文字清晰).
pub const CAN_HEVC444: u8 = 2;
/// Viewer never consumes host window list/thumbnails (desktop PC viewer);
/// host skips spawning `watch_windows` entirely.
pub const CAN_NO_WINDOWS: u8 = 4;
/// Role request for an already-authorized extra display: video and keyboard/mouse
/// only. The primary viewer owns the device's audio, clipboard and gamepad.
pub const CAN_DETACHED_DISPLAY: u8 = 8;
/// Viewer can receive an explicit, session-bound headless privacy pop-out grant.
pub const CAN_PRIVATE_POPOUT: u8 = 16;
/// This viewer understands the host-to-viewer RelativeMouse hint (tag 35).
pub const CAN_RELATIVE_MOUSE: u8 = 32;
/// Interactive Windows viewer supports LockKeysReady / LockKeys (tags 46/47).
pub const CAN_LOCK_KEYS: u8 = 64;
/// Viewer accepts a snapshot and acknowledgements for its own temporary displays.
pub const CAN_VDISPLAY_MEMORY: u8 = 128;
pub const MAX_REMEMBERED_VDISPLAYS: usize = 4;
/// Info.streaming flags byte: this host understands CAN_DETACHED_DISPLAY.
pub const INFO_DETACHED_DISPLAY_SUPPORTED: u8 = 4;
pub const INFO_PRIVATE_PRIMARY_SWITCH: u8 = 8;
/// A writable host session accepting native touch frames (tag 48).
pub const INFO_MULTI_TOUCH_SUPPORTED: u8 = 16;
/// The host is a Mac (see `Streaming::host_mac`).
pub const INFO_HOST_MAC: u8 = 32;

/// `Msg::WatchWindows` modes: off, window list + icons only, or full (with live thumbnails).
pub const WIN_WATCH_OFF: u8 = 0;
pub const WIN_WATCH_LIST: u8 = 1;
pub const WIN_WATCH_FULL: u8 = 2;

/// Largest cursor side sent (256 × 256 × 4 bytes is 256 KB on the control stream).
pub const MAX_CURSOR_SIDE: u16 = 256;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CursorImage {
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    /// True physical size rendered on the host monitor (accounts for Windows
    /// Accessibility `CursorBaseSize` and monitor DPI bucket scaling).
    pub disp_w: u16,
    pub disp_h: u16,
    /// 32-bit BGRA rows, top-down; empty for a monochrome cursor.
    pub color: Vec<u8>,
    /// 1-bit AND mask rows, each padded to 16 bits as CreateBitmap wants.
    /// A monochrome cursor has its XOR mask rows after them (2 × height rows).
    pub mask: Vec<u8>,
}

impl CursorImage {
    pub fn stride(width: u16) -> usize {
        (width as usize).div_ceil(16) * 2
    }

    pub fn is_color(&self) -> bool {
        !self.color.is_empty()
    }

    pub fn mask_rows(&self) -> usize {
        if self.is_color() { self.height as usize } else { self.height as usize * 2 }
    }

    pub fn display_size(&self) -> (u16, u16) {
        let w = if self.disp_w > 0 { self.disp_w } else { self.width };
        let h = if self.disp_h > 0 { self.disp_h } else { self.height };
        (w, h)
    }

    /// Sizes agree and are within limits (the image comes from the network).
    pub fn valid(&self) -> bool {
        let (w, h) = (self.width as usize, self.height as usize);
        (1..=MAX_CURSOR_SIDE as usize).contains(&w)
            && (1..=MAX_CURSOR_SIDE as usize).contains(&h)
            && self.hot_x < self.width
            && self.hot_y < self.height
            && self.disp_w <= 2048
            && self.disp_h <= 2048
            && (self.color.is_empty() || self.color.len() == w * h * 4)
            && self.mask.len() == Self::stride(self.width) * self.mask_rows()
    }
}

/// What the viewer wants the picture to be (its 画面 menu). The host picks
/// the largest picture within every limit set, never larger than its display.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quality {
    /// Fit inside this many pixels (the viewer's screen, for 自动); 0 = no box.
    pub fit_w: u16,
    pub fit_h: u16,
    /// The shorter side at most this (1440, 1080, 720); 0 = no limit.
    pub short: u16,
    /// Frames per second; 0 = 60.
    pub fps: u8,
    /// Highest bitrate in kbit/s; 0 = by picture size and frame rate.
    pub kbps: u32,
    /// YUV 4:4:4 if both ends can (sharp coloured text).
    pub yuv444: bool,
    /// The frame rate is 自动: the host may lower it on a slow link.
    pub auto_fps: bool,
}

impl Quality {
    fn write(&self, w: &mut W<'_>) {
        w.u16(self.fit_w)
            .u16(self.fit_h)
            .u16(self.short)
            .u8(self.fps)
            .u32(self.kbps)
            .u8(self.yuv444 as u8)
            .u8(self.auto_fps as u8);
    }

    fn read(r: &mut R) -> Result<Quality> {
        Ok(Quality {
            fit_w: r.u16()?,
            fit_h: r.u16()?,
            short: r.u16()?,
            fps: r.u8()?,
            kbps: r.u32()?,
            yuv444: r.u8()? != 0,
            auto_fps: r.u8()? != 0,
        })
    }
}

/// What the host streams now, after the viewer's `Quality`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Streaming {
    pub fps: u8,
    /// The highest bitrate, kbit/s.
    pub max_kbps: u32,
    /// Both ends can do 4:4:4 (the menu offers it).
    pub can444: bool,
    pub yuv444: bool,
    /// False on legacy hosts; do not launch a detached display without this bit.
    pub detached_display_supported: bool,
    pub private_primary_switch: bool,
    pub multi_touch_supported: bool,
    /// The host is a Mac (INFO_HOST_MAC): it turns the PC keys it gets into Mac
    /// keys by what they do (Ctrl is ⌘ Command, Win is ⌃ Control, Alt is ⌥
    /// Option), so a Mac viewer sends its ⌘ as Ctrl and gets ⌘ there; viewers
    /// also show the Mac controls (keyboard, shortcuts) instead of the Windows
    /// ones. Older viewers ignore it.
    pub host_mac: bool,
}

pub const MAX_TOUCH_CONTACTS: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TouchPhase {
    Down = 1,
    Move = 2,
    Up = 3,
    Cancel = 4,
}

impl TryFrom<u8> for TouchPhase {
    type Error = anyhow::Error;
    fn try_from(phase: u8) -> Result<Self> {
        Ok(match phase {
            1 => Self::Down,
            2 => Self::Move,
            3 => Self::Up,
            4 => Self::Cancel,
            _ => bail!("invalid touch phase {phase}"),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TouchContact {
    pub id: u8,
    pub phase: TouchPhase,
    pub x: u16,
    pub y: u16,
}

/// All active fingers plus fingers released/canceled in this sample. Empty cancels all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TouchFrame(Vec<TouchContact>);

impl TouchFrame {
    pub fn new(contacts: Vec<TouchContact>) -> Result<Self> {
        let mut seen = 0u16;
        for c in &contacts {
            if usize::from(c.id) >= MAX_TOUCH_CONTACTS || seen & (1 << c.id) != 0 {
                bail!("invalid or repeated touch slot {}", c.id);
            }
            seen |= 1 << c.id;
        }
        Ok(Self(contacts))
    }

    pub fn contacts(&self) -> &[TouchContact] {
        &self.0
    }
}

/// `AudioCfg::host_volume` sentinel: leave the host's speaker volume untouched
/// (or restore the original volume if this session previously overrode it).
pub const HOST_VOL_UNCHANGED: u8 = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioCfg {
    pub enabled: bool,
    /// 1 = mono, 2 = stereo.
    pub channels: u8,
    /// false = Opus 48 kHz, true = Lossless 24-bit PCM at min(host, viewer) sample rate.
    pub lossless: bool,
    /// Viewer's output device native sample rate in Hz (0 = unspecified / no cap).
    pub max_rate_hz: u32,
    /// Target host speaker volume (`0..=100`, 0 mutes the speakers), or `HOST_VOL_UNCHANGED` (`255`).
    pub host_volume: u8,
}

impl Default for AudioCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            channels: 2,
            lossless: false,
            max_rate_hz: 0,
            host_volume: HOST_VOL_UNCHANGED,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub key: bool,
    /// HEVC instead of H.264.
    pub hevc: bool,
    /// HEVC Main 4:4:4 (a new decoder for it).
    pub yuv444: bool,
    pub width: u16,
    pub height: u16,
    pub host_us: u32,
}

impl FrameHeader {
    pub fn to_bytes(&self) -> [u8; FRAME_HDR] {
        let mut out = [0u8; FRAME_HDR];
        out[0] = if self.key { F_KEY } else { 0 }
            | if self.hevc { F_HEVC } else { 0 }
            | if self.yuv444 { F_444 } else { 0 };
        out[1..3].copy_from_slice(&self.width.to_be_bytes());
        out[3..5].copy_from_slice(&self.height.to_be_bytes());
        out[5..9].copy_from_slice(&self.host_us.to_be_bytes());
        out
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_bytes());
    }

    pub fn parse(b: &[u8]) -> Option<(FrameHeader, &[u8])> {
        if b.len() < FRAME_HDR {
            return None;
        }
        let h = FrameHeader {
            key: b[0] & F_KEY != 0,
            hevc: b[0] & F_HEVC != 0,
            yuv444: b[0] & F_444 != 0,
            width: u16::from_be_bytes([b[1], b[2]]),
            height: u16::from_be_bytes([b[3], b[4]]),
            host_us: u32::from_be_bytes([b[5], b[6], b[7], b[8]]),
        };
        Some((h, &b[FRAME_HDR..]))
    }
}

/// Header following the STREAM_KEYFRAME tag. All integers are big-endian.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyframeStreamHeader {
    pub epoch: u32,
    /// 0 = H.264, 1 = HEVC 4:2:0, 2 = HEVC 4:4:4.
    pub codec: u8,
    pub frame: u32,
    /// Exact payload size: the ordinary FrameHeader followed by the Annex B access unit.
    pub len: u32,
}

impl KeyframeStreamHeader {
    pub const SIZE: usize = 4 + 1 + 4 + 4;

    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut b = [0; Self::SIZE];
        b[..4].copy_from_slice(&self.epoch.to_be_bytes());
        b[4] = self.codec;
        b[5..9].copy_from_slice(&self.frame.to_be_bytes());
        b[9..].copy_from_slice(&self.len.to_be_bytes());
        b
    }

    /// Read exactly SIZE bytes after the tag; enforce the receiver's frame budget before allocation.
    pub fn parse(b: &[u8], max_len: u32) -> Option<Self> {
        let b: &[u8; Self::SIZE] = b.try_into().ok()?;
        let len = u32::from_be_bytes(b[9..].try_into().unwrap());
        (b[4] <= 2 && len > FRAME_HDR as u32 && len <= max_len).then(|| Self {
            epoch: u32::from_be_bytes(b[..4].try_into().unwrap()),
            codec: b[4],
            frame: u32::from_be_bytes(b[5..9].try_into().unwrap()),
            len,
        })
    }
}

/// Once a second from host to viewer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HostStats {
    pub fps: u16,
    pub kbps: u32,
    /// Per mille of due frames.
    pub skipped_pm: u16,
    pub frame_rtt_p50_us: u32,
    pub frame_rtt_p95_us: u32,
    /// Screen update to encoded frame.
    pub host_p50_us: u32,
    pub host_p95_us: u32,
    /// Of that: colour conversion plus encoding.
    pub encode_p50_us: u32,
    pub encode_p95_us: u32,
    /// 0 = none, 1 = direct, 2 = relay.
    pub path: u8,
    pub path_rtt_us: u32,
    /// The bitrate the rate controller allows right now (what is sent can be
    /// far lower when the screen is still).
    pub rate_kbps: u32,
    /// Encoded frame size as a percentage of the size asked for: median and largest.
    pub size_p50_pct: u16,
    pub size_max_pct: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VdisplaySpec {
    pub width: u16,
    pub height: u16,
    pub hz: u16,
    pub dpi_percent: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VdisplayMemoryEntry {
    pub id: String,
    pub spec: VdisplaySpec,
    pub saved_index: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VdisplayMemoryEvent {
    Snapshot(Vec<VdisplayMemoryEntry>),
    Created { id: String, spec: VdisplaySpec },
    Closed { id: String },
}

impl VdisplaySpec {
    fn write(&self, w: &mut W<'_>) {
        w.u16(self.width).u16(self.height).u16(self.hz).u16(self.dpi_percent);
    }

    fn read(r: &mut R) -> Result<Self> {
        Ok(Self {
            width: r.u16()?,
            height: r.u16()?,
            hz: r.u16()?,
            dpi_percent: r.u16()?,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VdisplayHello {
    pub auto_spec: VdisplaySpec,
    /// `0` = first time (prompt if no displays), `1` = use `auto_spec`, `2` = use `saved_spec`.
    pub auto_mode: u8,
    pub saved_spec: VdisplaySpec,
    pub last_display_id: String,
    pub read_only: bool,
    /// Controller prefers entering privacy screen automatically on connect (honored only for auto-accept peers).
    pub auto_privacy: bool,
    /// Automatic background reconnect/rejoin (never preempts another active device).
    pub rejoin: bool,
    /// Prefer physical screen-off over the default overlay; not an authorization.
    pub prefer_physical: bool,
}

impl VdisplayHello {
    fn write(&self, w: &mut W<'_>, restore: &[VdisplaySpec]) {
        self.auto_spec.write(w);
        w.u8(self.auto_mode);
        self.saved_spec.write(w);
        w.str(&self.last_display_id).u8(self.read_only as u8);
        let flags = (self.auto_privacy as u8) | ((self.rejoin as u8) << 1) | ((self.prefer_physical as u8) << 2);
        if flags != 0 || !restore.is_empty() {
            w.u8(flags);
        }
        if !restore.is_empty() {
            w.u8(restore.len().min(MAX_REMEMBERED_VDISPLAYS) as u8);
            for spec in restore.iter().take(MAX_REMEMBERED_VDISPLAYS) { spec.write(w); }
        }
    }

    fn read(r: &mut R) -> Result<Self> {
        let auto_spec = VdisplaySpec::read(r)?;
        let auto_mode = r.u8()?;
        let saved_spec = VdisplaySpec::read(r)?;
        let last_display_id = r.str()?;
        let read_only = r.u8()? != 0;
        let flags = if r.0.is_empty() { 0 } else { r.u8()? };
        let auto_privacy = flags & 1 != 0;
        let rejoin = flags & 2 != 0;
        Ok(Self {
            auto_spec,
            auto_mode,
            saved_spec,
            last_display_id,
            read_only,
            auto_privacy,
            rejoin,
            prefer_physical: flags & 4 != 0,
        })
    }
}

/// Windows per-monitor scale steps, ordered by DisplayConfigDpiGet relative index.
pub const DPI_SCALE_STEPS: &[u16] = &[100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];

/// One of the host's displays, as placed on its virtual desktop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MonitorDesc {
    /// The DXGI device name, e.g. `\\.\DISPLAY2`.
    pub name: String,
    /// Stable display ID: virtual display UUID, or DXGI device name for physical displays.
    pub id: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    /// Degrees clockwise: 0, 90, 180 or 270.
    pub rotation: u16,
    /// Refresh rate in Hz (e.g. 60, 120, 144).
    pub hz: u16,
    /// True if this is a virtual display managed by SudoVDA.
    pub is_virtual: bool,
    /// Virtual display kind (`VDISP_KIND_*`).
    pub kind: u8,
    /// 1-based virtual display slot (`虚拟屏 1`, ...); 0 for physical displays.
    pub slot: u8,
    /// Effective Windows scale and range; zero means unavailable.
    pub dpi_percent: u16,
    pub dpi_min_percent: u16,
    pub dpi_max_percent: u16,
    /// True when closing this display is forbidden (sole active display under physical privacy).
    pub protected: bool,
    /// True for the auto-created privacy display (slot 0), which does not count toward the normal limit.
    pub is_privacy_auto: bool,
}

/// One visible top-level window running on the host desktop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowDesc {
    pub hwnd: u64,
    pub app_key: String,
    pub app_name: String,
    pub title: String,
    pub monitor: u8,
    pub minimized: bool,
    /// Normalized `0..=65535` bounds relative to `monitor` (`0` = unknown).
    pub rx: u16,
    pub ry: u16,
    pub rw: u16,
    pub rh: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Msg {
    /// Viewer -> host, first message. caps: CAN_HEVC. `proof`: an `rcd1`
    /// device proof when the viewer connects with a session key of its own
    /// (see `ident`), empty when it connects with its device key.
    Hello { caps: u8, proof: String, quality: Quality, vdisplay: VdisplayHello },
    HelloWithVdisplayMemory { caps: u8, proof: String, quality: Quality, vdisplay: VdisplayHello, restore_vdisplays: Vec<VdisplaySpec> },
    /// Distinct first message: even a legacy host predating detached displays must refuse, never start ordinary capture.
    PrivateHello { caps: u8, proof: String, quality: Quality, vdisplay: VdisplayHello, grant: String },
    /// Viewer -> host: the picture should be like this from now on.
    Quality(Quality),
    /// Host -> viewer: the host's user is being asked to allow this session.
    Waiting,
    /// Host -> viewer: the picture stops (on) because the only way left goes
    /// through a public relay, or goes on again (off).
    Paused { on: bool },
    /// Viewer -> host. Position over the whole stream, 0..=65535 on each axis.
    MouseMove { x: u16, y: u16 },
    /// 0 left, 1 right, 2 middle, 3 back, 4 forward.
    MouseButton { button: u8, down: bool },
    /// Viewer -> host: left-button up for a confirmed tap, identified by a nonzero sequence.
    ImeTapUp { seq: u32 },
    /// Host -> viewer: reply to that tap. Zero field means a confirmed non-input target.
    ImeTarget { seq: u32, field: u32 },
    /// Viewer -> host: native-touch tap probe at normalized 0..=65535 screen coords.
    ImeProbe { seq: u32, x: u16, y: u16 },
    /// Wheel delta in WHEEL_DELTA units (120 per notch).
    Wheel { delta: i16, horizontal: bool },
    /// Set-1 scan code; 0xE0xx for extended keys.
    Key { scan: u16, down: bool },
    /// Host -> capable viewer, after accepting interactive input on this connection.
    LockKeysReady,
    /// Viewer -> host: desired toggles (Caps=1, Num=2, Scroll=4), not key presses.
    LockKeys { mask: u8 },
    /// Viewer -> host: direct UTF-8 text input (Chinese/voice IME), injected via KEYEVENTF_UNICODE.
    TextInput { text: String },
    /// Viewer -> host: stylus/pen input (`phase`: 0 hover, 1 down, 2 move, 3 up, 4 cancel).
    Pen { phase: u8, x: u16, y: u16, pressure: u16, tilt_x: i8, tilt_y: i8, flags: u8 },
    /// Viewer -> host on the reliable control stream, only when Info advertises support.
    TouchFrame(TouchFrame),
    /// Viewer -> host: external physical mouse relative motion.
    MouseDelta { dx: i16, dy: i16 },
    /// Viewer lost focus: let go of every key and button.
    ReleaseAll,
    /// Viewer requests one reliable recovery frame for this epoch.
    NeedKey { epoch: u32 },
    /// Viewer decoded the requested frame and can accept dependent frames.
    KeyReady { epoch: u32, frame: u32 },
    /// Viewer -> host: client switched or nominated QUIC `path_id` for this `epoch`; host applies
    /// local Available/Backup priority on that connection, clears Layer 3 observation window /
    /// old-epoch debt, and replies with `PathEpochAck { epoch, ok }`.
    PathEpoch { epoch: u32, path_id: u32 },
    /// Host -> viewer: confirms `PathEpoch { epoch, path_id }` was applied on the host.
    PathEpochAck { epoch: u32, ok: bool },
    Ping { t_us: u64 },
    Pong { t_us: u64 },
    /// Host -> viewer, sent before the first frame and whenever the stream changes.
    Info { width: u16, height: u16, encoder: String, streaming: Streaming },
    Stats(HostStats),
    /// Viewer -> host: move the cursor here and report where it ended up.
    Probe { x: u16, y: u16 },
    ProbeReply { x: u16, y: u16 },
    /// Viewer -> host: press Ctrl+Alt+Del (service mode only).
    SendSas,
    /// Host -> viewer: the input desktop the host now shows ("Default", or
    /// "Winlogon" for the UAC prompt, lock, login and Ctrl+Alt+Del screens).
    Desktop { name: String },
    /// Host -> viewer: a new cursor image, shown from now on and kept under `id`.
    CursorShape { id: u32, image: CursorImage },
    /// Host -> viewer: show the image sent earlier under `id`.
    CursorUse { id: u32 },
    CursorHidden,
    /// Host -> viewer: semantic cursor kind (`0` other/custom, `1` interactive/hand/resize, `2` text/ibeam, `3` standard arrow).
    CursorMeta { kind: u8 },
    /// Host -> viewer: host physical cursor moved locally on the streamed display (`0..=65535`).
    CursorPos { visible: bool, x: u16, y: u16 },
    /// Host -> viewer: host detected a foreground pointer-locked/confined hidden cursor
    /// on the streamed display (`true` enter relative mouse, `false` exit).
    RelativeMouse { active: bool },
    /// Either way: the sender's clipboard changed (its copy `seq`, made after
    /// hearing of the receiver's copy `seen`); the data follows on its own stream.
    ClipOffer { seq: u32, seen: u32, format: u8, bytes: u32 },
    /// On the meet ALPN, from the one who connected: who I am, where I am
    /// reachable (my home relay), the token of the other side's connection
    /// code if I am redeeming one, a change to its place in my device
    /// list (`meet::EVENT_*`), what I am (`PLATFORM_*`), and optional hardware
    /// form factor, version and unverified direct WAN candidates (optional trailer).
    MeetHi { name: String, home: String, token: Option<[u8; 8]>, event: u8, platform: u8, form: u8, version: String, direct_wan_candidates: Vec<SocketAddr> },
    /// The answer: the other side knows me, where I stand in its device
    /// list (`meet::EVENT_*`, as in a hello), what it is (`PLATFORM_*`), and
    /// the same optional form, version and direct WAN candidates as a hello.
    MeetWelcome { name: String, home: String, event: u8, platform: u8, form: u8, version: String, direct_wan_candidates: Vec<SocketAddr> },
    /// The answer: it does not (`meet::REFUSE_*`).
    MeetRefuse { reason: u8 },
    /// On the meet ALPN, from an `auto_accept`-authorized controller: remote
    /// management request (`ADMIN_*`) with UTF-8 payload.
    AdminReq { kind: u8, payload: String },
    /// Answer to `AdminReq`.
    AdminResp { ok: bool, payload: String },
    /// On the meet ALPN: a controlled host enrolling itself with a controller's
    /// reusable batch enrollment code (`rcb1…`). The controller replies with
    /// `MeetWelcome` or `MeetRefuse` (`REFUSE_BATCH_*`).
    BatchEnroll { name: String, home: String, token: [u8; 16], platform: u8, form: u8, version: String },
    /// Host -> viewer, on connect and whenever the displays or the streamed one
    /// change: all displays, left to right, and the index of the streamed one.
    Monitors { list: Vec<MonitorDesc>, current: u8 },
    /// Viewer -> host: stream display `index` of the latest list.
    SelectMonitor { index: u8 },
    /// Host -> viewer: visible top-level application windows on the host desktop.
    Windows { list: Vec<WindowDesc> },
    /// Viewer -> host: stream only window `hwnd`, restored and focused (0 = the whole display again).
    FocusWindow { hwnd: u64 },
    /// Host -> viewer: real Windows process/window icon as PNG bytes, keyed by `app_key`.
    AppIcon { app_key: String, png: Vec<u8> },
    /// Host -> viewer: real live thumbnail screenshot of `hwnd` as PNG bytes.
    WindowThumb { hwnd: u64, png: Vec<u8> },
    /// Controller -> host: create a remote virtual display and switch to it.
    VirtualDisplayCreate { width: u16, height: u16, hz: u16, dpi_percent: u16, auto: bool },
    /// Controller -> host: close the virtual display with `id`.
    VirtualDisplayClose { id: String },
    /// Controller -> host: silently install the SudoVDA virtual display driver.
    VirtualDisplayDriverInstall,
    /// Host -> controller: SudoVDA driver state (`VDRIVER_*`) and error reason if failed.
    VirtualDisplayDriverStatus { status: u8, error: String },
    /// Host -> controller: user-visible error from virtual display creation/removal.
    VirtualDisplayError { message: String },
    /// Viewer -> host: per-monitor Windows scale. Zero restores the physical screen baseline.
    SetMonitorDpi { monitor_id: String, dpi_percent: u16 },
    VdisplayMemory(VdisplayMemoryEvent),
    /// Host -> viewer: why there is no picture now, or what did not work
    /// (`HINT_*`); `HINT_NONE` when the picture is back.
    Hint { what: u8 },
    /// Viewer -> host: audio capture/mute preference.
    Audio(AudioCfg),
    /// Viewer -> host: monotonic millisecond timestamp prefixed before a batch
    /// of input events so the host can discard stale buffered inputs (>2 s late).
    /// Older hosts ignore unknown message tags cleanly.
    InputTick { ms: u32 },
    /// Viewer -> host: lightweight capture FPS throttle (`0` = full chosen fps,
    /// `>0` = cap pacing to this fps without rebuilding the encoder, e.g. 5 fps
    /// while the viewer window is minimized). Older hosts ignore unknown tags.
    Throttle { fps: u8 },
    /// Viewer -> host: on-demand window list / thumbnail capture mode (`WIN_WATCH_*`).
    /// Older hosts ignore unknown tags cleanly.
    WatchWindows { mode: u8 },
    /// Host -> viewer: current host speaker volume (`0..=100`) and mute flag.
    /// Older viewers ignore unknown tags cleanly.
    HostAudioState { volume: u8, muted: bool },
    /// Viewer -> host: move top-level window `hwnd` onto display `monitor` and bring it to front.
    MoveWindowToMonitor { hwnd: u64, monitor: u8 },
    /// Viewer -> host: request privacy; the host enforces permission and chooses the available mode.
    SetPrivacyScreen { on: bool, prefer_physical: bool },
    /// Host -> viewer: current privacy screen active state, optional error or mode notice, and whether this peer is allowed to toggle it.
    PrivacyScreenState { on: bool, error: String, allowed: bool, physical: bool },
    /// Viewer -> host: whether to automatically lock the host workstation when this session disconnects (auto-accept devices only).
    SetLockOnDisconnect { on: bool },
    /// Viewer -> host: canonical XInput gamepad state snapshot (14-byte payload).
    GamepadState(GamepadState),
    /// Host -> viewer: dual-motor vibration feedback (`0..=255`).
    GamepadRumble { slot: u8, large_motor: u8, small_motor: u8 },
    /// Viewer -> host: silently install the ViGEmBus virtual gamepad driver.
    GamepadDriverInstall,
    /// Host -> viewer: ViGEmBus driver state (`GDRIVER_*`) and error reason if failed.
    GamepadDriverStatus { status: u8, error: String },
    /// Viewer -> host: unlock a locked Windows workstation using a controller-stored PIN or password.
    Unlock { secret: String, is_pin: bool, auto: bool },
    /// Host -> viewer: current lock screen state and whether remote unlock is allowed for this session.
    LockState { locked: bool, can_unlock: bool },
    /// Host -> viewer: outcome of a remote unlock request (`UNLOCK_*`).
    UnlockResult { ok: bool, reason: u8 },
    /// Viewer -> host: in-band codec preference/fallback switch without tearing down the QUIC session.
    /// `epoch` is monotonic per viewer session so out-of-order/stale requests can be ignored.
    SetCodec { hevc: bool, yuv444: bool, epoch: u32 },
}

pub const UNLOCK_OK: u8 = 0;
pub const UNLOCK_NOT_LOCKED: u8 = 1;
pub const UNLOCK_DISABLED: u8 = 2;
pub const UNLOCK_RATE_LIMITED: u8 = 3;
pub const UNLOCK_CURTAIN_TIMEOUT: u8 = 4;
pub const UNLOCK_STILL_LOCKED: u8 = 5;
pub const UNLOCK_INVALID: u8 = 6;

/// `Msg::Throttle` value: the viewer is in the background (a phone app left
/// the screen). No video, no audio, no probing until a `Throttle` with any
/// other value; the picture then starts with a key frame.
pub const THROTTLE_AWAY: u8 = 255;

pub const HINT_NONE: u8 = 0;
/// No display to capture (a laptop with its lid closed and no screen attached).
pub const HINT_NO_DISPLAY: u8 = 1;
/// No service: a UAC prompt is up, which only the host's user can answer.
pub const HINT_UAC: u8 = 2;
/// No service: the host is locked (or at another secure screen).
pub const HINT_LOCKED: u8 = 3;
/// An active Windows Remote Desktop (RDP) session owns the desktop;
/// disconnect RDP on the host to resume remote control.
pub const HINT_RDP: u8 = 4;
/// A Mac host may not record its screen yet: its user has to allow Remote
/// Control in System Settings › Privacy & Security › Screen Recording (then
/// reopen it). Older viewers show their generic "no picture" text.
pub const HINT_MAC_PERMISSION: u8 = 5;
/// No service / non-elevated Windows host: the foreground window is elevated
/// (High IL / SYSTEM), so Windows UIPI blocks input while the picture still
/// streams normally.
pub const HINT_ELEVATED: u8 = 6;
/// No service: Ctrl+Alt+Del cannot be sent.
pub const HINT_NO_SAS: u8 = 10;

pub const VDISP_KIND_NONE: u8 = 0;
pub const VDISP_KIND_PERSISTENT: u8 = 1;
pub const VDISP_KIND_TEMP: u8 = 2;
pub const VDISP_KIND_AUTO: u8 = 3;

pub const VDRIVER_NOT_INSTALLED: u8 = 0;
pub const VDRIVER_INSTALLING: u8 = 1;
pub const VDRIVER_INSTALLED: u8 = 2;
pub const VDRIVER_FAILED: u8 = 3;

pub const GDRIVER_NOT_INSTALLED: u8 = 0;
pub const GDRIVER_INSTALLING: u8 = 1;
pub const GDRIVER_INSTALLED: u8 = 2;
pub const GDRIVER_FAILED: u8 = 3;

/// Standard XInput button bitmask flags (matches Windows XInput & ViGEmBus `XButtons` 1:1).
pub const GP_DPAD_UP: u16 = 0x0001;
pub const GP_DPAD_DOWN: u16 = 0x0002;
pub const GP_DPAD_LEFT: u16 = 0x0004;
pub const GP_DPAD_RIGHT: u16 = 0x0008;
pub const GP_START: u16 = 0x0010;
pub const GP_BACK: u16 = 0x0020;
pub const GP_LTHUMB: u16 = 0x0040;
pub const GP_RTHUMB: u16 = 0x0080;
pub const GP_LB: u16 = 0x0100;
pub const GP_RB: u16 = 0x0200;
pub const GP_GUIDE: u16 = 0x0400;
pub const GP_A: u16 = 0x1000;
pub const GP_B: u16 = 0x2000;
pub const GP_X: u16 = 0x4000;
pub const GP_Y: u16 = 0x8000;

/// Maximum concurrent virtual XInput gamepad slots (`0..=3`).
pub const MAX_GAMEPAD_SLOTS: usize = 4;

/// Canonical XInput gamepad state snapshot (14 bytes on wire, big-endian).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GamepadState {
    /// Player slot `0..=3`.
    pub slot: u8,
    /// 4-bit mask of active slots (`1 << slot`). Host reconciles plug-in/unplug against this mask.
    pub active_mask: u8,
    /// Standard XInput button bitmask (`GP_*`).
    pub buttons: u16,
    /// Left trigger `0..=255`.
    pub lt: u8,
    /// Right trigger `0..=255`.
    pub rt: u8,
    /// Left stick X `-32768..=32767` (right positive).
    pub lx: i16,
    /// Left stick Y `-32768..=32767` (up positive, matching XInput).
    pub ly: i16,
    /// Right stick X `-32768..=32767` (right positive).
    pub rx: i16,
    /// Right stick Y `-32768..=32767` (up positive, matching XInput).
    pub ry: i16,
}

struct W<'a>(&'a mut Vec<u8>);

impl W<'_> {
    fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    /// `u8 length` + UTF-8, cut at 200 bytes on a character boundary.
    fn str(&mut self, v: &str) -> &mut Self {
        let mut n = v.len().min(200);
        while !v.is_char_boundary(n) {
            n -= 1;
        }
        self.u8(n as u8);
        self.0.extend_from_slice(&v.as_bytes()[..n]);
        self
    }
    /// `u16 length` + UTF-8, for longer text (codes).
    fn long_str(&mut self, v: &str) -> &mut Self {
        let mut n = v.len().min(u16::MAX as usize);
        while !v.is_char_boundary(n) {
            n -= 1;
        }
        self.u16(n as u16);
        self.0.extend_from_slice(&v.as_bytes()[..n]);
        self
    }
}

/// A computer.
pub const PLATFORM_PC: u8 = 0;
/// An Android device (phone or tablet).
pub const PLATFORM_ANDROID: u8 = 1;
// Explicit OS in the existing meet platform byte; a generic PC does not imply Windows.
pub const PLATFORM_WINDOWS: u8 = 2;
pub const PLATFORM_MACOS: u8 = 3;
pub const PLATFORM_LINUX: u8 = 4;

/// Hardware form factor (`MeetHi` / `MeetWelcome` optional trailing byte and
/// `RCD1` LAN discovery optional trailing byte).
pub const FORM_UNKNOWN: u8 = 0;
pub const FORM_DESKTOP: u8 = 1;
pub const FORM_LAPTOP: u8 = 2;
pub const FORM_PHONE: u8 = 3;
pub const FORM_TABLET: u8 = 4;

/// Remote management requests sent on the meet ALPN (`Msg::AdminReq`).
pub const ADMIN_GET_CONFIG: u8 = 1;
pub const ADMIN_SET_CONFIG: u8 = 2;
pub const ADMIN_TRIGGER_UPDATE: u8 = 3;
pub const ADMIN_CHECK_UPDATE: u8 = 4;

/// True when the peer is a mobile device (Android phone or tablet).
pub fn is_mobile(platform: u8, form: u8) -> bool {
    platform == PLATFORM_ANDROID || matches!(form, FORM_PHONE | FORM_TABLET)
}

/// Normalizes a raw `form` byte; unknown/future values fall back to `FORM_PHONE`
/// for Android and `FORM_UNKNOWN` for PCs.
pub fn normalize_form(platform: u8, form: u8) -> u8 {
    match form {
        FORM_DESKTOP | FORM_LAPTOP | FORM_PHONE | FORM_TABLET => form,
        _ if platform == PLATFORM_ANDROID => FORM_PHONE,
        _ => FORM_UNKNOWN,
    }
}

pub fn form_word(form: u8) -> &'static str {
    match form {
        FORM_DESKTOP => "desktop",
        FORM_LAPTOP => "laptop",
        FORM_PHONE => "phone",
        FORM_TABLET => "tablet",
        _ => "",
    }
}

pub fn form_from_word(w: &str) -> u8 {
    match w.trim() {
        "desktop" => FORM_DESKTOP,
        "laptop" => FORM_LAPTOP,
        "phone" => FORM_PHONE,
        "tablet" => FORM_TABLET,
        _ => FORM_UNKNOWN,
    }
}

/// Older decoders stop after version. When writing a trailer, explicitly
/// emit both preceding fields even if they are unknown or empty.
fn write_meet_tail(w: &mut W<'_>, form: u8, version: &str, candidates: &[SocketAddr]) {
    if form != FORM_UNKNOWN || !version.is_empty() || !candidates.is_empty() {
        w.u8(form);
    }
    if !version.is_empty() || !candidates.is_empty() {
        w.str(version);
    }
    if candidates.is_empty() {
        return;
    }
    let n = candidates.len().min(MAX_MEET_WAN_CANDIDATES);
    w.0.extend_from_slice(MEET_WAN_V1);
    w.u8(n as u8);
    for addr in &candidates[..n] {
        match addr.ip() {
            IpAddr::V4(ip) => w.u8(4).0.extend_from_slice(&ip.octets()),
            IpAddr::V6(ip) => w.u8(6).0.extend_from_slice(&ip.octets()),
        }
        w.u16(addr.port());
    }
}

fn read_meet_tail(r: &mut R<'_>) -> (String, Vec<SocketAddr>) {
    let Ok(version) = r.str() else { return (String::new(), Vec::new()) };
    let hints = r.0.strip_prefix(MEET_WAN_V1).and_then(read_meet_wan_v1).unwrap_or_default();
    (version, hints)
}

// Ignore unknown/malformed optional trailers, not an otherwise valid Meet.
// These are only hints: callers still decide whether and where to try them.
fn read_meet_wan_v1(bytes: &[u8]) -> Option<Vec<SocketAddr>> {
    let mut r = R(bytes);
    let n = usize::from(r.u8().ok()?);
    if n > MAX_MEET_WAN_CANDIDATES {
        return None;
    }
    let mut addrs = Vec::with_capacity(n);
    for _ in 0..n {
        let ip = match r.u8().ok()? {
            4 => IpAddr::from(r.take::<4>().ok()?),
            6 => IpAddr::from(r.take::<16>().ok()?),
            _ => return None,
        };
        addrs.push(SocketAddr::new(ip, r.u16().ok()?));
    }
    r.0.is_empty().then_some(addrs)
}

struct R<'a>(&'a [u8]);

impl R<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        if self.0.len() < N {
            bail!("message too short");
        }
        let (a, b) = self.0.split_at(N);
        self.0 = b;
        Ok(a.try_into().expect("split at N"))
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take()?))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take()?))
    }
    /// A u32 length, then that many bytes.
    fn bytes(&mut self) -> Result<Vec<u8>> {
        let n = self.u32()? as usize;
        if self.0.len() < n {
            bail!("message too short");
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a.to_vec())
    }
    fn str(&mut self) -> Result<String> {
        let n = self.u8()? as usize;
        self.text(n)
    }
    fn long_str(&mut self) -> Result<String> {
        let n = self.u16()? as usize;
        self.text(n)
    }
    fn text(&mut self, n: usize) -> Result<String> {
        if self.0.len() < n {
            bail!("message too short");
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(String::from_utf8_lossy(a).into_owned())
    }
}

impl Msg {
    fn tag(&self) -> u8 {
        match self {
            Msg::Hello { .. } | Msg::HelloWithVdisplayMemory { .. } => 1,
            Msg::PrivateHello { .. } => 89,
            Msg::MouseMove { .. } => 2,
            Msg::MouseButton { .. } => 3,
            Msg::Wheel { .. } => 4,
            Msg::Key { .. } => 5,
            Msg::LockKeysReady => 46,
            Msg::LockKeys { .. } => 47,
            Msg::TouchFrame(_) => 48,
            Msg::ReleaseAll => 6,
            Msg::NeedKey { .. } => 7,
            Msg::KeyReady { .. } => 103,
            Msg::PathEpoch { .. } => 104,
            Msg::PathEpochAck { .. } => 105,
            Msg::Ping { .. } => 8,
            Msg::Pong { .. } => 9,
            Msg::Info { .. } => 10,
            Msg::Stats(_) => 11,
            Msg::Probe { .. } => 12,
            Msg::ProbeReply { .. } => 13,
            Msg::Waiting => 14,
            Msg::Paused { .. } => 15,
            Msg::SendSas => 50,
            Msg::Desktop { .. } => 51,
            Msg::CursorShape { .. } => 30,
            Msg::CursorUse { .. } => 31,
            Msg::CursorHidden => 32,
            Msg::CursorMeta { .. } => 33,
            Msg::CursorPos { .. } => 34,
            Msg::RelativeMouse { .. } => 35,
            Msg::TextInput { .. } => 40,
            Msg::Pen { .. } => 44,
            Msg::MouseDelta { .. } => 45,
            Msg::ClipOffer { .. } => 20,
            Msg::MeetHi { .. } => 60,
            Msg::MeetWelcome { .. } => 61,
            Msg::MeetRefuse { .. } => 62,
            Msg::AdminReq { .. } => 63,
            Msg::AdminResp { .. } => 64,
            Msg::BatchEnroll { .. } => 65,
            Msg::Monitors { .. } => 70,
            Msg::SelectMonitor { .. } => 71,
            Msg::Windows { .. } => 72,
            Msg::FocusWindow { .. } => 73,
            Msg::AppIcon { .. } => 74,
            Msg::WindowThumb { .. } => 75,
            Msg::VirtualDisplayCreate { .. } => 76,
            Msg::VirtualDisplayClose { .. } => 77,
            Msg::VirtualDisplayDriverInstall => 78,
            Msg::VirtualDisplayDriverStatus { .. } => 79,
            Msg::Hint { .. } => 16,
            Msg::Quality(_) => 17,
            Msg::InputTick { .. } => 18,
            Msg::Throttle { .. } => 19,
            Msg::Audio(_) => 80,
            Msg::VirtualDisplayError { .. } => 81,
            Msg::VdisplayMemory(_) => 94,
            Msg::SetMonitorDpi { .. } => 95,
            Msg::WatchWindows { .. } => 82,
            Msg::HostAudioState { .. } => 83,
            Msg::MoveWindowToMonitor { .. } => 84,
            Msg::SetPrivacyScreen { .. } => 85,
            Msg::PrivacyScreenState { .. } => 86,
            Msg::SetLockOnDisconnect { .. } => 87,
            Msg::GamepadState(_) => 90,
            Msg::GamepadRumble { .. } => 91,
            Msg::GamepadDriverInstall => 92,
            Msg::GamepadDriverStatus { .. } => 93,
            Msg::Unlock { .. } => 96,
            Msg::LockState { .. } => 97,
            Msg::UnlockResult { .. } => 98,
            Msg::SetCodec { .. } => 99,
            Msg::ImeTapUp { .. } => 100,
            Msg::ImeTarget { .. } => 101,
            Msg::ImeProbe { .. } => 102,
        }
    }

    /// The full framed message, length prefix included.
    pub fn encode(&self) -> Vec<u8> {
        let mut frame = Vec::with_capacity(5);
        self.encode_at_end(&mut frame);
        frame
    }

    /// Appends one complete frame directly into `dst` without a temporary Vec.
    pub fn append_encoded(&self, dst: &mut Vec<u8>) {
        let reserve = match self {
            Msg::MouseMove { .. } | Msg::MouseDelta { .. } | Msg::InputTick { .. } | Msg::ImeTapUp { .. } => 9,
            Msg::ImeTarget { .. } | Msg::ImeProbe { .. } => 13,
            Msg::Key { .. } | Msg::Wheel { .. } => 8,
            Msg::MouseButton { .. } => 7,
            Msg::Pen { .. } => 15,
            Msg::GamepadState(_) => 20,
            Msg::TouchFrame(frame) => 6 + frame.0.len() * 6,
            _ => 5,
        };
        dst.reserve(reserve);
        self.encode_at_end(dst);
    }

    fn encode_at_end(&self, dst: &mut Vec<u8>) {
        let start = dst.len();
        let mut w = W(dst);
        w.0.extend_from_slice(&[0, 0, 0, 0, self.tag()]);
        match self {
            Msg::Hello { caps, proof, quality, vdisplay } | Msg::HelloWithVdisplayMemory { caps, proof, quality, vdisplay, .. }
            | Msg::PrivateHello { caps, proof, quality, vdisplay, .. } => {
                if let Msg::PrivateHello { grant, .. } = self { w.str(grant); }
                w.u8(*caps).long_str(proof);
                quality.write(&mut w);
                vdisplay.write(&mut w, match self {
                    Msg::HelloWithVdisplayMemory { restore_vdisplays, .. } => restore_vdisplays,
                    _ => &[],
                });
            }
            Msg::Quality(q) => q.write(&mut w),
            Msg::Waiting | Msg::LockKeysReady => {}
            Msg::LockKeys { mask } => { w.u8(*mask); }
            Msg::Paused { on } => {
                w.u8(*on as u8);
            }
            Msg::MouseMove { x, y } | Msg::Probe { x, y } | Msg::ProbeReply { x, y } => {
                w.u16(*x).u16(*y);
            }
            Msg::ImeTapUp { seq } | Msg::ImeTarget { seq, .. } | Msg::ImeProbe { seq, .. } => {
                assert_ne!(*seq, 0, "zero IME sequence is reserved for local reset");
                w.u32(*seq);
                match self {
                    Msg::ImeTarget { field, .. } => { w.u32(*field); }
                    Msg::ImeProbe { x, y, .. } => { w.u16(*x).u16(*y); }
                    _ => {}
                }
            }
            Msg::MouseButton { button, down } => {
                w.u8(*button).u8(*down as u8);
            }
            Msg::Wheel { delta, horizontal } => {
                w.u16(*delta as u16).u8(*horizontal as u8);
            }
            Msg::Key { scan, down } => {
                w.u16(*scan).u8(*down as u8);
            }
            Msg::TextInput { text } => {
                w.long_str(text);
            }
            Msg::TouchFrame(frame) => {
                w.u8(frame.0.len() as u8);
                for c in frame.contacts() {
                    w.u8(c.id).u8(c.phase as u8).u16(c.x).u16(c.y);
                }
            }
            Msg::Pen { phase, x, y, pressure, tilt_x, tilt_y, flags } => {
                w.u8(*phase)
                    .u16(*x)
                    .u16(*y)
                    .u16(*pressure)
                    .u8(*tilt_x as u8)
                    .u8(*tilt_y as u8)
                    .u8(*flags);
            }
            Msg::MouseDelta { dx, dy } => {
                w.u16(*dx as u16).u16(*dy as u16);
            }
            Msg::CursorMeta { kind } => {
                w.u8(*kind);
            }
            Msg::CursorPos { visible, x, y } => {
                w.u8(*visible as u8).u16(*x).u16(*y);
            }
            Msg::RelativeMouse { active } => {
                w.u8(*active as u8);
            }
            Msg::NeedKey { epoch } => { w.u32(*epoch); }
            Msg::KeyReady { epoch, frame } => { w.u32(*epoch).u32(*frame); }
            Msg::PathEpoch { epoch, path_id } => { w.u32(*epoch).u32(*path_id); }
            Msg::PathEpochAck { epoch, ok } => { w.u32(*epoch).u8(*ok as u8); }
            Msg::ReleaseAll
            | Msg::SendSas
            | Msg::CursorHidden
            | Msg::VirtualDisplayDriverInstall
            | Msg::GamepadDriverInstall => {}
            Msg::Ping { t_us } | Msg::Pong { t_us } => {
                w.u64(*t_us);
            }
            Msg::Info { width, height, encoder, streaming: s } => {
                w.u16(*width).u16(*height).str(encoder);
                let format = s.can444 as u8 | (s.yuv444 as u8) << 1;
                let detached = if s.detached_display_supported { INFO_DETACHED_DISPLAY_SUPPORTED } else { 0 };
                let switch = if s.private_primary_switch { INFO_PRIVATE_PRIMARY_SWITCH } else { 0 };
                let touch = if s.multi_touch_supported { INFO_MULTI_TOUCH_SUPPORTED } else { 0 };
                let mac = if s.host_mac { INFO_HOST_MAC } else { 0 };
                w.u8(s.fps).u32(s.max_kbps).u8(format | detached | switch | touch | mac);
            }
            Msg::Desktop { name } => {
                w.str(name);
            }
            Msg::MeetHi { name, home, token, event, platform, form, version, direct_wan_candidates } => {
                w.str(name).long_str(home).u8(*event).u8(token.is_some() as u8);
                if let Some(t) = token {
                    w.0.extend_from_slice(t);
                }
                w.u8(*platform);
                write_meet_tail(&mut w, *form, version, direct_wan_candidates);
            }
            Msg::MeetWelcome { name, home, event, platform, form, version, direct_wan_candidates } => {
                w.str(name).long_str(home).u8(*event).u8(*platform);
                write_meet_tail(&mut w, *form, version, direct_wan_candidates);
            }
            Msg::MeetRefuse { reason } => {
                w.u8(*reason);
            }
            Msg::AdminReq { kind, payload } => {
                w.u8(*kind).long_str(payload);
            }
            Msg::AdminResp { ok, payload } => {
                w.u8(*ok as u8).long_str(payload);
            }
            Msg::BatchEnroll { name, home, token, platform, form, version } => {
                w.str(name).long_str(home);
                w.0.extend_from_slice(token);
                w.u8(*platform).u8(*form).str(version);
            }
            Msg::Stats(s) => {
                w.u16(s.fps).u32(s.kbps).u16(s.skipped_pm);
                w.u32(s.frame_rtt_p50_us).u32(s.frame_rtt_p95_us).u32(s.host_p50_us).u32(s.host_p95_us);
                w.u32(s.encode_p50_us).u32(s.encode_p95_us);
                w.u8(s.path).u32(s.path_rtt_us).u32(s.rate_kbps).u16(s.size_p50_pct).u16(s.size_max_pct);
            }
            Msg::CursorShape { id, image: i } => {
                w.u32(*id).u16(i.width).u16(i.height).u16(i.hot_x).u16(i.hot_y);
                w.u32(i.mask.len() as u32).0.extend_from_slice(&i.mask);
                w.u32(i.color.len() as u32).0.extend_from_slice(&i.color);
                let (dw, dh) = i.display_size();
                w.u16(dw).u16(dh);
            }
            Msg::CursorUse { id } => {
                w.u32(*id);
            }
            Msg::ClipOffer { seq, seen, format, bytes } => {
                w.u32(*seq).u32(*seen).u8(*format).u32(*bytes);
            }
            Msg::Monitors { list, current } => {
                let list = &list[..list.len().min(255)];
                w.u8(*current).u8(list.len() as u8);
                for m in list {
                    w.u32(m.x as u32).u32(m.y as u32).u32(m.width).u32(m.height);
                    w.u8(m.primary as u8)
                        .u16(m.rotation)
                        .str(&m.name)
                        .str(&m.id)
                        .u16(m.hz)
                        .u8(m.is_virtual as u8)
                        .u8(m.kind)
                        .u8(m.slot)
                        .u16(m.dpi_percent)
                        .u16(m.dpi_min_percent)
                        .u16(m.dpi_max_percent)
                        .u8(m.protected as u8)
                        .u8(m.is_privacy_auto as u8);
                }
            }
            Msg::SelectMonitor { index } | Msg::Hint { what: index } => {
                w.u8(*index);
            }
            Msg::Windows { list } => {
                let list = &list[..list.len().min(64)];
                w.u8(list.len() as u8);
                for win in list {
                    w.u64(win.hwnd)
                        .str(&win.app_key)
                        .str(&win.app_name)
                        .str(&win.title)
                        .u8(win.monitor)
                        .u8(win.minimized as u8)
                        .u16(win.rx)
                        .u16(win.ry)
                        .u16(win.rw)
                        .u16(win.rh);
                }
            }
            Msg::FocusWindow { hwnd } => {
                w.u64(*hwnd);
            }
            Msg::AppIcon { app_key, png } => {
                w.str(app_key).u32(png.len() as u32).0.extend_from_slice(png);
            }
            Msg::WindowThumb { hwnd, png } => {
                w.u64(*hwnd).u32(png.len() as u32).0.extend_from_slice(png);
            }
            Msg::VirtualDisplayCreate { width, height, hz, dpi_percent, auto } => {
                w.u16(*width).u16(*height).u16(*hz).u16(*dpi_percent).u8(*auto as u8);
            }
            Msg::VirtualDisplayClose { id } => {
                w.str(id);
            }
            Msg::VirtualDisplayDriverStatus { status, error } => {
                w.u8(*status).long_str(error);
            }
            Msg::SetMonitorDpi { monitor_id, dpi_percent } => {
                w.str(monitor_id).u16(*dpi_percent);
            }
            Msg::VirtualDisplayError { message } => {
                w.long_str(message);
            }
            Msg::VdisplayMemory(event) => match event {
                VdisplayMemoryEvent::Snapshot(entries) => {
                    w.u8(0).u8(entries.len().min(MAX_REMEMBERED_VDISPLAYS) as u8);
                    for e in entries.iter().take(MAX_REMEMBERED_VDISPLAYS) {
                        w.u8(e.saved_index.unwrap_or(u8::MAX)).str(&e.id);
                        e.spec.write(&mut w);
                    }
                }
                VdisplayMemoryEvent::Created { id, spec } => { w.u8(1).str(id); spec.write(&mut w); }
                VdisplayMemoryEvent::Closed { id } => { w.u8(2).str(id); }
            },
            Msg::Audio(c) => {
                let host_vol = if c.host_volume <= 100 { c.host_volume } else { HOST_VOL_UNCHANGED };
                w.u8(c.enabled as u8)
                    .u8(c.channels.clamp(1, 2))
                    .u8(c.lossless as u8)
                    .u32(c.max_rate_hz)
                    .u8(host_vol);
            }
            Msg::InputTick { ms } => {
                w.u32(*ms);
            }
            Msg::Throttle { fps } => {
                w.u8(*fps);
            }
            Msg::WatchWindows { mode } => {
                w.u8(*mode);
            }
            Msg::HostAudioState { volume, muted } => {
                w.u8((*volume).min(100)).u8(*muted as u8);
            }
            Msg::MoveWindowToMonitor { hwnd, monitor } => {
                w.u64(*hwnd).u8(*monitor);
            }
            Msg::SetPrivacyScreen { on, prefer_physical } => {
                w.u8(*on as u8).u8(*prefer_physical as u8);
            }
            Msg::PrivacyScreenState { on, error, allowed, physical } => {
                w.u8(*on as u8).long_str(error).u8(*allowed as u8).u8(*physical as u8);
            }
            Msg::SetLockOnDisconnect { on } => {
                w.u8(*on as u8);
            }
            Msg::GamepadState(g) => {
                w.u8(g.slot.min((MAX_GAMEPAD_SLOTS - 1) as u8))
                    .u8(g.active_mask & 0x0F)
                    .u16(g.buttons)
                    .u8(g.lt)
                    .u8(g.rt)
                    .u16(g.lx as u16)
                    .u16(g.ly as u16)
                    .u16(g.rx as u16)
                    .u16(g.ry as u16);
            }
            Msg::GamepadRumble { slot, large_motor, small_motor } => {
                w.u8((*slot).min((MAX_GAMEPAD_SLOTS - 1) as u8))
                    .u8(*large_motor)
                    .u8(*small_motor);
            }
            Msg::GamepadDriverStatus { status, error } => {
                w.u8(*status).long_str(error);
            }
            Msg::Unlock { secret, is_pin, auto } => {
                w.str(secret).u8(*is_pin as u8).u8(*auto as u8);
            }
            Msg::LockState { locked, can_unlock } => {
                w.u8(*locked as u8).u8(*can_unlock as u8);
            }
            Msg::UnlockResult { ok, reason } => {
                w.u8(*ok as u8).u8(*reason);
            }
            Msg::SetCodec { hevc, yuv444, epoch } => {
                w.u8(*hevc as u8).u8(*yuv444 as u8).u32(*epoch);
            }
        }
        let len = (w.0.len() - start - 4) as u32;
        w.0[start..start + 4].copy_from_slice(&len.to_be_bytes());
    }

    /// Parses one message without its length prefix (type byte first).
    pub fn decode(b: &[u8]) -> Result<Msg> {
        let (&tag, body) = b.split_first().ok_or_else(|| anyhow::anyhow!("empty message"))?;
        let mut r = R(body);
        Ok(match tag {
            1 => {
                let caps = r.u8()?;
                let proof = r.long_str()?;
                let quality = Quality::read(&mut r)?;
                let vdisplay = VdisplayHello::read(&mut r)?;
                if caps & CAN_VDISPLAY_MEMORY != 0 || !r.0.is_empty() {
                    let count = if r.0.is_empty() { 0 } else { r.u8()? as usize };
                    if count > MAX_REMEMBERED_VDISPLAYS { bail!("too many remembered virtual displays: {count}"); }
                    let restore_vdisplays = (0..count).map(|_| VdisplaySpec::read(&mut r)).collect::<Result<_>>()?;
                    Msg::HelloWithVdisplayMemory { caps, proof, quality, vdisplay, restore_vdisplays }
                } else {
                    Msg::Hello { caps, proof, quality, vdisplay }
                }
            }
            89 => Msg::PrivateHello { grant: r.str()?, caps: r.u8()?, proof: r.long_str()?,
                quality: Quality::read(&mut r)?, vdisplay: VdisplayHello::read(&mut r)? },
            17 => Msg::Quality(Quality::read(&mut r)?),
            18 => Msg::InputTick { ms: r.u32()? },
            19 => Msg::Throttle { fps: r.u8()? },
            2 => Msg::MouseMove { x: r.u16()?, y: r.u16()? },
            3 => Msg::MouseButton { button: r.u8()?, down: r.u8()? != 0 },
            4 => Msg::Wheel { delta: r.u16()? as i16, horizontal: r.u8()? != 0 },
            5 => Msg::Key { scan: r.u16()?, down: r.u8()? != 0 },
            48 => {
                let n = usize::from(r.u8()?);
                if n > MAX_TOUCH_CONTACTS || r.0.len() != n * 6 {
                    bail!("invalid touch frame length");
                }
                let mut contacts = Vec::with_capacity(n);
                for _ in 0..n {
                    contacts.push(TouchContact {
                        id: r.u8()?, phase: r.u8()?.try_into()?, x: r.u16()?, y: r.u16()?,
                    });
                }
                Msg::TouchFrame(TouchFrame::new(contacts)?)
            }
            46 => Msg::LockKeysReady,
            47 => Msg::LockKeys { mask: r.u8()? },
            6 => Msg::ReleaseAll,
            7 | 103 | 104 | 105 => {
                let epoch = r.u32()?;
                let msg = match tag {
                    7 => Msg::NeedKey { epoch },
                    103 => Msg::KeyReady { epoch, frame: r.u32()? },
                    104 => Msg::PathEpoch { epoch, path_id: r.u32()? },
                    _ => Msg::PathEpochAck { epoch, ok: r.u8()? != 0 },
                };
                if !r.0.is_empty() { bail!("trailing key/path epoch bytes"); }
                msg
            }
            8 => Msg::Ping { t_us: r.u64()? },
            9 => Msg::Pong { t_us: r.u64()? },
            10 => {
                let (width, height, encoder) = (r.u16()?, r.u16()?, r.str()?);
                let (fps, max_kbps, f) = (r.u8()?, r.u32()?, r.u8()?);
                Msg::Info { width, height, encoder, streaming: Streaming {
                    fps, max_kbps, can444: f & 1 != 0, yuv444: f & 2 != 0,
                    detached_display_supported: f & INFO_DETACHED_DISPLAY_SUPPORTED != 0,
                    private_primary_switch: f & INFO_PRIVATE_PRIMARY_SWITCH != 0,
                    multi_touch_supported: f & INFO_MULTI_TOUCH_SUPPORTED != 0,
                    host_mac: f & INFO_HOST_MAC != 0,
                } }
            }
            11 => Msg::Stats(HostStats {
                fps: r.u16()?,
                kbps: r.u32()?,
                skipped_pm: r.u16()?,
                frame_rtt_p50_us: r.u32()?,
                frame_rtt_p95_us: r.u32()?,
                host_p50_us: r.u32()?,
                host_p95_us: r.u32()?,
                encode_p50_us: r.u32()?,
                encode_p95_us: r.u32()?,
                path: r.u8()?,
                path_rtt_us: r.u32()?,
                rate_kbps: r.u32()?,
                size_p50_pct: r.u16()?,
                size_max_pct: r.u16()?,
            }),
            12 => Msg::Probe { x: r.u16()?, y: r.u16()? },
            13 => Msg::ProbeReply { x: r.u16()?, y: r.u16()? },
            14 => Msg::Waiting,
            15 => Msg::Paused { on: r.u8()? != 0 },
            50 => Msg::SendSas,
            51 => Msg::Desktop { name: r.str()? },
            30 => {
                let id = r.u32()?;
                let (width, height, hot_x, hot_y) = (r.u16()?, r.u16()?, r.u16()?, r.u16()?);
                let mask = r.bytes()?;
                let color = r.bytes()?;
                let (disp_w, disp_h) = (r.u16()?, r.u16()?);
                let image = CursorImage { width, height, hot_x, hot_y, disp_w, disp_h, color, mask };
                if !image.valid() {
                    bail!("bad cursor image {width}x{height}");
                }
                Msg::CursorShape { id, image }
            }
            31 => Msg::CursorUse { id: r.u32()? },
            32 => Msg::CursorHidden,
            33 => Msg::CursorMeta { kind: r.u8()? },
            34 => Msg::CursorPos { visible: r.u8()? != 0, x: r.u16()?, y: r.u16()? },
            35 => Msg::RelativeMouse { active: r.u8()? != 0 },
            40 => Msg::TextInput { text: r.long_str()? },
            44 => Msg::Pen {
                phase: r.u8()?,
                x: r.u16()?,
                y: r.u16()?,
                pressure: r.u16()?,
                tilt_x: r.u8()? as i8,
                tilt_y: r.u8()? as i8,
                flags: r.u8()?,
            },
            45 => Msg::MouseDelta { dx: r.u16()? as i16, dy: r.u16()? as i16 },
            20 => Msg::ClipOffer { seq: r.u32()?, seen: r.u32()?, format: r.u8()?, bytes: r.u32()? },
            60 => {
                let (name, home, event) = (r.str()?, r.long_str()?, r.u8()?);
                let token = if r.u8()? != 0 { Some(r.take()?) } else { None };
                let platform = r.u8()?;
                let form = r.u8().unwrap_or(FORM_UNKNOWN);
                let (version, direct_wan_candidates) = read_meet_tail(&mut r);
                Msg::MeetHi { name, home, token, event, platform, form, version, direct_wan_candidates }
            }
            61 => {
                let (name, home, event, platform) = (r.str()?, r.long_str()?, r.u8()?, r.u8()?);
                let form = r.u8().unwrap_or(FORM_UNKNOWN);
                let (version, direct_wan_candidates) = read_meet_tail(&mut r);
                Msg::MeetWelcome { name, home, event, platform, form, version, direct_wan_candidates }
            }
            62 => Msg::MeetRefuse { reason: r.u8()? },
            63 => Msg::AdminReq { kind: r.u8()?, payload: r.long_str()? },
            64 => Msg::AdminResp { ok: r.u8()? != 0, payload: r.long_str()? },
            65 => {
                let name = r.str()?;
                let home = r.long_str()?;
                let token: [u8; 16] = r.take()?;
                let platform = r.u8()?;
                let form = r.u8()?;
                let version = r.str()?;
                Msg::BatchEnroll { name, home, token, platform, form, version }
            }
            70 => {
                let (current, n) = (r.u8()?, r.u8()?);
                let mut list = Vec::with_capacity(n as usize);
                for _ in 0..n {
                    let (x, y, width, height) = (r.u32()? as i32, r.u32()? as i32, r.u32()?, r.u32()?);
                    let (primary, rotation, name) = (r.u8()? != 0, r.u16()?, r.str()?);
                    let (id, hz, is_virtual, kind, slot) = (r.str()?, r.u16()?, r.u8()? != 0, r.u8()?, r.u8()?);
                    let (dpi_percent, dpi_min_percent, dpi_max_percent) = (r.u16()?, r.u16()?, r.u16()?);
                    let (protected, is_privacy_auto) = (r.u8()? != 0, r.u8()? != 0);
                    list.push(MonitorDesc { name, id, x, y, width, height, primary, rotation, hz, is_virtual, kind, slot,
                        dpi_percent, dpi_min_percent, dpi_max_percent, protected, is_privacy_auto });
                }
                Msg::Monitors { list, current }
            }
            71 => Msg::SelectMonitor { index: r.u8()? },
            72 => {
                let n = r.u8()? as usize;
                let mut list = Vec::with_capacity(n);
                for _ in 0..n {
                    let hwnd = r.u64()?;
                    let app_key = r.str()?;
                    let app_name = r.str()?;
                    let title = r.str()?;
                    let monitor = r.u8()?;
                    let minimized = r.u8()? != 0;
                    let rx = r.u16()?;
                    let ry = r.u16()?;
                    let rw = r.u16()?;
                    let rh = r.u16()?;
                    list.push(WindowDesc { hwnd, app_key, app_name, title, monitor, minimized, rx, ry, rw, rh });
                }
                Msg::Windows { list }
            }
            73 => Msg::FocusWindow { hwnd: r.u64()? },
            74 => Msg::AppIcon { app_key: r.str()?, png: r.bytes()? },
            75 => Msg::WindowThumb { hwnd: r.u64()?, png: r.bytes()? },
            76 => Msg::VirtualDisplayCreate {
                width: r.u16()?,
                height: r.u16()?,
                hz: r.u16()?,
                dpi_percent: r.u16()?,
                auto: r.u8()? != 0,
            },
            77 => Msg::VirtualDisplayClose { id: r.str()? },
            78 => Msg::VirtualDisplayDriverInstall,
            79 => Msg::VirtualDisplayDriverStatus { status: r.u8()?, error: r.long_str()? },
            16 => Msg::Hint { what: r.u8()? },
            80 => {
                let enabled = r.u8()? != 0;
                let channels = r.u8()?.clamp(1, 2);
                let lossless = r.u8()? != 0;
                let max_rate_hz = r.u32()?;
                let host_volume = match r.u8()? {
                    v if v <= 100 => v,
                    _ => HOST_VOL_UNCHANGED,
                };
                Msg::Audio(AudioCfg { enabled, channels, lossless, max_rate_hz, host_volume })
            }
            81 => Msg::VirtualDisplayError { message: r.long_str()? },
            95 => Msg::SetMonitorDpi { monitor_id: r.str()?, dpi_percent: r.u16()? },
            94 => Msg::VdisplayMemory(match r.u8()? {
                0 => {
                    let count = r.u8()? as usize;
                    if count > MAX_REMEMBERED_VDISPLAYS { bail!("too many owned virtual displays: {count}"); }
                    let mut entries = Vec::with_capacity(count);
                    for _ in 0..count {
                        let saved_index = match r.u8()? {
                            u8::MAX => None,
                            i if usize::from(i) < MAX_REMEMBERED_VDISPLAYS => Some(i),
                            i => bail!("invalid remembered display index: {i}"),
                        };
                        entries.push(VdisplayMemoryEntry { saved_index, id: r.str()?, spec: VdisplaySpec::read(&mut r)? });
                    }
                    VdisplayMemoryEvent::Snapshot(entries)
                }
                1 => VdisplayMemoryEvent::Created { id: r.str()?, spec: VdisplaySpec::read(&mut r)? },
                2 => VdisplayMemoryEvent::Closed { id: r.str()? },
                op => bail!("unknown virtual display memory event: {op}"),
            }),
            82 => Msg::WatchWindows { mode: r.u8()? },
            83 => Msg::HostAudioState { volume: r.u8()?.min(100), muted: r.u8()? != 0 },
            84 => Msg::MoveWindowToMonitor { hwnd: r.u64()?, monitor: r.u8()? },
            85 => match r.0 {
                [on @ 0..=1, prefer @ 0..=1] => Msg::SetPrivacyScreen { on: *on == 1, prefer_physical: *prefer == 1 },
                _ => bail!("invalid privacy request"),
            },
            86 => {
                let on = r.u8()? != 0;
                let error = r.long_str()?;
                let allowed = r.u8()? != 0;
                let physical = r.u8()? != 0;
                Msg::PrivacyScreenState { on, error, allowed, physical }
            }
            87 => Msg::SetLockOnDisconnect { on: r.u8()? != 0 },
            90 => Msg::GamepadState(GamepadState {
                slot: r.u8()?.min((MAX_GAMEPAD_SLOTS - 1) as u8),
                active_mask: r.u8()? & 0x0F,
                buttons: r.u16()?,
                lt: r.u8()?,
                rt: r.u8()?,
                lx: r.u16()? as i16,
                ly: r.u16()? as i16,
                rx: r.u16()? as i16,
                ry: r.u16()? as i16,
            }),
            91 => Msg::GamepadRumble {
                slot: r.u8()?.min((MAX_GAMEPAD_SLOTS - 1) as u8),
                large_motor: r.u8()?,
                small_motor: r.u8()?,
            },
            92 => Msg::GamepadDriverInstall,
            93 => Msg::GamepadDriverStatus { status: r.u8()?, error: r.long_str()? },
            96 => Msg::Unlock { secret: r.str()?, is_pin: r.u8()? != 0, auto: r.u8()? != 0 },
            97 => Msg::LockState { locked: r.u8()? != 0, can_unlock: r.u8()? != 0 },
            98 => Msg::UnlockResult { ok: r.u8()? != 0, reason: r.u8()? },
            99 => Msg::SetCodec {
                hevc: r.u8()? != 0,
                yuv444: r.u8()? != 0,
                epoch: r.u32()?,
            },
            100..=102 => {
                let seq = r.u32()?;
                if seq == 0 { bail!("zero IME sequence"); }
                let msg = match tag {
                    100 => Msg::ImeTapUp { seq },
                    101 => Msg::ImeTarget { seq, field: r.u32()? },
                    _ => Msg::ImeProbe { seq, x: r.u16()?, y: r.u16()? },
                };
                if !r.0.is_empty() { bail!("trailing IME frame bytes"); }
                msg
            }
            t => bail!("unknown message type {t}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_recovery_wire_contract() {
        let epoch = 0x0102_0304;
        let frame = 0x90ab_cdef;
        for (msg, wire) in [
            (Msg::NeedKey { epoch }, vec![0, 0, 0, 5, 7, 1, 2, 3, 4]),
            (Msg::KeyReady { epoch, frame }, vec![0, 0, 0, 9, 103, 1, 2, 3, 4, 0x90, 0xab, 0xcd, 0xef]),
            (Msg::PathEpoch { epoch, path_id: frame }, vec![0, 0, 0, 9, 104, 1, 2, 3, 4, 0x90, 0xab, 0xcd, 0xef]),
            (Msg::PathEpochAck { epoch, ok: true }, vec![0, 0, 0, 6, 105, 1, 2, 3, 4, 1]),
        ] {
            assert_eq!(msg.encode(), wire);
            let body = &wire[4..];
            assert_eq!(Msg::decode(body).unwrap(), msg);
            for cut in 0..body.len() { assert!(Msg::decode(&body[..cut]).is_err()); }
            assert!(Msg::decode(&[body, &[0]].concat()).is_err());
        }

        let header = KeyframeStreamHeader { epoch, codec: 2, frame, len: 0x0102_0304 };
        let wire = [1, 2, 3, 4, 2, 0x90, 0xab, 0xcd, 0xef, 1, 2, 3, 4];
        assert_eq!(header.to_bytes(), wire);
        assert_eq!(KeyframeStreamHeader::parse(&wire, header.len), Some(header));
        for cut in 0..wire.len() { assert!(KeyframeStreamHeader::parse(&wire[..cut], u32::MAX).is_none()); }
        assert!(KeyframeStreamHeader::parse(&[&wire[..], &[0]].concat(), u32::MAX).is_none());
        assert!(KeyframeStreamHeader::parse(&wire, header.len - 1).is_none());
        for codec in 0..=2 {
            let h = KeyframeStreamHeader { codec, len: FRAME_HDR as u32 + 1, ..header };
            assert_eq!(KeyframeStreamHeader::parse(&h.to_bytes(), h.len), Some(h));
        }
        for h in [KeyframeStreamHeader { codec: 3, ..header }, KeyframeStreamHeader { len: FRAME_HDR as u32, ..header }] {
            assert!(KeyframeStreamHeader::parse(&h.to_bytes(), u32::MAX).is_none());
        }
    }

    #[test]
    fn privacy_preference_wire_contract() {
        let hello = Msg::Hello { caps: 0, proof: String::new(), quality: Default::default(),
            vdisplay: VdisplayHello { prefer_physical: true, ..Default::default() } };
        assert_eq!(hello.encode().last(), Some(&0b100));
        assert_eq!(Msg::decode(&[85, 1, 0]).unwrap(), Msg::SetPrivacyScreen { on: true, prefer_physical: false });
        assert!(Msg::decode(&[85, 1]).is_err());
        assert!(Msg::decode(&[85, 1, 2]).is_err());
        assert!(Msg::decode(&[85, 1, 0, 1]).is_err());
        assert!(Msg::decode(&[88, 0, 0, 0, 0]).is_err());
    }

    #[test]
    fn ime_wire_contract() {
        let seq = 0x8123_4567;
        for (msg, frame) in [
            (Msg::ImeTapUp { seq }, vec![0, 0, 0, 5, 100, 0x81, 0x23, 0x45, 0x67]),
            (Msg::ImeTarget { seq, field: 0xfedc_ba98 }, vec![0, 0, 0, 9, 101, 0x81, 0x23, 0x45, 0x67, 0xfe, 0xdc, 0xba, 0x98]),
            (Msg::ImeTarget { seq, field: 0 }, vec![0, 0, 0, 9, 101, 0x81, 0x23, 0x45, 0x67, 0, 0, 0, 0]),
            (Msg::ImeProbe { seq, x: 0x1234, y: 0xabcd }, vec![0, 0, 0, 9, 102, 0x81, 0x23, 0x45, 0x67, 0x12, 0x34, 0xab, 0xcd]),
        ] {
            assert_eq!(msg.encode(), frame);
            let mut body = frame[4..].to_vec();
            assert_eq!(Msg::decode(&body).unwrap(), msg);
            for n in 0..body.len() { assert!(Msg::decode(&body[..n]).is_err()); }
            body.push(0);
            assert!(Msg::decode(&body).is_err());
            body.pop();
            body[1..5].fill(0);
            assert!(Msg::decode(&body).is_err());
        }
        for msg in [
            Msg::ImeTapUp { seq: 0 },
            Msg::ImeTarget { seq: 0, field: 0 },
            Msg::ImeProbe { seq: 0, x: 0, y: 0 },
        ] {
            assert!(std::panic::catch_unwind(|| msg.encode()).is_err());
        }
    }

    #[test]
    fn vdisplay_memory_hello_preserves_legacy_privacy_and_bounds_the_list() {
        let hello = |restore_vdisplays| Msg::HelloWithVdisplayMemory {
            caps: CAN_VDISPLAY_MEMORY, proof: String::new(), quality: Default::default(),
            vdisplay: Default::default(), restore_vdisplays,
        };
        let spec = VdisplaySpec { width: 2560, height: 1440, hz: 120, dpi_percent: 150 };
        let frame = hello(vec![spec; 2]).encode();
        let mut old = R(&frame[5..]);
        old.u8().unwrap();
        old.long_str().unwrap();
        Quality::read(&mut old).unwrap();
        assert!(!VdisplayHello::read(&mut old).unwrap().auto_privacy);
        assert_eq!(old.0[0], 2);
        assert_eq!(Msg::decode(&frame[4..]).unwrap(), hello(vec![spec; 2]));
        assert!(Msg::decode(&frame[4..frame.len() - 1]).is_err());
        let mut oversized = frame.clone();
        oversized[frame.len() - old.0.len()] = 5;
        assert!(Msg::decode(&oversized[4..]).is_err());
        assert_eq!(Msg::decode(&hello(vec![spec; 5]).encode()[4..]).unwrap(), hello(vec![spec; 4]));
        assert_eq!(Msg::decode(&hello(vec![]).encode()[4..]).unwrap(), hello(vec![]));
    }

    #[test]
    fn touch_frame_wire_contract() {
        let contacts: Vec<_> = (0..MAX_TOUCH_CONTACTS as u8).map(|id| TouchContact {
            id, phase: [TouchPhase::Down, TouchPhase::Move, TouchPhase::Up, TouchPhase::Cancel][id as usize % 4],
            x: u16::MAX, y: 0,
        }).collect();
        for frame in [TouchFrame::default(), TouchFrame::new(contacts).unwrap()] {
            let msg = Msg::TouchFrame(frame);
            let mut bytes = Vec::new();
            msg.append_encoded(&mut bytes);
            assert_eq!(Msg::decode(&bytes[4..]).unwrap(), msg);
        }
        let valid = [48, 1, 9, 3, 0, 0, 0xff, 0xff]; // Last finger lifted.
        assert!(Msg::decode(&valid).is_ok());
        for (index, bad) in [(1, 11), (2, 10), (3, 0)] {
            let mut bytes = valid;
            bytes[index] = bad;
            assert!(Msg::decode(&bytes).is_err());
        }
        let mut repeated = valid.to_vec();
        repeated.extend_from_slice(&valid[2..]);
        assert!(Msg::decode(&repeated).is_err()); // Extra undeclared contact.
        repeated[1] = 2;
        assert!(Msg::decode(&repeated).is_err()); // Duplicate slot.
    }

    #[test]
    fn messages_round_trip() {
        let all = [
            Msg::Hello { caps: CAN_HEVC, proof: String::new(), quality: Quality::default(), vdisplay: VdisplayHello::default() },
            Msg::Hello { caps: 0, proof: format!("rcd1{}", "x".repeat(300)), quality: Quality::default(), vdisplay: VdisplayHello::default() },
            Msg::Hello {
                caps: CAN_HEVC | CAN_HEVC444,
                proof: "rcd1x".into(),
                quality: Quality { fit_w: 2560, fit_h: 1600, short: 0, fps: 144, kbps: 0, yuv444: true, auto_fps: true },
                vdisplay: VdisplayHello {
                    auto_spec: VdisplaySpec { width: 2560, height: 1440, hz: 144, dpi_percent: 150 },
                    auto_mode: 2,
                    saved_spec: VdisplaySpec { width: 3440, height: 1440, hz: 100, dpi_percent: 100 },
                    last_display_id: r"\\.\DISPLAY1".into(),
                    read_only: true,
                    auto_privacy: false,
                    rejoin: true,
                    prefer_physical: true,
                },
            },
            Msg::Quality(Quality { fit_w: 0, fit_h: 0, short: 1080, fps: 30, kbps: 5_000, yuv444: false, auto_fps: false }),
            Msg::Waiting,
            Msg::Paused { on: true },
            Msg::Paused { on: false },
            Msg::MouseMove { x: 1, y: 65535 },
            Msg::MouseButton { button: 2, down: true },
            Msg::Wheel { delta: -120, horizontal: false },
            Msg::Key { scan: 0xE01D, down: false },
            Msg::LockKeysReady,
            Msg::LockKeys { mask: 0 },
            Msg::LockKeys { mask: 7 },
            Msg::ReleaseAll,
            Msg::NeedKey { epoch: 9 },
            Msg::KeyReady { epoch: 9, frame: 17 },
            Msg::Ping { t_us: 1 << 40 },
            Msg::Pong { t_us: 7 },
            Msg::Info { width: 2560, height: 1440, encoder: "NVIDIA".into(), streaming: Streaming { fps: 120, max_kbps: 50_000, can444: true, yuv444: false, detached_display_supported: true, private_primary_switch: true, multi_touch_supported: true, host_mac: false } },
            Msg::Info { width: 1920, height: 1080, encoder: "Intel® H.264".into(), streaming: Streaming { fps: 60, max_kbps: 20_000, can444: true, yuv444: true, detached_display_supported: false, private_primary_switch: false, multi_touch_supported: false, host_mac: false } },
            Msg::Info { width: 3456, height: 2234, encoder: "Apple HEVC".into(), streaming: Streaming { fps: 120, max_kbps: 80_000, can444: true, yuv444: false, detached_display_supported: false, private_primary_switch: false, multi_touch_supported: false, host_mac: true } },
            Msg::Stats(HostStats { fps: 60, kbps: 19_000, path: 1, host_p95_us: 9_000, rate_kbps: 20_000, size_max_pct: 340, ..Default::default() }),
            Msg::Probe { x: 100, y: 200 },
            Msg::ProbeReply { x: 101, y: 199 },
            Msg::SendSas,
            Msg::Desktop { name: "Winlogon".into() },
            Msg::CursorShape {
                id: 3,
                image: CursorImage { width: 2, height: 1, hot_x: 1, hot_y: 0, disp_w: 4, disp_h: 2, color: vec![1; 8], mask: vec![0x40, 0] },
            },
            Msg::CursorUse { id: 3 },
            Msg::CursorHidden,
            Msg::CursorMeta { kind: 2 },
            Msg::CursorPos { visible: true, x: 1024, y: 2048 },
            Msg::CursorPos { visible: false, x: 0, y: 0 },
            Msg::RelativeMouse { active: true },
            Msg::RelativeMouse { active: false },
            Msg::ClipOffer { seq: 9, seen: 4, format: 2, bytes: 1 << 24 },
            Msg::MeetHi { name: "书房".into(), home: "https://aps1-1.relay.n0.iroh.link./".into(), token: None, event: 0, platform: PLATFORM_PC, form: FORM_DESKTOP, version: "1.0.4".into(), direct_wan_candidates: Vec::new() },
            Msg::MeetHi { name: "x".repeat(200), home: String::new(), token: Some([7; 8]), event: 2, platform: PLATFORM_ANDROID, form: FORM_TABLET, version: String::new(), direct_wan_candidates: Vec::new() },
            Msg::MeetHi { name: "y".into(), home: String::new(), token: None, event: 0, platform: PLATFORM_PC, form: FORM_UNKNOWN, version: String::new(), direct_wan_candidates: Vec::new() },
            Msg::MeetWelcome { name: "laptop".into(), home: String::new(), event: 0, platform: PLATFORM_PC, form: FORM_LAPTOP, version: "1.0.5".into(), direct_wan_candidates: Vec::new() },
            Msg::MeetWelcome { name: "书房".into(), home: "https://a/,https://b/".into(), event: 0, platform: PLATFORM_PC, form: FORM_DESKTOP, version: String::new(), direct_wan_candidates: Vec::new() },
            Msg::MeetWelcome { name: "书房".into(), home: String::new(), event: 3, platform: PLATFORM_ANDROID, form: FORM_PHONE, version: String::new(), direct_wan_candidates: Vec::new() },
            Msg::MeetWelcome { name: "x".into(), home: String::new(), event: 1, platform: PLATFORM_PC, form: FORM_UNKNOWN, version: String::new(), direct_wan_candidates: Vec::new() },
            Msg::AdminReq { kind: ADMIN_GET_CONFIG, payload: String::new() },
            Msg::AdminReq { kind: ADMIN_SET_CONFIG, payload: "public_relays=0\nhost_only=1\n".into() },
            Msg::AdminResp { ok: true, payload: "version=1.0.5\n".into() },
            Msg::AdminResp { ok: false, payload: "unauthorized".into() },
            Msg::BatchEnroll { name: "server-01".into(), home: "https://relay.example.com/".into(), token: [0xAB; 16], platform: PLATFORM_PC, form: FORM_DESKTOP, version: "1.2.3".into() },
            Msg::BatchEnroll { name: String::new(), home: String::new(), token: [0; 16], platform: PLATFORM_PC, form: FORM_UNKNOWN, version: String::new() },
            Msg::Hint { what: HINT_LOCKED },
            Msg::Hint { what: HINT_ELEVATED },
            Msg::MeetRefuse { reason: 3 },
            Msg::Monitors {
                list: vec![
                    MonitorDesc { name: r"\\.\DISPLAY2".into(), id: r"\\.\DISPLAY2".into(), x: -1080, y: -200, width: 1080, height: 1920, primary: false, rotation: 90, hz: 60, is_virtual: false, kind: VDISP_KIND_NONE, slot: 0, dpi_percent: 150, dpi_min_percent: 100, dpi_max_percent: 225, protected: false, is_privacy_auto: false },
                    MonitorDesc { name: r"\\.\DISPLAY1".into(), id: r"\\.\DISPLAY1".into(), x: 0, y: 0, width: 2560, height: 1440, primary: true, rotation: 0, hz: 144, is_virtual: false, kind: VDISP_KIND_NONE, slot: 0, dpi_percent: 100, dpi_min_percent: 100, dpi_max_percent: 500, protected: false, is_privacy_auto: false },
                    MonitorDesc { name: r"\\.\DISPLAY5".into(), id: "uuid-1".into(), x: 2560, y: 0, width: 2400, height: 1080, primary: false, rotation: 0, hz: 120, is_virtual: true, kind: VDISP_KIND_TEMP, slot: 1, protected: true, is_privacy_auto: false, ..Default::default() },
                ],
                current: 1,
            },
            Msg::Monitors { list: vec![], current: 0 },
            Msg::SelectMonitor { index: 7 },
            Msg::SetMonitorDpi { monitor_id: "screen-a".into(), dpi_percent: 0 },
            Msg::SetMonitorDpi { monitor_id: "screen-b".into(), dpi_percent: 450 },
            Msg::VirtualDisplayCreate { width: 2560, height: 1440, hz: 120, dpi_percent: 150, auto: true },
            Msg::VirtualDisplayClose { id: "uuid-1".into() },
            Msg::VirtualDisplayDriverInstall,
            Msg::VirtualDisplayDriverStatus { status: VDRIVER_INSTALLED, error: String::new() },
            Msg::VirtualDisplayDriverStatus { status: VDRIVER_FAILED, error: "denied".into() },
            Msg::VirtualDisplayError { message: "最多 4 块虚拟屏".into() },
            Msg::VdisplayMemory(VdisplayMemoryEvent::Snapshot(vec![
                VdisplayMemoryEntry { id: "a".into(), spec: Default::default(), saved_index: Some(2) },
                VdisplayMemoryEntry { id: "b".into(), spec: Default::default(), saved_index: None },
            ])),
            Msg::VdisplayMemory(VdisplayMemoryEvent::Created { id: "b".into(), spec: Default::default() }),
            Msg::VdisplayMemory(VdisplayMemoryEvent::Closed { id: "b".into() }),
            Msg::SetPrivacyScreen { on: true, prefer_physical: false },
            Msg::SetPrivacyScreen { on: true, prefer_physical: true },
            Msg::SetPrivacyScreen { on: false, prefer_physical: false },
            Msg::PrivacyScreenState { on: true, error: String::new(), allowed: true, physical: true },
            Msg::PrivacyScreenState { on: true, error: String::new(), allowed: true, physical: false },
            Msg::PrivacyScreenState { on: false, error: "需要先安装虚拟屏驱动".into(), allowed: true, physical: false },
            Msg::PrivacyScreenState { on: false, error: String::new(), allowed: false, physical: false },
            Msg::SetLockOnDisconnect { on: true },
            Msg::SetLockOnDisconnect { on: false },
            Msg::Unlock { secret: "246810".into(), is_pin: true, auto: true },
            Msg::LockState { locked: true, can_unlock: true },
            Msg::UnlockResult { ok: true, reason: UNLOCK_OK },
            Msg::UnlockResult { ok: false, reason: UNLOCK_STILL_LOCKED },
            Msg::Hello {
                caps: CAN_HEVC,
                proof: String::new(),
                quality: Quality::default(),
                vdisplay: VdisplayHello { auto_privacy: true, ..VdisplayHello::default() },
            },
            Msg::TextInput { text: "你好世界 👋 hello\nline2".into() },
            Msg::Windows {
                list: vec![WindowDesc {
                    hwnd: 0x0012_3456,
                    app_key: "code".into(),
                    app_name: "VS Code".into(),
                    title: "rc-android - Visual Studio Code".into(),
                    monitor: 1,
                    minimized: true,
                    rx: 6554,
                    ry: 3277,
                    rw: 39321,
                    rh: 52428,
                }],
            },
            Msg::FocusWindow { hwnd: 0x0012_3456 },
            Msg::AppIcon { app_key: "code".into(), png: vec![0x89, b'P', b'N', b'G', 1, 2, 3] },
            Msg::WindowThumb { hwnd: 0x0012_3456, png: vec![0x89, b'P', b'N', b'G', 4, 5, 6] },
            Msg::Audio(AudioCfg::default()),
            Msg::Audio(AudioCfg {
                enabled: false,
                channels: 1,
                lossless: true,
                max_rate_hz: 96_000,
                host_volume: 0,
            }),
            Msg::Audio(AudioCfg {
                enabled: true,
                channels: 2,
                lossless: false,
                max_rate_hz: 48_000,
                host_volume: 35,
            }),
            Msg::HostAudioState { volume: 65, muted: false },
            Msg::HostAudioState { volume: 0, muted: true },
            Msg::InputTick { ms: 0xDEAD_BEEF },
            Msg::Throttle { fps: 5 },
            Msg::Throttle { fps: 0 },
            Msg::WatchWindows { mode: WIN_WATCH_OFF },
            Msg::WatchWindows { mode: WIN_WATCH_LIST },
            Msg::WatchWindows { mode: WIN_WATCH_FULL },
            Msg::MoveWindowToMonitor { hwnd: 0x0012_3456, monitor: 2 },
            Msg::GamepadState(GamepadState {
                slot: 1,
                active_mask: 0b0011,
                buttons: GP_A | GP_RB | GP_DPAD_UP,
                lt: 128,
                rt: 255,
                lx: -32768,
                ly: 32767,
                rx: 1234,
                ry: -5678,
            }),
            Msg::GamepadState(GamepadState::default()),
            Msg::GamepadRumble { slot: 0, large_motor: 200, small_motor: 64 },
            Msg::GamepadDriverInstall,
            Msg::GamepadDriverStatus { status: GDRIVER_INSTALLED, error: String::new() },
            Msg::GamepadDriverStatus { status: GDRIVER_FAILED, error: "ViGEmBus missing".into() },
        ];
        for m in all {
            let e = m.encode();
            assert_eq!(u32::from_be_bytes([e[0], e[1], e[2], e[3]]) as usize, e.len() - 4);
            assert_eq!(Msg::decode(&e[4..]).unwrap(), m);
        }
    }

    #[test]
    fn info_flags_carry_host_mac_next_to_the_444_bits() {
        let info = |host_mac| Msg::Info {
            width: 1920,
            height: 1080,
            encoder: "x".into(),
            streaming: Streaming {
                fps: 60,
                max_kbps: 1000,
                can444: true,
                yuv444: true,
                detached_display_supported: false,
                private_primary_switch: false,
                multi_touch_supported: false,
                host_mac,
            },
        };
        let (pc, mac) = (info(false).encode(), info(true).encode());
        assert_eq!(*pc.last().unwrap(), 1 | 2);
        assert_eq!(*mac.last().unwrap(), 1 | 2 | INFO_HOST_MAC);
        // Bits this viewer does not know (a newer Windows host's 4/8/16) are not a Mac.
        let mut newer = pc.clone();
        *newer.last_mut().unwrap() |= 4 | 8 | 16;
        let Msg::Info { streaming, .. } = Msg::decode(&newer[4..]).unwrap() else { panic!() };
        assert!(streaming.can444 && streaming.yuv444 && !streaming.host_mac);
    }

    #[test]
    fn long_names_are_cut_on_a_character_boundary() {
        let e = Msg::MeetWelcome { name: "设".repeat(100), home: String::new(), event: 0, platform: PLATFORM_PC, form: FORM_DESKTOP, version: String::new(), direct_wan_candidates: Vec::new() }.encode();
        let Msg::MeetWelcome { name, form, .. } = Msg::decode(&e[4..]).unwrap() else { panic!() };
        assert_eq!(name, "设".repeat(66));
        assert_eq!(form, FORM_DESKTOP);
    }

    #[test]
    fn issue34_private_hello_cannot_be_mistaken_for_legacy_mobile_hello() {
        // Legacy v3 body for a default viewer, tag=1, HEVC capability, no proof.
        let mut body = [0u8; 36];
        body[0] = 1;
        body[1] = CAN_HEVC;
        let normal = Msg::Hello { caps: CAN_HEVC, proof: String::new(), quality: Default::default(), vdisplay: Default::default() };
        assert_eq!(normal.encode()[4..], body);
        assert_eq!(Msg::decode(&body).unwrap(), normal);
        let private = Msg::PrivateHello { caps: CAN_DETACHED_DISPLAY, proof: "signed".into(),
            quality: Default::default(), vdisplay: Default::default(), grant: "session-only".into() };
        let packet = private.encode();
        assert_eq!(packet[4], 89);
        assert_eq!(Msg::decode(&packet[4..]).unwrap(), private);
    }

    #[test]
    fn detached_display_is_one_bit_in_the_existing_info_flags() {
        for can444 in [false, true] {
            for yuv444 in [false, true] {
                let info = |detached_display_supported| Msg::Info {
                    width: 640, height: 480, encoder: "h264".into(),
                    streaming: Streaming { fps: 30, max_kbps: 1000, can444, yuv444, detached_display_supported, private_primary_switch: false, multi_touch_supported: false, host_mac: false },
                };
                let legacy = info(false).encode();
                let mut upgraded = info(true).encode();
                let (legacy_flags, legacy_prefix) = legacy.split_last().unwrap();
                let (new_flags, new_prefix) = upgraded.split_last_mut().unwrap();
                assert_eq!(legacy_prefix, new_prefix);
                assert_eq!(*legacy_flags, (can444 as u8) | ((yuv444 as u8) << 1));
                assert_eq!(*new_flags, *legacy_flags | INFO_DETACHED_DISPLAY_SUPPORTED);
                assert_eq!(Msg::decode(&legacy[4..]).unwrap(), info(false));
                // Unknown future bits must not affect codec or capability reporting.
                *new_flags |= 0x80;
                assert_eq!(Msg::decode(&upgraded[4..]).unwrap(), info(true));
            }
        }
    }

    #[test]
    fn meet_decodes_legacy_packets_without_form_byte() {
        // Legacy wire format had no trailing `form` byte (same encoding as form = FORM_UNKNOWN).
        let legacy_hi = Msg::MeetHi {
            name: "old-pc".into(),
            home: String::new(),
            token: None,
            event: 0,
            platform: PLATFORM_PC,
            form: FORM_UNKNOWN,
            version: String::new(),
            direct_wan_candidates: Vec::new(),
        }.encode();
        let with_form = Msg::MeetHi {
            name: "old-pc".into(),
            home: String::new(),
            token: None,
            event: 0,
            platform: PLATFORM_PC,
            form: FORM_LAPTOP,
            version: String::new(),
            direct_wan_candidates: Vec::new(),
        }.encode();
        assert_eq!(with_form.len(), legacy_hi.len() + 1);
        assert_eq!(&with_form[4..with_form.len() - 1], &legacy_hi[4..]);
        assert_eq!(*with_form.last().unwrap(), FORM_LAPTOP);
        // Decoding legacy bytes yields FORM_UNKNOWN and empty version cleanly.
        let Msg::MeetHi { form, platform, version, .. } = Msg::decode(&legacy_hi[4..]).unwrap() else { panic!() };
        assert_eq!(platform, PLATFORM_PC);
        assert_eq!(form, FORM_UNKNOWN);
        assert!(version.is_empty());
        assert!(!is_mobile(PLATFORM_PC, FORM_LAPTOP));
        assert!(is_mobile(PLATFORM_ANDROID, FORM_TABLET));
        assert_eq!(normalize_form(PLATFORM_ANDROID, FORM_UNKNOWN), FORM_PHONE);
        assert_eq!(normalize_form(PLATFORM_PC, FORM_LAPTOP), FORM_LAPTOP);
    }

    #[test]
    fn meet_wan_tail_is_optional_and_preserves_v127_prefixes() {
        let addrs = vec!["192.0.2.42:12345".parse().unwrap(), "[2001:db8::2]:443".parse().unwrap()];
        for tag in [60, 61] {
            for form in [FORM_UNKNOWN, FORM_DESKTOP] {
                for version in ["", "1.2.7"] {
                    let make = |direct_wan_candidates| match tag {
                        60 => Msg::MeetHi { name: "p".into(), home: String::new(), token: Some([8; 8]),
                            event: 0, platform: PLATFORM_PC, form, version: version.into(), direct_wan_candidates },
                        _ => Msg::MeetWelcome { name: "p".into(), home: String::new(), event: 0,
                            platform: PLATFORM_PC, form, version: version.into(), direct_wan_candidates },
                    };
                    // Independent old wire fixture, through platform inclusive.
                    let mut base = vec![tag, 1, b'p', 0, 0, 0];
                    if tag == 60 {
                        base.push(1);
                        base.extend_from_slice(&[8; 8]);
                    }
                    base.push(PLATFORM_PC);
                    let mut old = base.clone();
                    if form != FORM_UNKNOWN || !version.is_empty() { old.push(form); }
                    if !version.is_empty() {
                        old.push(version.len() as u8);
                        old.extend_from_slice(version.as_bytes());
                    }
                    assert_eq!(&make(Vec::new()).encode()[4..], old.as_slice());
                    assert_eq!(Msg::decode(&old).unwrap(), make(Vec::new()));

                    let with = make(addrs.clone()).encode();
                    let mut legacy_reader = R(&with[4 + base.len()..]);
                    assert_eq!(legacy_reader.u8().unwrap(), form);
                    assert_eq!(legacy_reader.str().unwrap(), version);
                    assert_eq!(legacy_reader.0, &[b'W', b'A', 1, 2, 4, 192, 0, 2, 42, 0x30, 0x39,
                        6, 0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0x01, 0xbb]);
                    assert_eq!(Msg::decode(&with[4..]).unwrap(), make(addrs.clone()));
                }
            }
        }
    }

    #[test]
    fn meet_wan_tail_is_bounded_and_malformed_hints_do_not_break_meet() {
        let make = |direct_wan_candidates| Msg::MeetWelcome {
            name: "p".into(), home: String::new(), event: 0, platform: PLATFORM_PC,
            form: FORM_DESKTOP, version: "v".into(), direct_wan_candidates,
        };
        let addrs: Vec<_> = (1..=6).map(|p| SocketAddr::from(([192, 0, 2, 7], p))).collect();
        let frame = make(addrs.clone()).encode();
        assert_eq!(Msg::decode(&frame[4..]).unwrap(), make(addrs[..MAX_MEET_WAN_CANDIDATES].to_vec()));
        let old = make(Vec::new()).encode();
        for bad_tail in [&b"WA\x02\x00"[..], b"WA\x01\xff", b"WA\x01\x01\x09",
                         b"WA\x01\x01\x04\xc0\x00", b"WA\x01\x00\xff"] {
            let mut body = old[4..].to_vec();
            body.extend_from_slice(bad_tail);
            assert_eq!(Msg::decode(&body).unwrap(), make(Vec::new()));
        }
    }

    #[test]
    fn frame_header_round_trips() {
        let h = FrameHeader { key: true, hevc: true, yuv444: true, width: 3840, height: 2160, host_us: 4_321 };
        let bytes = h.to_bytes();
        let mut v = Vec::new();
        h.write(&mut v);
        assert_eq!(v.as_slice(), &bytes);
        assert_eq!(FrameHeader::parse(&bytes), Some((h, &[][..])));
        v.push(9);
        assert_eq!(FrameHeader::parse(&v), Some((h, &[9u8][..])));
        assert!(FrameHeader::parse(&v[..4]).is_none());
    }
}
