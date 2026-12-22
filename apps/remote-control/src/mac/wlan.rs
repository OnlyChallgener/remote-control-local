//! macOS: Wi-Fi background scans are the system's business; nothing to hold.

/// Held while streaming (Windows turns off WLAN background scans).
pub struct LowLatency;

impl LowLatency {
    pub fn enter() -> Self {
        LowLatency
    }
}
