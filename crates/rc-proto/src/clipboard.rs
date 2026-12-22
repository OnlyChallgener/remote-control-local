//! Clipboard stream framing and causal ordering. Payload policy belongs to each endpoint.

use crate::proto::STREAM_CLIPBOARD;

/// Encodes the 14-byte unidirectional clipboard stream header.
pub fn encode_stream_header(seq: u32, seen: u32, format: u8, len: u32) -> [u8; 14] {
    let mut head = [0u8; 14];
    head[0] = STREAM_CLIPBOARD;
    head[1..5].copy_from_slice(&seq.to_be_bytes());
    head[5..9].copy_from_slice(&seen.to_be_bytes());
    head[9] = format;
    head[10..14].copy_from_slice(&len.to_be_bytes());
    head
}

/// Decodes the 13-byte header following the leading `STREAM_CLIPBOARD` kind byte.
pub fn decode_stream_header(head: &[u8; 13]) -> (u32, u32, u8, usize) {
    let seq = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let seen = u32::from_be_bytes([head[4], head[5], head[6], head[7]]);
    let format = head[8];
    let len = u32::from_be_bytes([head[9], head[10], head[11], head[12]]) as usize;
    (seq, seen, format, len)
}

/// Causal ordering state machine for bidirectional clipboard sync.
///
/// Each side numbers its own copies starting at 1 and tags each copy with
/// the latest remote `seq` it had heard of (`seen`). When both sides copy
/// concurrently, the host wins so both sides converge.
#[derive(Debug, Clone)]
pub struct ClipOrder {
    host: bool,
    local: u32,
    local_seen: u32,
    remote: u32,
    applied: u32,
}

impl ClipOrder {
    pub fn new(host: bool) -> Self {
        Self { host, local: 0, local_seen: 0, remote: 0, applied: 0 }
    }

    /// Numbers a new local copy and returns `(seq, seen)`.
    pub fn local_copy(&mut self) -> (u32, u32) {
        self.local = self.local.saturating_add(1);
        self.local_seen = self.remote;
        (self.local, self.local_seen)
    }

    /// Rolls back the last numbered copy if it could not be offered.
    pub fn unsent(&mut self) {
        self.local = self.local.saturating_sub(1);
    }

    /// Records that the peer announced or started sending copy `seq`.
    pub fn heard(&mut self, seq: u32) {
        self.remote = self.remote.max(seq);
    }

    /// Whether remote copy `seq` can still win (if false, stop receiving it early).
    pub fn wanted(&self, seq: u32) -> bool {
        seq >= self.remote && seq > self.applied && self.local_seen < seq
    }

    /// Decides whether a fully received remote copy `(seq, seen)` should be applied.
    pub fn apply(&mut self, seq: u32, seen: u32) -> bool {
        self.heard(seq);
        let ok = self.wanted(seq) && (seen >= self.local || !self.host);
        if ok {
            self.applied = seq;
        }
        ok
    }
}
