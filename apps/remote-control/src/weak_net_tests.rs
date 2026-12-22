//! Audio over a weak network: the plain single-packet `T_AUDIO` against the
//! adaptive `RedLevelCtrl` + `RedEncoder`, over Gilbert-Elliott burst loss,
//! jitter and reordering, and path-switch blackouts.

use std::collections::BTreeSet;

use bytes::Bytes;

use crate::audio::red::{RedEncoder, RedLevelCtrl, decode_audio_datagram};

/// Deterministic 64-bit Xorshift PRNG for 100% reproducible simulations.
struct XorShift64(u64);

impl XorShift64 {
    fn new(seed: u64) -> Self {
        Self(if seed == 0 {
            0x9E37_79B9_7F4A_7C15
        } else {
            seed
        })
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    fn range_usize(&mut self, lo: usize, hi_inclusive: usize) -> usize {
        lo + (self.next_u64() as usize) % (hi_inclusive - lo + 1)
    }

    fn range_i64(&mut self, lo: i64, hi_inclusive: i64) -> i64 {
        let span = (hi_inclusive - lo + 1) as u64;
        lo + (self.next_u64() % span) as i64
    }

    fn chance(&mut self, p: f64) -> bool {
        self.next_f64() < p
    }
}

const AUDIO_FRAME_MS: u64 = 20;

#[derive(Clone, Copy)]
struct PacketImpairment {
    payload_len: usize,
    dropped: bool,
    arrival_ms: u64,
    path_switch_before_send: bool,
}

#[derive(Clone, Copy, Default)]
struct AudioSimMetrics {
    frames_sent: usize,
    frames_delivered_clean: usize,
    plc_glitches: usize,
    max_consecutive_plc: usize,
    wire_bytes_sent: usize,
}

impl AudioSimMetrics {
    fn overhead_pct_vs(&self, baseline: &Self) -> f64 {
        if baseline.wire_bytes_sent == 0 {
            return 0.0;
        }
        ((self.wire_bytes_sent as f64 - baseline.wire_bytes_sent as f64)
            / baseline.wire_bytes_sent as f64)
            * 100.0
    }

    fn plc_reduction_pct_vs(&self, baseline: &Self) -> f64 {
        if baseline.plc_glitches == 0 {
            return 0.0;
        }
        ((baseline.plc_glitches as f64 - self.plc_glitches as f64) / baseline.plc_glitches as f64)
            * 100.0
    }
}

#[derive(Clone, Copy)]
struct GilbertElliott {
    p_gb: f64,
    p_bg: f64,
    l_g: f64,
    l_b: f64,
}

fn generate_gilbert_elliott_trace(
    rng: &mut XorShift64,
    num_frames: usize,
    ge: GilbertElliott,
    base_delay_ms: i64,
    jitter_pm_ms: i64,
) -> Vec<PacketImpairment> {
    let mut in_bad = false;
    let mut trace = Vec::with_capacity(num_frames);

    for i in 0..num_frames {
        if in_bad {
            if rng.chance(ge.p_bg) {
                in_bad = false;
            }
        } else if rng.chance(ge.p_gb) {
            in_bad = true;
        }

        let loss_p = if in_bad { ge.l_b } else { ge.l_g };
        let dropped = rng.chance(loss_p);
        let jitter = if jitter_pm_ms > 0 {
            rng.range_i64(-jitter_pm_ms, jitter_pm_ms)
        } else {
            0
        };
        let delay_ms = (base_delay_ms + jitter).max(0) as u64;
        let send_ms = (i as u64) * AUDIO_FRAME_MS;

        trace.push(PacketImpairment {
            payload_len: rng.range_usize(120, 180),
            dropped,
            arrival_ms: send_ms + delay_ms,
            path_switch_before_send: false,
        });
    }
    trace
}

fn generate_path_switch_trace(
    rng: &mut XorShift64,
    num_frames: usize,
    switches: usize,
    switch_interval_frames: usize,
    first_switch_frame: usize,
) -> Vec<PacketImpairment> {
    let mut trace = Vec::with_capacity(num_frames);
    for i in 0..num_frames {
        let send_ms = (i as u64) * AUDIO_FRAME_MS;
        let delay_ms = rng.range_i64(10, 15) as u64;
        trace.push(PacketImpairment {
            payload_len: rng.range_usize(120, 180),
            dropped: false,
            arrival_ms: send_ms + delay_ms,
            path_switch_before_send: false,
        });
    }

    for s in 0..switches {
        let idx = first_switch_frame + s * switch_interval_frames;
        assert!(idx + 2 < num_frames);
        trace[idx].path_switch_before_send = true;
        trace[idx].dropped = true;
        trace[idx + 1].dropped = true;
    }

    trace
}

/// Simulates the sender (`RedEncoder` + optional `RedLevelCtrl`) and receiver
/// (pending seqs + `expected_seq`, like `audio/wasapi.rs`) over
/// an exact deterministic `trace`.
fn run_audio_sim(
    trace: &[PacketImpairment],
    adaptive_red: bool,
    playout_buffer_ms: u64,
) -> AudioSimMetrics {
    let num_frames = trace.len();
    let mut enc = RedEncoder::new();
    let mut ctrl = RedLevelCtrl::new();

    // Datagrams queued in flight: (arrival_ms, seq_for_report, was_dropped, bytes)
    let mut in_flight: Vec<(u64, usize, Bytes)> = Vec::with_capacity(num_frames);
    let mut wire_bytes_sent = 0usize;

    // Receiver report window (100 ms = 5 frames) tracking transport packet arrivals.
    let mut win_expected = 0u32;
    let mut win_lost = 0u32;
    let mut win_cur_run = 0u8;
    let mut win_max_run = 0u8;

    for (i, imp) in trace.iter().enumerate() {
        let send_ms = (i as u64) * AUDIO_FRAME_MS;
        if adaptive_red {
            if imp.path_switch_before_send {
                ctrl.on_path_change(send_ms);
            } else {
                ctrl.tick(send_ms);
            }
        }

        let level = if adaptive_red { ctrl.level() } else { 0 };
        let payload = vec![(i & 0xFF) as u8; imp.payload_len];
        let pkt = enc.encode((i & 0xFFFF) as u16, 2, &payload, level, send_ms);
        wire_bytes_sent += pkt.len();

        if !imp.dropped {
            in_flight.push((imp.arrival_ms, i, Bytes::from(pkt)));
        }

        // Simulated 100 ms receiver loss report back to sender.
        win_expected += 1;
        if imp.dropped {
            win_lost += 1;
            win_cur_run = win_cur_run.saturating_add(1);
            win_max_run = win_max_run.max(win_cur_run);
        } else {
            win_cur_run = 0;
        }
        if adaptive_red && win_expected == 5 {
            ctrl.on_report(win_expected, win_lost, win_max_run, send_ms + AUDIO_FRAME_MS);
            win_expected = 0;
            win_lost = 0;
            win_cur_run = 0;
            win_max_run = 0;
        }
    }

    // Sort arrivals chronologically to model out-of-order network delivery.
    in_flight.sort_by_key(|(arr_ms, seq_idx, _)| (*arr_ms, *seq_idx));

    let mut pending = BTreeSet::new();
    let mut expected_seq: i64 = 0;
    let mut last_rx: Option<(u16, i64)> = None;

    let mut frames_delivered_clean = 0usize;
    let mut plc_glitches = 0usize;
    let mut cur_plc_run = 0usize;
    let mut max_consecutive_plc = 0usize;

    let mut rx_cursor = 0usize;

    for play_idx in 0..num_frames {
        let play_deadline_ms = (play_idx as u64) * AUDIO_FRAME_MS + playout_buffer_ms;

        // Deliver all datagrams arriving on or before this frame's playout deadline.
        while rx_cursor < in_flight.len() && in_flight[rx_cursor].0 <= play_deadline_ms {
            let datagram = &in_flight[rx_cursor].2;
            rx_cursor += 1;
            let frames = decode_audio_datagram(datagram).expect("valid audio datagram");
            for f in frames {
                let u_seq = match last_rx {
                    None => {
                        last_rx = Some((f.seq, f.seq as i64));
                        f.seq as i64
                    }
                    Some((prev_u16, prev_u)) => {
                        let diff = f.seq.wrapping_sub(prev_u16) as i16 as i64;
                        let val = prev_u + diff;
                        if diff > 0 {
                            last_rx = Some((f.seq, val));
                        }
                        val
                    }
                };

                if u_seq >= expected_seq {
                    pending.insert(u_seq);
                }
            }
        }

        if pending.remove(&expected_seq) {
            frames_delivered_clean += 1;
            cur_plc_run = 0;
        } else {
            plc_glitches += 1;
            cur_plc_run += 1;
            max_consecutive_plc = max_consecutive_plc.max(cur_plc_run);
        }
        expected_seq += 1;
    }

    AudioSimMetrics {
        frames_sent: num_frames,
        frames_delivered_clean,
        plc_glitches,
        max_consecutive_plc,
        wire_bytes_sent,
    }
}

#[test]
fn suite1_audio_weak_network_brutal_comparison() {
    let mut rng = XorShift64::new(0xA0D1_0BAD_CAFE_0001);

    let scenarios: Vec<(&str, Vec<PacketImpairment>, u64)> = vec![
        (
            "1. Clean LAN (0% loss, 2ms jitter)",
            generate_gilbert_elliott_trace(
                &mut rng,
                1500,
                GilbertElliott {
                    p_gb: 0.0,
                    p_bg: 1.0,
                    l_g: 0.0,
                    l_b: 0.0,
                },
                10,
                2,
            ),
            80,
        ),
        (
            "2. Phone Hotspot (5% loss, 20ms jitter)",
            generate_gilbert_elliott_trace(
                &mut rng,
                1500,
                GilbertElliott {
                    p_gb: 0.0,
                    p_bg: 1.0,
                    l_g: 0.05,
                    l_b: 0.05,
                },
                30,
                20,
            ),
            100,
        ),
        (
            "3. Elevator/Subway Burst (~15% loss, L~1.8, 35ms jit)",
            generate_gilbert_elliott_trace(
                &mut rng,
                1500,
                GilbertElliott {
                    p_gb: 0.085,
                    p_bg: 0.55,
                    l_g: 0.025,
                    l_b: 0.95,
                },
                35,
                35,
            ),
            110,
        ),
        (
            "4. Hellish Wi-Fi (~25% severe burst, heavy reorder)",
            generate_gilbert_elliott_trace(
                &mut rng,
                1500,
                GilbertElliott {
                    p_gb: 0.17,
                    p_bg: 0.55,
                    l_g: 0.04,
                    l_b: 0.95,
                },
                35,
                35,
            ),
            110,
        ),
        (
            "5. Path-Switch Storm (10x 40ms blackout)",
            generate_path_switch_trace(&mut rng, 1500, 10, 120, 100),
            65,
        ),
    ];

    println!();
    println!("==============================================================================================================");
    println!("SUITE 1: AUDIO WEAK-NETWORK BRUTAL COMPARISON (Baseline Single T_AUDIO vs Upgraded Adaptive RED)");
    println!("==============================================================================================================");
    println!(
        "{:<50} | {:>9} | {:>9} | {:>8} | {:>7} | {:>7} | {:>9}",
        "Scenario", "Base PLC", "Upg PLC", "PLC Cut", "MaxRunB", "MaxRunU", "Wire Ovhd"
    );
    println!("{}", "-".repeat(110));

    let mut results = Vec::new();
    for (name, trace, playout_ms) in &scenarios {
        let base = run_audio_sim(trace, false, *playout_ms);
        let upg = run_audio_sim(trace, true, *playout_ms);
        println!(
            "{:<50} | {:>9} | {:>9} | {:>7.1}% | {:>7} | {:>7} | {:>+8.2}%",
            name,
            base.plc_glitches,
            upg.plc_glitches,
            upg.plc_reduction_pct_vs(&base),
            base.max_consecutive_plc,
            upg.max_consecutive_plc,
            upg.overhead_pct_vs(&base),
        );
        results.push((name, base, upg));
    }
    println!("==============================================================================================================");

    // 1. Clean LAN: 0.00% overhead, 0 glitches for both.
    let (_, ref b1, ref u1) = results[0];
    assert_eq!(b1.frames_sent, 1500);
    assert_eq!(u1.frames_sent, 1500);
    assert_eq!(u1.wire_bytes_sent, b1.wire_bytes_sent, "Clean LAN must have 0% RED overhead");
    assert_eq!(b1.plc_glitches, 0);
    assert_eq!(u1.plc_glitches, 0);
    assert_eq!(u1.frames_delivered_clean, 1500);

    // 2. Phone Hotspot (5% random loss + 20ms jitter): >= 85% PLC glitch reduction.
    let (_, ref b2, ref u2) = results[1];
    assert!(b2.plc_glitches >= 45, "Expected substantial baseline glitches, got {}", b2.plc_glitches);
    assert!(
        u2.plc_reduction_pct_vs(b2) >= 85.0,
        "Hotspot PLC reduction {:.2}% < 85% (base={}, upg={})",
        u2.plc_reduction_pct_vs(b2),
        b2.plc_glitches,
        u2.plc_glitches
    );

    // 3. Elevator / Subway Burst (~15% loss, mean burst ~1.8): >= 70% PLC glitch reduction.
    let (_, ref b3, ref u3) = results[2];
    assert!(b3.plc_glitches >= 150, "Expected >=150 baseline glitches, got {}", b3.plc_glitches);
    assert!(
        u3.plc_reduction_pct_vs(b3) >= 70.0,
        "Elevator burst PLC reduction {:.2}% < 70% (base={}, upg={})",
        u3.plc_reduction_pct_vs(b3),
        b3.plc_glitches,
        u3.plc_glitches
    );

    // 4. Hellish Wi-Fi (~25% severe burst loss): >= 60% PLC glitch reduction.
    let (_, ref b4, ref u4) = results[3];
    assert!(b4.plc_glitches >= 280, "Expected >=280 baseline glitches, got {}", b4.plc_glitches);
    assert!(
        u4.plc_reduction_pct_vs(b4) >= 60.0,
        "Hellish Wi-Fi PLC reduction {:.2}% < 60% (base={}, upg={})",
        u4.plc_reduction_pct_vs(b4),
        b4.plc_glitches,
        u4.plc_glitches
    );

    // 5. Direct <-> Relay Path-Switch Blackout Storm: 20 glitches baseline -> 0 glitches upgraded.
    let (_, ref b5, ref u5) = results[4];
    assert_eq!(b5.plc_glitches, 20, "Baseline should drop 2 frames per switch * 10 switches");
    assert_eq!(u5.plc_glitches, 0, "Upgraded on_path_change() boost must achieve 0 glitches");
    assert_eq!(u5.frames_delivered_clean, 1500);
}
