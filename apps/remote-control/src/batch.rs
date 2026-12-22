//! Batch enrollment state:
//! - Controller side (`batch-enroll.txt` next to `device.key`): single active
//!   reusable enrollment slot with TTL, max-device cap, enrolled set, and
//!   constant-time token check.
//! - Controlled side (`pending-enroll.txt` next to `device.key`): pending
//!   authenticated controller IDs, tokens and route hints persist across restarts.
//!   Queuing alone does not create a trusted device.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use iroh::EndpointId;
use rc_ident::batch_code::BatchCode;

use crate::{meet, store};

pub const DEFAULT_TTL_HOURS: u64 = 24;
pub const MAX_TTL_HOURS: u64 = 720;
pub const DEFAULT_MAX_DEVICES: usize = 50;
pub const MAX_DEVICES_CAP: usize = 5000;

const BATCH_HEADER: &str = "# remote-control batch-enroll v1";
const PENDING_HEADER: &str = "# remote-control pending-enroll v1";

pub fn batch_path(key: &Path) -> PathBuf {
    key.with_file_name("batch-enroll.txt")
}

pub fn pending_path(key: &Path) -> PathBuf {
    key.with_file_name("pending-enroll.txt")
}

fn hex16(b: &[u8; 16]) -> String {
    let mut s = String::with_capacity(32);
    for x in b {
        use std::fmt::Write;
        let _ = write!(&mut s, "{x:02x}");
    }
    s
}

fn unhex16(s: &str) -> Option<[u8; 16]> {
    let s = s.trim();
    if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[derive(Clone, PartialEq, Eq)]
pub struct ActiveBatch {
    pub token: [u8; 16],
    pub created_at: u64,
    pub expires_at: u64,
    pub max_devices: usize,
    pub enrolled: Vec<EndpointId>,
    // Journal the one in-flight device write so restart neither leaks nor loses a slot.
    pub in_flight: Option<EndpointId>,
    pub code_text: String,
}

impl ActiveBatch {
    pub fn load(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        let mut token = None;
        let mut created_at = None;
        let mut expires_at = None;
        let mut max_devices = None;
        let mut code_text = String::new();
        let mut enrolled = Vec::new();
        let mut in_flight = None;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            match k.trim() {
                "token" => token = unhex16(v),
                "created_at" => created_at = v.trim().parse().ok(),
                "expires_at" => expires_at = v.trim().parse().ok(),
                "max_devices" => max_devices = v.trim().parse().ok(),
                "code" => code_text = v.trim().to_string(),
                "in_flight" => in_flight = Some(v.trim().parse().ok()?),
                "enrolled" => {
                    for part in v.split(',') {
                        let p = part.trim();
                        let id = p.parse::<EndpointId>().ok()?;
                        if !enrolled.contains(&id) {
                            if enrolled.len() >= MAX_DEVICES_CAP { return None; }
                            enrolled.push(id);
                        }
                    }
                }
                _ => {}
            }
        }
        let (created_at, expires_at, max_devices) = (created_at?, expires_at?, max_devices?);
        if !(1..=MAX_DEVICES_CAP).contains(&max_devices) || enrolled.len() > max_devices
            || expires_at <= created_at || expires_at - created_at > MAX_TTL_HOURS * 3600
            || in_flight.is_some_and(|id| !enrolled.contains(&id))
        { return None; }
        Some(Self {
            token: token?,
            created_at,
            expires_at,
            max_devices,
            enrolled,
            in_flight,
            code_text,
        })
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let mut out = String::new();
        out.push_str(BATCH_HEADER);
        out.push('\n');
        out.push_str(&format!("token={}\n", hex16(&self.token)));
        out.push_str(&format!("created_at={}\n", self.created_at));
        out.push_str(&format!("expires_at={}\n", self.expires_at));
        out.push_str(&format!("max_devices={}\n", self.max_devices));
        if !self.code_text.is_empty() {
            out.push_str(&format!("code={}\n", self.code_text));
        }
        if let Some(id) = self.in_flight {
            out.push_str(&format!("in_flight={id}\n"));
        }
        for id in &self.enrolled {
            out.push_str(&format!("enrolled={id}\n"));
        }
        store::write_atomic(path, out.as_bytes()).context("save batch-enroll.txt")
    }

    /// Complete (or roll back) a reservation interrupted between the quota and device files.
    pub fn reconcile(&mut self, path: &Path, listed: bool) -> Result<()> {
        if let Some(id) = self.in_flight {
            let mut next = self.clone();
            next.in_flight = None;
            if !listed { next.enrolled.retain(|peer| *peer != id); }
            next.save(path)?;
            *self = next;
        }
        Ok(())
    }

    pub fn clear(path: &Path) -> Result<()> {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).context("remove batch-enroll.txt"),
        }
    }

    pub fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }

    pub fn is_full(&self) -> bool {
        self.enrolled.len() >= self.max_devices
    }

    pub fn is_usable(&self, now: u64) -> bool {
        !self.is_expired(now) && !self.is_full()
    }

    pub fn remaining_secs(&self, now: u64) -> u64 {
        self.expires_at.saturating_sub(now)
    }

    /// Constant-time comparison of the 16-byte enrollment token.
    pub fn token_matches(&self, candidate: &[u8; 16]) -> bool {
        let mut diff = 0u8;
        for (a, b) in self.token.iter().zip(candidate.iter()) {
            diff |= std::hint::black_box(*a ^ *b);
        }
        std::hint::black_box(diff) == 0
    }

    /// Validates `candidate` and attempts to enroll `peer`.
    /// Returns `Ok(true)` if newly enrolled, `Ok(false)` on idempotent retry
    /// (never consumes quota even when already full), or `Err(REFUSE_BATCH_*)`.
    pub fn try_redeem(&mut self, peer: EndpointId, candidate: &[u8; 16], now: u64) -> std::result::Result<bool, u8> {
        if !self.token_matches(candidate) {
            return Err(meet::REFUSE_BATCH_INVALID);
        }
        if self.enrolled.contains(&peer) {
            return Ok(false); // re-ack an already durable enrollment, never admit a new peer after expiry
        }
        if self.is_expired(now) {
            return Err(meet::REFUSE_BATCH_EXPIRED);
        }
        if self.is_full() {
            return Err(meet::REFUSE_BATCH_FULL);
        }
        self.enrolled.push(peer);
        Ok(true)
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct PendingEnrolls {
    pub entries: BTreeMap<EndpointId, BatchCode>,
}

impl PendingEnrolls {
    pub fn load(path: &Path) -> Self {
        let mut pending = Self::default();
        if let Ok(text) = std::fs::read_to_string(path) {
            for line in text.lines().filter(|l| !l.starts_with('#')) {
                if let Ok(code) = BatchCode::decode(line.trim()) { pending.insert_code(code); }
            }
        }
        pending
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if self.entries.is_empty() {
            match std::fs::remove_file(path) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e).context("remove pending-enroll.txt"),
            }
        }
        let mut out = format!("{PENDING_HEADER}\n");
        for code in self.entries.values() { out.push_str(&code.encode()); out.push('\n'); }
        store::write_atomic(path, out.as_bytes()).context("save pending-enroll.txt")
    }

    pub fn insert_code(&mut self, code: BatchCode) {
        self.entries.insert(code.controller, code);
    }

    pub fn get(&self, controller: &EndpointId) -> Option<[u8; 16]> {
        self.code(controller).map(|c| c.token)
    }

    pub fn code(&self, controller: &EndpointId) -> Option<&BatchCode> { self.entries.get(controller) }

    pub fn remove(&mut self, controller: &EndpointId) -> bool {
        self.entries.remove(controller).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    fn peer(n: u8) -> EndpointId {
        SecretKey::from_bytes(&[n; 32]).public()
    }

    #[test]
    fn active_batch_persists_and_enforces_cap_expiry_and_idempotency() {
        let dir = std::env::temp_dir().join(format!("rc-batch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("batch-enroll.txt");

        let b = ActiveBatch {
            token: [0x42; 16],
            created_at: 1000,
            expires_at: 2000,
            max_devices: 2,
            enrolled: Vec::new(),
            in_flight: None,
            code_text: "rcb1sample".into(),
        };
        b.save(&path).unwrap();
        let mut loaded = ActiveBatch::load(&path).expect("load batch-enroll.txt");
        assert!(loaded == b);

        // Wrong token
        assert_eq!(loaded.try_redeem(peer(1), &[0x43; 16], 1500), Err(meet::REFUSE_BATCH_INVALID));
        // Expired
        assert_eq!(loaded.try_redeem(peer(1), &[0x42; 16], 2000), Err(meet::REFUSE_BATCH_EXPIRED));
        // Valid 1st & 2nd
        assert_eq!(loaded.try_redeem(peer(1), &[0x42; 16], 1500), Ok(true));
        assert_eq!(loaded.try_redeem(peer(2), &[0x42; 16], 1500), Ok(true));
        assert!(loaded.is_full());
        // Idempotent retry even when full
        assert_eq!(loaded.try_redeem(peer(1), &[0x42; 16], 1500), Ok(false));
        assert_eq!(loaded.try_redeem(peer(1), &[0x42; 16], 2100), Ok(false));
        assert_eq!(loaded.try_redeem(peer(3), &[0x42; 16], 2100), Err(meet::REFUSE_BATCH_EXPIRED));
        // 3rd device rejected as full
        assert_eq!(loaded.try_redeem(peer(3), &[0x42; 16], 1500), Err(meet::REFUSE_BATCH_FULL));

        loaded.save(&path).unwrap();
        let reloaded = ActiveBatch::load(&path).unwrap();
        assert_eq!(reloaded.enrolled, vec![peer(1), peer(2)]);

        let mut interrupted = reloaded;
        interrupted.in_flight = Some(peer(2));
        interrupted.save(&path).unwrap();
        let mut recovered = ActiveBatch::load(&path).unwrap();
        recovered.reconcile(&path, false).unwrap();
        assert_eq!(recovered.enrolled, vec![peer(1)]);
        assert!(ActiveBatch::load(&path).unwrap().in_flight.is_none());

        ActiveBatch::clear(&path).unwrap();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_enrolls_persist_and_delete_when_empty() {
        let dir = std::env::temp_dir().join(format!("rc-pending-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pending-enroll.txt");

        let mut p = PendingEnrolls::default();
        for (id, token) in [(peer(10), [0xAA; 16]), (peer(11), [0xBB; 16])] {
            p.insert_code(BatchCode { controller: id, token, find: rc_ident::conn_code::Find::Nowhere, addrs: vec![] });
        }
        p.save(&path).unwrap();
        assert!(path.exists());

        let mut loaded = PendingEnrolls::load(&path);
        assert_eq!(loaded.get(&peer(10)), Some([0xAA; 16]));
        assert_eq!(loaded.get(&peer(11)), Some([0xBB; 16]));

        assert!(loaded.remove(&peer(10)));
        loaded.save(&path).unwrap();
        assert!(path.exists());

        assert!(loaded.remove(&peer(11)));
        loaded.save(&path).unwrap();
        assert!(!path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
