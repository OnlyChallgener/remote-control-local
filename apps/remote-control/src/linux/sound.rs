//! Session-only PulseAudio streams. Never open the microphone or start a sound daemon.
use anyhow::{Context as _, Result, ensure};
use bytes::Bytes;
use iroh::endpoint::Connection;
use libpulse_binding::{
    callbacks::ListResult,
    context::{self, Context},
    def::BufferAttr,
    mainloop::standard::Mainloop,
    sample::{Format, Spec},
    stream::{self, FlagSet, PeekResult, SeekMode, Stream},
};
use rc_audio::{FRAME_SAMPLES, SAMPLE_RATE};
use rusty_opus::{Application, OpusEncoder};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(5);

// The simple PulseAudio API can block indefinitely even on a silent source.
// Drive the regular API on its owning worker, including during connection setup.
struct Pulse {
    stream: Stream,
    ctx: Context,
    mainloop: Mainloop,
}

fn step(mainloop: &mut Mainloop, ctx: &Context) -> Result<()> {
    ensure!(mainloop.iterate(false).is_success(), "PulseAudio loop stopped");
    ensure!(!matches!(ctx.get_state(), context::State::Failed | context::State::Terminated),
            "PulseAudio connection failed");
    Ok(())
}

fn pause(running: &impl Fn() -> bool, deadline: Instant) -> Result<()> {
    ensure!(running(), "audio stopped");
    ensure!(Instant::now() < deadline, "PulseAudio timed out");
    thread::sleep(POLL);
    Ok(())
}

impl Pulse {
    fn open(record: bool, channels: u8, running: &impl Fn() -> bool) -> Result<Self> {
        let deadline = Instant::now() + Duration::from_secs(3);
        ensure!(running(), "audio stopped");
        let mut mainloop = Mainloop::new().context("PulseAudio mainloop")?;
        let mut ctx = Context::new(&mainloop, "Remote Control").context("PulseAudio context")?;
        ctx.connect(None, context::FlagSet::NOAUTOSPAWN, None)?;
        while ctx.get_state() != context::State::Ready {
            pause(running, deadline)?;
            step(&mut mainloop, &ctx)?;
        }
        let spec = Spec { format: Format::S16le, channels, rate: SAMPLE_RATE };
        let name = if record { "Share system audio" } else { "Remote audio" };
        let stream = Stream::new(&mut ctx, name, &spec, None).context("PulseAudio stream")?;
        let mut p = Self { mainloop, ctx, stream };
        let frame = FRAME_SAMPLES as u32 * channels as u32 * 2;
        let attr = BufferAttr {
            maxlength: 5 * frame, tlength: 3 * frame, prebuf: frame, minreq: frame, fragsize: frame,
        };
        if record {
            p.stream.connect_record(Some("@DEFAULT_MONITOR@"), Some(&attr),
                                    FlagSet::DONT_MOVE | FlagSet::START_CORKED)?;
        } else {
            p.stream.connect_playback(None, Some(&attr), FlagSet::empty(), None, None)?;
        }
        while p.stream.get_state() != stream::State::Ready {
            pause(running, deadline)?;
            p.pump()?;
        }
        if record {
            // Fail closed if the server substituted a real input for the monitor.
            let index = p.stream.get_device_index().context("Missing monitor source")?;
            let monitor = Rc::new(Cell::new(false));
            let found = monitor.clone();
            let op = p.ctx.introspect().get_source_info_by_index(index, move |item| {
                if let ListResult::Item(source) = item {
                    found.set(source.monitor_of_sink.is_some());
                }
            });
            while op.get_state() == libpulse_binding::operation::State::Running {
                pause(running, deadline)?;
                p.pump()?;
            }
            ensure!(running() && monitor.get(), "No verified sound output monitor");
            p.stream.uncork(None);
            while p.stream.is_corked()? {
                pause(running, deadline)?;
                p.pump()?;
            }
        }
        Ok(p)
    }

    fn pump(&mut self) -> Result<()> {
        step(&mut self.mainloop, &self.ctx)?;
        ensure!(!matches!(self.stream.get_state(), stream::State::Failed | stream::State::Terminated),
                "PulseAudio stream failed");
        Ok(())
    }

    fn write(&mut self, data: &[u8], running: &impl Fn() -> bool) -> Result<()> {
        let deadline = Instant::now() + Duration::from_millis(250);
        while self.stream.writable_size().context("PulseAudio output")? < data.len() {
            pause(running, deadline)?;
            self.pump()?;
        }
        if running() {
            self.stream.write_copy(data, 0, SeekMode::Relative)?;
            self.pump()?;
        }
        Ok(())
    }
}

impl Drop for Pulse {
    fn drop(&mut self) {
        // Never drain old audio on mute.
        let _ = self.stream.disconnect();
        self.ctx.disconnect();
    }
}

pub fn capture(conn: Connection, stop: Arc<AtomicBool>, red: Arc<AtomicU8>) -> Result<JoinHandle<()>> {
    Ok(thread::Builder::new().name("linux-audio-share".into()).spawn(move || {
        if let Err(e) = record(&conn, &stop, &red)
            && !stop.load(Ordering::Acquire)
        {
            crate::log!("System audio unavailable: {e}");
        }
        stop.store(true, Ordering::Release);
    })?)
}

fn record(conn: &Connection, stop: &AtomicBool, red: &AtomicU8) -> Result<()> {
    let running = || !stop.load(Ordering::Acquire) && conn.close_reason().is_none();
    let mut opus = OpusEncoder::new(SAMPLE_RATE as i32, 2, Application::Audio)?;
    opus.bitrate_bps = 128000;
    let mut pulse = Pulse::open(true, 2, &running)?;
    let mut seq = 0u16;
    let mut samples = [0f32; FRAME_SAMPLES * 2];
    let mut raw = [0u8; FRAME_SAMPLES * 4];
    let mut filled = 0;
    let mut payload = [0u8; 1146];
    let mut encoder = crate::audio::red::RedEncoder::new();
    while running() {
        pulse.pump()?;
        match pulse.stream.peek()? {
            PeekResult::Empty => {
                thread::sleep(POLL);
                continue;
            }
            PeekResult::Hole(_) => filled = 0,
            PeekResult::Data(mut bytes) => {
                while !bytes.is_empty() && running() {
                    let n = (raw.len() - filled).min(bytes.len());
                    raw[filled..filled + n].copy_from_slice(&bytes[..n]);
                    bytes = &bytes[n..];
                    filled += n;
                    if filled < raw.len() {
                        continue;
                    }
                    filled = 0;
                    for (s, b) in samples.iter_mut().zip(raw.chunks_exact(2)) {
                        *s = i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.;
                    }
                    let n = opus.encode(&samples, FRAME_SAMPLES, &mut payload)?;
                    let limit = conn.max_datagram_size().unwrap_or(1150).min(crate::audio::red::MAX_RED_DATAGRAM);
                    let wire = encoder.encode_with_limit(seq, 2, &payload[..n], red.load(Ordering::Relaxed),
                                                         crate::stats::now_us() / 1000, limit);
                    if running() {
                        conn.send_datagram(Bytes::from(wire))?;
                    }
                    seq = seq.wrapping_add(1);
                }
            }
        }
        pulse.stream.discard()?;
    }
    Ok(())
}

/// A mute / unmute pair must invalidate queued packets even if the worker
/// has not yet woken up. Odd generations accept audio; even ones are muted.
#[derive(Default)]
pub struct Switch(AtomicU64);

impl Switch {
    pub fn ticket(&self) -> Option<u64> {
        let n = self.0.load(Ordering::Acquire);
        (n % 2 == 1).then_some(n)
    }

    pub fn set(&self, enabled: bool) {
        let _ = self.0.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            ((n % 2 == 1) != enabled).then_some(n.wrapping_add(1))
        });
    }

    fn fail(&self, ticket: u64) -> bool {
        self.0.compare_exchange(ticket, ticket.wrapping_add(1), Ordering::AcqRel, Ordering::Acquire).is_ok()
    }
}

pub fn playback(
    switch: Arc<Switch>,
    failed: impl Fn(String) + Send + 'static,
) -> Result<SyncSender<(u64, Bytes)>> {
    let (tx, rx) = mpsc::sync_channel::<(u64, Bytes)>(5);
    thread::Builder::new().name("linux-audio-output".into()).spawn(move || {
        let mut sink: Option<(u8, Pulse, rc_audio::Decoder)> = None;
        let mut last = None::<u16>;
        let mut pcm = [0f32; FRAME_SAMPLES * 2];
        let mut out = Vec::new();
        let mut active = None;
        loop {
            // During playback, wake even when a mute stops datagrams entirely.
            let packet = if sink.is_some() {
                rx.recv_timeout(Duration::from_millis(10))
            } else {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            let current = switch.ticket();
            if current != active {
                sink = None;
                last = None;
                active = current;
            }
            let (ticket, packet) = match packet {
                Ok((t, p)) if Some(t) == current => (t, p),
                Ok(_) | Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let running = || switch.ticket() == Some(ticket);
            let Some(frames) = rc_audio::audio_frames(&packet) else { continue };
            for f in frames {
                if !running() || last.is_some_and(|n| !matches!(f.seq.wrapping_sub(n), 1..=32767)) {
                    continue;
                }
                let result = (|| -> Result<()> {
                    if sink.as_ref().is_none_or(|(ch, _, _)| *ch != f.ch) {
                        sink = Some((f.ch, Pulse::open(false, f.ch, &running)?, rc_audio::Decoder::new(f.ch)?));
                    }
                    let (_, output, decoder) = sink.as_mut().unwrap();
                    let Ok(n) = decoder.decode(f.ch, &f.payload, &mut pcm) else { return Ok(()) };
                    rc_viewer::audio::pcm_f32_to_i16_le(&pcm[..n * f.ch as usize], &mut out);
                    output.write(&out, &running)?;
                    last = Some(f.seq);
                    Ok(())
                })();
                if let Err(e) = result {
                    sink = None;
                    if switch.fail(ticket) {
                        failed(format!("Audio playback unavailable: {e}"));
                    }
                    break;
                }
            }
        }
    })?;
    Ok(tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mute_invalidates_queued_data_and_late_errors() {
        let switch = Switch::default();
        assert!(switch.ticket().is_none());
        switch.set(true);
        let first = switch.ticket().unwrap();
        switch.set(false);
        switch.set(true);
        assert_ne!(switch.ticket(), Some(first));
        assert!(!switch.fail(first));
        assert!(switch.fail(switch.ticket().unwrap()));
        assert!(switch.ticket().is_none());
    }

    #[test]
    fn cancellation_precedes_audio_server_access() {
        assert!(Pulse::open(true, 2, &|| false).is_err());
        assert!(Pulse::open(false, 2, &|| false).is_err());
    }
}
