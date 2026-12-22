# WirelessBbr3: archived experiment (not built)

This is a verbatim snapshot of the proposed wireless loss shield and congestion
window/pacing floor derived from upstream 926b9ca. Neither the session transport
nor the lobby transport uses it. Both use the native noq-proto 1.4.0 Bbr3Config;
there is no setting, feature flag, or Cargo module enabling the archived file.

Do not restore the wrapper based on its stub tests alone. Before considering it:

- Exercise real BBRv3 callback order. Discard stale or absent RTT evidence, and
  do not clear persistent congestion or ECN on an ACK for older transmissions.
- Preserve native loss-episode accounting at thresholds across mixed batches
  (including zero-byte ACK-only losses and spurious-loss undo).
- Respect the native ProbeRTT drain and round completion, not a window-drop
  heuristic or fixed timer. Do not override recovery using stale max bandwidth.
- Compare native and experimental behavior in deterministic bidirectional traces
  and isolated end-to-end CI. Check the video bitrate under actual constrained links.

Original candidate SHA-256 (raw bytes):
f0ab954c5b0e7e5af393155b7a89520668145fa1bd93091d622d950ba0f3022d
