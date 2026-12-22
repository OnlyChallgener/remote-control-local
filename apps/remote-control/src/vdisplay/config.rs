use std::{path::{Path, PathBuf}, time::{Duration, Instant}};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use windows::{Win32::Foundation::LUID, core::GUID};

use crate::store;

pub const MAX_VIRTUAL_DISPLAYS: usize = 4;
pub const MIN_LONG_SIDE: u16 = 1280;
pub const MAX_LONG_SIDE: u16 = 3840;
pub const MIN_SHORT_SIDE: u16 = 720;
pub const MAX_SHORT_SIDE: u16 = 2160;
pub const MIN_HZ: u16 = 60;
pub const MAX_HZ: u16 = 240;
pub const DEFAULT_WIDTH: u16 = 1920;
pub const DEFAULT_HEIGHT: u16 = 1080;
pub const DEFAULT_HZ: u16 = 60;
pub const TEMP_GRACE_DURATION: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VdisplayCapabilities { pub supported: bool, pub max_displays: u8 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DesiredSpec { pub width: u16, pub height: u16, pub hz: u16, pub dpi_percent: u16 }

impl Default for DesiredSpec {
    fn default() -> Self {
        Self { width: DEFAULT_WIDTH, height: DEFAULT_HEIGHT, hz: DEFAULT_HZ, dpi_percent: 0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObservedMode { pub width: u16, pub height: u16, pub hz: u16, pub dpi_percent: u16 }

#[derive(Debug, Default, PartialEq, Eq)]
pub struct RestoreOutcome { pub snapshot: Vec<crate::proto::VdisplayMemoryEntry>, pub error: Option<String> }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayKind { Persistent, Temporary, Auto }

impl DisplayKind {
    pub fn as_str(self) -> &'static str {
        match self { Self::Persistent => "persistent", Self::Temporary => "temporary", Self::Auto => "auto" }
    }
    pub fn to_wire(self) -> u8 {
        match self {
            Self::Persistent => crate::proto::VDISP_KIND_PERSISTENT,
            Self::Temporary => crate::proto::VDISP_KIND_TEMP,
            Self::Auto => crate::proto::VDISP_KIND_AUTO,
        }
    }
    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim() { "persistent" => Some(Self::Persistent), "temporary" => Some(Self::Temporary), "auto" => Some(Self::Auto), _ => None }
    }
    pub fn label_zh(self) -> &'static str {
        match self { Self::Persistent => "常驻", Self::Temporary => "临时", Self::Auto => "自动" }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplaySource { Local, Remote { peer_id: String, peer_name: String } }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualSpec {
    pub slot: u8,
    pub id: String,
    pub guid: GUID,
    pub mode: DesiredSpec,
    pub kind: DisplayKind,
    pub source: DisplaySource,
    pub peer_slot: u8,
    pub expires_at: Option<Instant>,
}

#[derive(Clone, Debug)]
pub struct VirtualDisplayInfo {
    pub slot: u8,
    pub id: String,
    pub guid: GUID,
    pub device_name: String,
    pub adapter_luid: LUID,
    pub target_id: u32,
    pub width: u16,
    pub height: u16,
    pub hz: u16,
    pub dpi_percent: u16,
    pub kind: DisplayKind,
    pub source: DisplaySource,
    pub peer_slot: u8,
    pub expires_at: Option<Instant>,
    pub protected: bool,
}

impl VirtualDisplayInfo {
    pub fn expires_in_secs(&self) -> Option<u64> {
        self.expires_at.map(|t| t.saturating_duration_since(Instant::now()).as_secs())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DriverState { NotInstalled, Installing, Installed, Failed(String) }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedPersistentDisplay {
    pub slot: u8, pub width: u16, pub height: u16, pub hz: u16, pub dpi_percent: u16,
}

impl SavedPersistentDisplay {
    pub fn from_desired(slot: u8, s: DesiredSpec) -> Self {
        Self { slot, width: s.width, height: s.height, hz: s.hz, dpi_percent: s.dpi_percent }
    }
    pub fn desired_spec(&self) -> DesiredSpec {
        DesiredSpec { width: self.width, height: self.height, hz: self.hz, dpi_percent: self.dpi_percent }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersistentConfig {
    pub last_width: u16, pub last_height: u16, pub last_hz: u16,
    pub displays: Vec<SavedPersistentDisplay>,
}

impl Default for PersistentConfig {
    fn default() -> Self {
        Self { last_width: DEFAULT_WIDTH, last_height: DEFAULT_HEIGHT, last_hz: DEFAULT_HZ, displays: Vec::new() }
    }
}

pub fn config_path(key_path: &Path) -> PathBuf { key_path.with_file_name("vdisplays.txt") }

impl PersistentConfig {
    pub fn load(path: &Path) -> Self {
        let mut cfg = Self::default();
        let Ok(text) = std::fs::read_to_string(path) else { return cfg; };
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let f: Vec<&str> = line.split('\t').collect();
            match f[0] {
                "last" if f.len() >= 4 => {
                    if let (Ok(w), Ok(h), Ok(rh)) = (f[1].parse(), f[2].parse(), f[3].parse::<u16>())
                        && let Ok((w, h, hz)) = validate_spec(w, h, if rh == 59 { 60 } else { rh })
                    { (cfg.last_width, cfg.last_height, cfg.last_hz) = (w, h, hz); }
                }
                "display" if f.len() >= 5 => {
                    if let (Ok(slot), Ok(w), Ok(h), Ok(rh)) = (f[1].parse(), f[2].parse(), f[3].parse(), f[4].parse::<u16>())
                        && (1..=MAX_VIRTUAL_DISPLAYS as u8).contains(&slot)
                        && let Ok((w, h, hz)) = validate_spec(w, h, if rh == 59 { 60 } else { rh })
                        && !cfg.displays.iter().any(|d| d.slot == slot)
                    {
                        let dpi_percent = f.get(5).and_then(|s| s.parse().ok()).unwrap_or(0);
                        cfg.displays.push(SavedPersistentDisplay { slot, width: w, height: h, hz, dpi_percent });
                    }
                }
                _ => {}
            }
        }
        cfg.displays.sort_by_key(|d| d.slot);
        cfg.displays.truncate(MAX_VIRTUAL_DISPLAYS);
        cfg
    }

    pub fn next_free_slot(&self) -> Option<u8> {
        (1..=MAX_VIRTUAL_DISPLAYS as u8).find(|s| !self.displays.iter().any(|d| d.slot == *s))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let mut out = format!("# remote-control virtual displays v1\nlast\t{}\t{}\t{}\n", self.last_width, self.last_height, self.last_hz);
        for d in &self.displays { out += &format!("display\t{}\t{}\t{}\t{}\t{}\n", d.slot, d.width, d.height, d.hz, d.dpi_percent); }
        store::write_atomic(path, out.as_bytes())
    }

    pub fn upsert_persistent(&mut self, slot: u8, desired: DesiredSpec, path: &Path) -> Result<()> {
        let mut next = self.clone();
        (next.last_width, next.last_height, next.last_hz) = (desired.width, desired.height, desired.hz);
        let entry = SavedPersistentDisplay::from_desired(slot, desired);
        if let Some(e) = next.displays.iter_mut().find(|d| d.slot == slot) { *e = entry; } else { next.displays.push(entry); }
        next.displays.sort_by_key(|d| d.slot);
        next.save(path).with_context(|| format!("保存虚拟屏配置失败: {}", path.display()))?;
        *self = next;
        Ok(())
    }

    pub fn remove_persistent(&mut self, slot: u8, path: &Path) -> Result<Option<SavedPersistentDisplay>> {
        let Some(pos) = self.displays.iter().position(|d| d.slot == slot) else { return Ok(None); };
        let mut next = self.clone();
        let removed = next.displays.remove(pos);
        next.save(path).with_context(|| format!("保存虚拟屏配置失败: {}", path.display()))?;
        *self = next;
        Ok(Some(removed))
    }
}

pub fn validate_spec(width: u16, height: u16, hz: u16) -> Result<(u16, u16, u16)> {
    let (long, short) = (width.max(height), width.min(height));
    if !(MIN_LONG_SIDE..=MAX_LONG_SIDE).contains(&long) || !(MIN_SHORT_SIDE..=MAX_SHORT_SIDE).contains(&short) {
        bail!("{width}×{height} 不支持：长边要 {MIN_LONG_SIDE}–{MAX_LONG_SIDE}，短边要 {MIN_SHORT_SIDE}–{MAX_SHORT_SIDE}（横竖都行）");
    }
    if !(MIN_HZ..=MAX_HZ).contains(&hz) { bail!("刷新率范围：{MIN_HZ} 到 {MAX_HZ} Hz"); }
    Ok((width & !1, height & !1, hz))
}

pub fn derive_persistent_guid(host_id: &str, slot: u8) -> GUID { derive_guid(b"rc-vdisplay-persistent-v1", host_id.as_bytes(), slot) }
pub fn derive_remote_guid(peer_id: &str, peer_slot: u8) -> GUID { derive_guid(b"rc-vdisplay-remote-v1", peer_id.as_bytes(), peer_slot) }
pub fn derive_privacy_guid(host_id: &str) -> GUID { derive_guid(b"rc-vdisplay-privacy-v1", host_id.as_bytes(), 0) }

fn derive_guid(domain: &[u8], owner: &[u8], index: u8) -> GUID {
    let mut h = Sha256::new();
    h.update(domain); h.update([0]); h.update(owner); h.update([0, index]);
    let d = h.finalize();
    let d1 = u32::from_be_bytes([d[0], d[1], d[2], d[3]]);
    let d2 = u16::from_be_bytes([d[4], d[5]]);
    let d3 = (u16::from_be_bytes([d[6], d[7]]) & 0x0FFF) | 0x5000;
    let mut d4 = [0u8; 8];
    d4.copy_from_slice(&d[8..16]);
    d4[0] = (d4[0] & 0x3F) | 0x80;
    GUID::from_values(d1, d2, d3, d4)
}

pub fn guid_to_string(g: &GUID) -> String {
    format!("{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g.data1, g.data2, g.data3, g.data4[0], g.data4[1],
        g.data4[2], g.data4[3], g.data4[4], g.data4[5], g.data4[6], g.data4[7])
}

pub(super) fn serial_from_guid(g: &GUID) -> [u8; 14] {
    let text = format!("RCV{:08X}", g.data1);
    let mut buf = [0u8; 14];
    let n = text.len().min(13);
    buf[..n].copy_from_slice(&text.as_bytes()[..n]);
    buf
}
