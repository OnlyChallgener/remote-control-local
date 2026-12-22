//! Diverts packets matching a WinDivert filter through a simulated
//! bottleneck link (see `link`) and puts them back. Needs Administrator and
//! WinDivert 2.x (`WinDivert.dll` and `WinDivert64.sys` next to the exe).

mod link;

use std::{
    ffi::{CString, c_void},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use clap::Parser;
use link::{Counters, Link, LinkConfig};

#[derive(Parser)]
#[command(about = "Bottleneck link emulator on WinDivert, for testing on a LAN")]
struct Cli {
    /// WinDivert filter, e.g. "outbound and udp and ip.DstAddr == 192.168.1.19".
    #[arg(long)]
    filter: String,
    /// Exit after this many seconds.
    #[arg(long, default_value_t = 300.0)]
    seconds: f64,
    #[arg(long)]
    rate_mbps: Option<f64>,
    /// "<mbps>:<secs>,...", cycling; instead of --rate-mbps.
    #[arg(long)]
    schedule: Option<String>,
    /// FIFO buffer duration; not used with --policer-burst-bytes.
    #[arg(long, default_value_t = 200.0)]
    queue_ms: f64,
    /// Use a token bucket instead of a FIFO. Burst must fit the largest matched packet.
    #[arg(long)]
    policer_burst_bytes: Option<std::num::NonZeroUsize>,
    /// Replay the same loss/hiccup decisions for the same input trace.
    #[arg(long)]
    seed: Option<u64>,
    #[arg(long, default_value_t = 0.0)]
    delay_ms: f64,
    /// Percent of packets that start a loss event.
    #[arg(long, default_value_t = 0.0)]
    loss: f64,
    /// Packets dropped per loss event.
    #[arg(long, default_value_t = 1)]
    loss_burst: u32,
    /// Seconds between hiccups (±20%); 0 for none.
    #[arg(long, default_value_t = 0.0)]
    hiccup_every: f64,
    #[arg(long, default_value_t = 400.0)]
    hiccup_ms: f64,
    #[arg(long, default_value_t = 0.05)]
    hiccup_factor: f64,
    #[arg(long, default_value_t = 1.8)]
    catchup_factor: f64,
    /// Print a line of counters every second.
    #[arg(long)]
    stats: bool,
    /// Print each new flow (protocol, destination) as it is first seen.
    #[arg(long)]
    dump: bool,
    #[arg(long)]
    dll: Option<PathBuf>,
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct Addr([u8; 80]);

type Handle = isize;
const INVALID: Handle = -1;
const MAX_PACKET: usize = 65_535;

struct Api {
    open: unsafe extern "system" fn(*const i8, i32, i16, u64) -> Handle,
    recv: unsafe extern "system" fn(Handle, *mut c_void, u32, *mut u32, *mut Addr) -> i32,
    send: unsafe extern "system" fn(Handle, *const c_void, u32, *mut u32, *const Addr) -> i32,
    shutdown: unsafe extern "system" fn(Handle, i32) -> i32,
    close: unsafe extern "system" fn(Handle) -> i32,
}

impl Api {
    fn load(path: PathBuf) -> Result<Api> {
        let lib = unsafe { libloading::Library::new(&path) }.with_context(|| format!("loading {}", path.display()))?;
        let lib: &'static libloading::Library = Box::leak(Box::new(lib));
        unsafe {
            Ok(Api {
                open: *lib.get(b"WinDivertOpen\0")?,
                recv: *lib.get(b"WinDivertRecv\0")?,
                send: *lib.get(b"WinDivertSend\0")?,
                shutdown: *lib.get(b"WinDivertShutdown\0")?,
                close: *lib.get(b"WinDivertClose\0")?,
            })
        }
    }
}

#[link(name = "winmm")]
unsafe extern "system" {
    fn timeBeginPeriod(ms: u32) -> u32;
}

fn schedule(cli: &Cli) -> Result<Vec<(f64, Duration)>> {
    if let Some(s) = &cli.schedule {
        s.split(',')
            .map(|p| {
                let (m, secs) = p.split_once(':').ok_or_else(|| anyhow!("bad schedule step {p:?}"))?;
                Ok((m.trim().parse::<f64>()? * 1e6, Duration::from_secs_f64(secs.trim().parse()?)))
            })
            .collect()
    } else {
        let m = cli.rate_mbps.ok_or_else(|| anyhow!("give --rate-mbps or --schedule"))?;
        Ok(vec![(m * 1e6, Duration::from_secs(1))])
    }
}

/// "udp 192.168.1.19:5000" for an IPv4 or IPv6 packet.
fn flow(p: &[u8]) -> Option<String> {
    let (proto, ip, rest): (u8, std::net::IpAddr, &[u8]) = match p.first()? >> 4 {
        4 if p.len() >= 20 => {
            let ihl = (p[0] & 0xf) as usize * 4;
            (p[9], <[u8; 4]>::try_from(&p[16..20]).ok()?.into(), p.get(ihl..)?)
        }
        6 if p.len() >= 40 => (p[6], <[u8; 16]>::try_from(&p[24..40]).ok()?.into(), &p[40..]),
        _ => return None,
    };
    let name = match proto {
        6 => "tcp",
        17 => "udp",
        1 | 58 => "icmp",
        _ => "other",
    };
    let port = if matches!(proto, 6 | 17) && rest.len() >= 4 { u16::from_be_bytes([rest[2], rest[3]]) } else { 0 };
    Some(format!("{name} {}", std::net::SocketAddr::new(ip, port)))
}

#[derive(Default)]
struct Reinjection {
    ok: u64,
    ok_bytes: u64,
    fail: u64,
    fail_bytes: u64,
}

impl Reinjection {
    fn record(&mut self, len: usize, ok: bool) {
        if ok {
            self.ok += 1;
            self.ok_bytes += len as u64;
        } else {
            self.fail += 1;
            self.fail_bytes += len as u64;
        }
    }
}

struct Stage {
    number: usize,
    start: Duration,
    end: Duration,
    bps: f64,
    before: Counters,
    after: Counters,
    sends: Reinjection,
}

impl Stage {
    fn print(self, seed: u64, filter: &str) {
        let (a, b, s) = (self.before, self.after, self.sends);
        println!(
            concat!("netshape_stage stage={} start_ms={:.3} end_ms={:.3} window_ms={:.3} seed={} ",
                "direction_filter={:?} rate_mbps={} matched_B={} dequeued_B={} ",
                "reinjected_ok={} reinjected_ok_B={} reinjected_fail={} reinjected_fail_B={} ",
                "queue_drops={} queue_drop_B={} loss_drops={} loss_drop_B={} policer_drops={} policer_drop_B={}"),
            self.number, self.start.as_secs_f64() * 1000.0, self.end.as_secs_f64() * 1000.0,
            (self.end - self.start).as_secs_f64() * 1000.0, seed, filter, self.bps / 1e6,
            b.in_bytes - a.in_bytes, b.out_bytes - a.out_bytes, s.ok, s.ok_bytes, s.fail, s.fail_bytes,
            b.dropped_queue - a.dropped_queue, b.dropped_queue_bytes - a.dropped_queue_bytes,
            b.dropped_loss - a.dropped_loss, b.dropped_loss_bytes - a.dropped_loss_bytes,
            b.dropped_policer - a.dropped_policer, b.dropped_policer_bytes - a.dropped_policer_bytes,
        );
    }
}

// Both workers timestamp events under the same lock. Split model service at each
// schedule boundary, even when no packet or stats poll occurs in that interval.
struct Run<T, F> {
    link: Link<T>,
    emit: F,
    scheduled: bool,
    number: usize,
    start: Duration,
    before: Counters,
    sends: Reinjection,
}

impl<T, F: FnMut(Stage)> Run<T, F> {
    fn new(link: Link<T>, scheduled: bool, emit: F) -> Self {
        Self { link, emit, scheduled, number: 0, start: Duration::ZERO, before: Counters::default(), sends: Reinjection::default() }
    }

    fn close_stage(&mut self, end: Duration) {
        self.link.advance(end);
        let steps = &self.link.cfg.schedule;
        (self.emit)(Stage {
            number: self.number, start: self.start, end, bps: steps[self.number % steps.len()].0,
            before: self.before, after: self.link.counters, sends: std::mem::take(&mut self.sends),
        });
        self.before = self.link.counters;
        self.start = end;
        self.number += 1;
    }

    fn at(&mut self, t: Duration) -> &mut Link<T> {
        let n = self.link.cfg.schedule.len();
        while self.scheduled {
            let end = self.start + self.link.cfg.schedule[self.number % n].1;
            if end > t { break; }
            self.close_stage(end);
        }
        &mut self.link
    }

    fn finish(&mut self, t: Duration) {
        self.at(t);
        if self.start < t { self.close_stage(t); }
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let steps = schedule(&cli)?;
    if steps.is_empty() || steps.iter().any(|s| !s.0.is_finite() || s.0 <= 0.0 || s.1.is_zero()) {
        bail!("rates and durations must be positive");
    }
    let burst = cli.policer_burst_bytes.map(|v| v.get());
    let cfg = LinkConfig {
        schedule: steps,
        policer_burst: burst,
        queue: Duration::from_secs_f64(cli.queue_ms / 1000.0),
        delay: Duration::from_secs_f64(cli.delay_ms / 1000.0),
        loss: cli.loss / 100.0 / cli.loss_burst.max(1) as f64,
        loss_burst: cli.loss_burst.max(1),
        hiccup_every: (cli.hiccup_every > 0.0).then(|| Duration::from_secs_f64(cli.hiccup_every)),
        hiccup: Duration::from_secs_f64(cli.hiccup_ms / 1000.0),
        hiccup_factor: cli.hiccup_factor,
        catchup_factor: cli.catchup_factor,
    };
    if burst.is_some() && (cfg.hiccup_every.is_some_and(|d| d.is_zero())
        || [cfg.hiccup_factor, cfg.catchup_factor].iter().any(|n| !n.is_finite() || *n < 0.0)) {
        bail!("policer hiccup interval must be at least 1 ns when enabled; rate factors must be finite and nonnegative");
    }
    let dll = match &cli.dll {
        Some(p) => p.clone(),
        None => std::env::current_exe()?.with_file_name("WinDivert.dll"),
    };
    let api = Arc::new(Api::load(dll)?);
    let filter = CString::new(cli.filter.clone())?;
    let h = unsafe { (api.open)(filter.as_ptr(), 0, 0, 0) };
    if h == INVALID {
        let e = std::io::Error::last_os_error();
        let why = match e.raw_os_error() {
            Some(5) => " (run as Administrator)",
            Some(87) => " (bad filter)",
            Some(577) => " (driver signature rejected)",
            Some(2) => " (WinDivert64.sys not next to the DLL)",
            _ => "",
        };
        bail!("WinDivertOpen: {e}{why}");
    }
    unsafe { timeBeginPeriod(1) };

    let seed = cli.seed.unwrap_or_else(|| fastrand::u64(..));
    let direction_filter = cli.filter;
    let mode = if burst.is_some() { "policer" } else { "fifo" };
    println!(
        concat!("netshape_run seed={seed} mode={mode} direction_filter={filter:?} schedule_bps_duration={steps:?} ",
            "requested_ms={ms} burst_B={burst} fifo_queue_ms={queue} delay_ms={delay} loss_pct={loss} ",
            "loss_burst={loss_burst} hiccup_every_s={every} hiccup_ms={hiccup} hiccup_factor={hf} catchup_factor={cf}"),
        seed=seed, mode=mode, filter=direction_filter, steps=cfg.schedule, ms=cli.seconds * 1000.0,
        burst=burst.unwrap_or(0), queue=cli.queue_ms, delay=cli.delay_ms, loss=cli.loss,
        loss_burst=cfg.loss_burst, every=cli.hiccup_every, hiccup=cli.hiccup_ms, hf=cli.hiccup_factor, cf=cli.catchup_factor,
    );
    let run = Arc::new(Mutex::new(Run::new(Link::<(Vec<u8>, Addr)>::new(cfg, seed), cli.schedule.is_some(),
        move |s: Stage| s.print(seed, &direction_filter))));
    let start = Instant::now();
    let done = Arc::new(AtomicBool::new(false));

    let rx = {
        let (api, run, done, dump) = (api.clone(), run.clone(), done.clone(), cli.dump);
        std::thread::spawn(move || {
            let mut buf = vec![0u8; MAX_PACKET];
            let (mut max_packet, mut last_rx) = (0, Duration::ZERO);
            let mut flows = std::collections::HashSet::new();
            while !done.load(Ordering::Relaxed) {
                let mut addr = Addr([0; 80]);
                let mut len = 0u32;
                let ok = unsafe { (api.recv)(h, buf.as_mut_ptr().cast(), buf.len() as u32, &mut len, &mut addr) };
                if ok == 0 {
                    if done.load(Ordering::Relaxed) {
                        break;
                    }
                    eprintln!("WinDivertRecv: {}", std::io::Error::last_os_error());
                    continue;
                }
                let n = len as usize;
                if dump && let Some(f) = flow(&buf[..n]) && flows.insert(f.clone()) {
                    println!("{:6.1}s new flow {f}", start.elapsed().as_secs_f64());
                }
                let pkt = buf[..n].to_vec();
                let mut run = run.lock().unwrap();
                last_rx = start.elapsed();
                run.at(last_rx).push(last_rx, (pkt, addr), n);
                max_packet = max_packet.max(n);
            }
            (max_packet, last_rx)
        })
    };

    let end = Duration::from_secs_f64(cli.seconds);
    let mut last_stats = Duration::ZERO;
    let mut prev = link::Counters::default();
    let stopped = loop {
        let (t, ready) = {
            let mut run = run.lock().unwrap();
            let t = start.elapsed();
            if t >= end { break t; }
            (t, run.at(t).pop_ready(t))
        };
        for (pkt, addr) in ready {
            let mut sent = 0u32;
            let ok = unsafe { (api.send)(h, pkt.as_ptr().cast(), pkt.len() as u32, &mut sent, &addr) } != 0;
            if !ok {
                eprintln!("WinDivertSend: {}", std::io::Error::last_os_error());
            } else if sent as usize != pkt.len() {
                eprintln!("WinDivertSend: sent {sent} of {} bytes", pkt.len());
            }
            let mut run = run.lock().unwrap();
            run.at(start.elapsed());
            run.sends.record(pkt.len(), ok && sent as usize == pkt.len());
        }
        if cli.stats && t - last_stats >= Duration::from_secs(1) {
            let run = run.lock().unwrap();
            let l = &run.link;
            let c = l.counters;
            let secs = (t - last_stats).as_secs_f64();
            println!(
                "{:6.1}s rate {:5.1} Mbps{} | in {:4} pkts {:5.1} Mbps, out {:5.1} Mbps | dropped queue {} loss {} policer {} | queue {:4.0} ms",
                t.as_secs_f64(),
                l.nominal(t) / 1e6,
                if l.in_hiccup() { " HICCUP" } else { "" },
                c.in_pkts - prev.in_pkts,
                (c.in_bytes - prev.in_bytes) as f64 * 8.0 / secs / 1e6,
                (c.out_bytes - prev.out_bytes) as f64 * 8.0 / secs / 1e6,
                c.dropped_queue - prev.dropped_queue,
                c.dropped_loss - prev.dropped_loss,
                c.dropped_policer - prev.dropped_policer,
                l.queue_ms(),
            );
            prev = c;
            last_stats = t;
        }
        std::thread::sleep(Duration::from_micros(500));
    };
    done.store(true, Ordering::Relaxed);
    unsafe { (api.shutdown)(h, 3) };
    let received = rx.join();
    unsafe { (api.close)(h) };
    let (max_packet, last_rx) = received.map_err(|_| anyhow!("packet receiver panicked"))?;
    run.lock().unwrap().finish(stopped.max(last_rx));
    if let Some(cap) = burst && max_packet > cap {
        bail!("invalid policer run: burst {cap} B < largest matched packet {max_packet} B");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_run_is_one_stage_but_an_explicit_single_step_schedule_repeats() {
        for scheduled in [false, true] {
            let mut windows = Vec::new();
            let cfg = LinkConfig::fixed(1e6);
            let mut run = Run::new(Link::<()>::new(cfg, 1), scheduled, |s: Stage| windows.push(s.end - s.start));
            run.finish(Duration::from_millis(2250));
            let expected = if scheduled { vec![1000, 1000, 250] } else { vec![2250] };
            assert_eq!(windows, expected.into_iter().map(Duration::from_millis).collect::<Vec<_>>());
        }
    }

    #[test]
    fn stage_accounting_splits_idle_boundaries_service_and_reinjection() {
        let ms = Duration::from_millis;
        let mut cfg = LinkConfig::fixed(8e6);
        cfg.schedule = vec![(8e6, ms(10)), (4e6, ms(10))];
        cfg.delay = ms(11);
        let mut rows = Vec::new();
        let mut run = Run::new(Link::new(cfg, 0), true, |row| rows.push(row));
        assert!(run.at(ms(9)).push(ms(9), 1, 1500));
        assert_eq!(run.at(ms(23)).pop_ready(ms(23)), vec![1]);
        run.sends.record(1500, true);
        assert!(run.at(ms(24)).push(ms(24), 2, 1000));
        assert_eq!(run.at(ms(36)).pop_ready(ms(36)), vec![2]);
        run.sends.record(1000, false);
        run.finish(ms(45));
        assert_eq!(rows.len(), 5);
        let counts: Vec<_> = rows.iter().map(|r| (
            r.start, r.end, r.after.in_bytes - r.before.in_bytes, r.after.out_bytes - r.before.out_bytes,
            r.sends.ok_bytes, r.sends.fail_bytes,
        )).collect();
        assert_eq!(counts, vec![
            (ms(0), ms(10), 1500, 0, 0, 0), (ms(10), ms(20), 0, 1500, 0, 0),
            (ms(20), ms(30), 1000, 1000, 1500, 0), (ms(30), ms(40), 0, 0, 0, 1000),
            (ms(40), ms(45), 0, 0, 0, 0),
        ]);
        assert_eq!((rows[2].sends.ok, rows[3].sends.fail), (1, 1));
    }
}
