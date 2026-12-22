//! Two deliberately distinct portal flows: ScreenCast alone for viewing, or
//! RemoteDesktop owning a combined session and all of its persistence options.
use std::{
    collections::BTreeSet,
    fs, io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::PathBuf,
    sync::{Arc, atomic::{AtomicBool, Ordering}},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use ashpd::desktop::{
    PersistMode, Session, SessionPortal,
    clipboard::Clipboard,
    remote_desktop::{Axis, DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions},
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType, Stream},
};
use futures_util::StreamExt;
use tokio::time::{sleep, timeout};

use super::{Job, Login, capture, clipboard};
use crate::{host::Input, input::{Event, translate}};

/// A portal token is single-use, scoped to one kind of local grant. It is not
/// remote-device authentication and never skips the app's per-session prompt.
struct Restore(PathBuf);

impl Restore {
    fn new(scope: &str) -> Self {
        Self(crate::service::user_data_dir().join(format!("portal-{scope}.token")))
    }

    fn metadata(&self) -> Result<Option<fs::Metadata>> {
        let meta = match fs::symlink_metadata(&self.0) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        ensure!(meta.is_file() && meta.uid() == unsafe { libc::geteuid() } && meta.nlink() == 1,
            "unexpected portal token file");
        Ok(Some(meta))
    }

    fn discard(&self, expected: &fs::Metadata) -> Result<()> {
        if let Some(current) = self.metadata()? {
            ensure!((expected.dev(), expected.ino()) == (current.dev(), current.ino()), "portal token changed");
            fs::remove_file(&self.0)?;
        }
        Ok(())
    }

    fn valid(value: &str) -> bool {
        !value.is_empty() && value.len() <= 4096 && !value.chars().any(|c| c.is_control() || c.is_whitespace())
    }

    fn consume(&self) -> Result<Option<String>> {
        let Some(meta) = self.metadata()? else { return Ok(None) };
        // Discard malformed local state before the single authorization request.
        // Never read a public, oversized, or non-regular file as a grant.
        let mut token = None;
        if meta.mode() & 0o7777 == 0o600 && (1..=4096).contains(&meta.len()) {
            let file = fs::OpenOptions::new().read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(&self.0)?;
            let opened = file.metadata()?;
            ensure!((meta.dev(), meta.ino()) == (opened.dev(), opened.ino()) && opened.mode() == meta.mode(),
                "portal token changed");
            let mut bytes = Vec::new();
            file.take(4097).read_to_end(&mut bytes)?;
            token = String::from_utf8(bytes).ok().filter(|s| Self::valid(s));
        }
        self.discard(&meta)?;
        Ok(token)
    }

    fn replace(&self, new: Option<&str>) -> Result<()> {
        let Some(value) = new.filter(|s| Self::valid(s)) else { return Ok(()) };
        if let Some(dir) = self.0.parent() { fs::create_dir_all(dir)?; }
        let mut f = fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&self.0)?;
        if let Err(e) = f.write_all(value.as_bytes()) {
            let _ = self.discard(&f.metadata()?);
            return Err(e.into());
        }
        Ok(())
    }
}

// A view grant is independent of the requested control devices. Never use
// partial device grants, and never make a second Start after a refusal.
fn granted(job: &mut Job, devices: DeviceType) -> bool {
    if devices.contains(DeviceType::KEYBOARD | DeviceType::POINTER) { return true; }
    job.view_only();
    false
}

fn events(gate: &crate::host::InputGate, msg: &crate::proto::Msg, width: u32, height: u32) -> Vec<Event> {
    translate(msg, width, height).unwrap_or_else(|error| {
        gate.reject(error.to_string());
        Vec::new()
    })
}

async fn sources(cast: &Screencast) -> Result<SelectSourcesOptions> {
    let mut opts = SelectSourcesOptions::default().set_sources(SourceType::MONITOR).set_multiple(false);
    if cast.version() >= 2 && cast.available_cursor_modes().await?.contains(CursorMode::EMBEDDED) {
        opts = opts.set_cursor_mode(CursorMode::EMBEDDED);
    }
    Ok(opts)
}

fn one(streams: &[Stream]) -> Result<&Stream> {
    let [stream] = streams else { bail!("the portal must approve one monitor") };
    ensure!(stream.source_type().is_none_or(|source| source == SourceType::MONITOR), "not a monitor grant");
    Ok(stream)
}

async fn authorized<T: SessionPortal>(
    session: &Session<T>, restore: &Restore, login: &Login, stop: Arc<AtomicBool>,
    work: impl Future<Output = Result<()>>,
) -> Result<()> {
    let closed = session.receive_closed().await?;
    tokio::pin!(closed);
    let result = tokio::select! {
        biased;
        _ = closed.next() => {
            if let Ok(Some(meta)) = restore.metadata() { let _ = restore.discard(&meta); }
            Err(anyhow::anyhow!("portal session revoked"))
        }
        result = login.revoked() => result,
        _ = async { while !stop.load(Ordering::Acquire) { sleep(Duration::from_millis(20)).await; } } => Ok(()),
        result = work => result,
    };
    stop.store(true, Ordering::Release);
    // Close before this worker returns; no retained input or automatic reconnect.
    let _ = timeout(Duration::from_secs(1), session.close()).await;
    result
}

pub(super) async fn share(job: &mut Job, control: bool, login: &Login) -> Result<()> {
    let bus = zbus::Connection::session().await?;
    let cast = Screencast::with_connection(bus.clone()).await?;
    let stop = job.stopped.clone();
    if !control {
        let restore = Restore::new("view");
        let session = cast.create_session(Default::default()).await?;
        return authorized(&session, &restore, login, stop, async {
            let mut options = sources(&cast).await?;
            if cast.version() >= 4 {
                options = options.set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(restore.consume()?.as_deref());
            }
            cast.select_sources(&session, options).await?.response()?;
            let grant = cast.start(&session, None, Default::default()).await?.response()?;
            let stream = one(grant.streams())?;
            let fd = cast.open_pipe_wire_remote(&session, Default::default()).await?;
            ensure!(login.active().await?, super::Locked("desktop locked or inactive"));
            ensure!(!job.stopped.load(Ordering::Acquire), "desktop session ended");
            if cast.version() >= 4 { restore.replace(grant.restore_token())?; }
            capture::run(fd, stream.pipe_wire_node_id(), job.frames.clone(), Default::default()).await
        }).await;
    }

    let desktop = RemoteDesktop::with_connection(bus.clone()).await?;
    let devices = DeviceType::KEYBOARD | DeviceType::POINTER;
    ensure!(desktop.available_device_types().await?.contains(devices), "portal offers view-only sharing");
    // Clipboard access is optional even when local policy permitted a request.
    // A missing backend, rejected request or absent Start flag must not turn
    // otherwise authorized control into a failed or implicitly enabled grant.
    let mut clip = if job.clipboard.is_some() {
        Clipboard::with_connection(bus).await.ok().filter(|portal| portal.version() >= 1)
    } else { None };
    let restore = Restore::new(if clip.is_some() { "control-clipboard" } else { "control" });
    let session = desktop.create_session(Default::default()).await?;
    authorized(&session, &restore, login, stop, async {
        let mut options = SelectDevicesOptions::default().set_devices(devices);
        if desktop.version() >= 2 {
            options = options.set_persist_mode(PersistMode::ExplicitlyRevoked)
                .set_restore_token(restore.consume()?.as_deref());
        }
        desktop.select_devices(&session, options).await?.response()?;
        cast.select_sources(&session, sources(&cast).await?).await?.response()?;
        if let Some(api) = &clip && api.request(&session, Default::default()).await.is_err() {
            clip = None;
        }
        let grant = desktop.start(&session, None, Default::default()).await?.response()?;
        let stream = one(grant.streams())?;
        let fd = cast.open_pipe_wire_remote(&session, Default::default()).await?;
        ensure!(login.active().await?, super::Locked("desktop locked or inactive"));
        ensure!(!job.stopped.load(Ordering::Acquire), "desktop session ended");
        let frames = job.frames.clone();
        if !granted(job, grant.devices()) {
            return capture::run(fd, stream.pipe_wire_node_id(), frames, Default::default()).await;
        }
        if desktop.version() >= 2 { restore.replace(grant.restore_token())?; }
        let clip = clip.filter(|_| grant.is_clipboard_enabled());
        let rx = job.clipboard.take().filter(|_| clip.is_some());
        let outgoing = job.outbound.take().filter(|_| clip.is_some());
        let stopped = job.stopped.clone();
        let geometry = capture::Geometry::default();
        let pointer = Controller {
            desktop: &desktop, session: &session, node: stream.pipe_wire_node_id(),
            logical: stream.size().and_then(|(w,h)| (w > 0 && h > 0).then_some((w as u32, h as u32))),
            keys: BTreeSet::new(), buttons: BTreeSet::new(), wheel: [0.; 2],
        };
        tokio::select! {
            result = capture::run(fd, pointer.node, frames, geometry.clone()) => result,
            result = pointer.drive(job, geometry) => result,
            result = async {
                if let (Some(portal), Some(receiver), Some(local_clip_tx)) = (&clip, rx, outgoing)
                    && let Err(error) = clipboard::run(&session, portal, receiver, local_clip_tx, &stopped).await
                {
                    crate::log!("Portal clipboard disabled: {error}");
                }
                // Drop the receiver on failure so the host can explicitly reject
                // further offers. Never win the select and end screen sharing.
                std::future::pending::<Result<()>>().await
            } => result,
        }
    }).await
}

struct Controller<'a> {
    desktop: &'a RemoteDesktop,
    session: &'a Session<RemoteDesktop>,
    node: u32,
    logical: Option<(u32, u32)>,
    keys: BTreeSet<u32>,
    buttons: BTreeSet<u32>,
    wheel: [f64; 2],
}

impl Controller<'_> {
    async fn drive(mut self, job: &mut Job, geometry: capture::Geometry) -> Result<()> {
        // Reject pre-authorization events, but don't drop a pending consent barrier.
        let mut stale = job.input.len();
        while let Some(item) = job.input.recv().await {
            if job.stopped.load(Ordering::Acquire) || job.input.is_closed() { break; }
            let msg = match item {
                Input::Pause(ack) => {
                    // The host stops accepting remote input before sending Pause.
                    // Complete every key/button release before a local dialog appears.
                    self.release_all().await?;
                    stale = job.input.len();
                    let _ = ack.send(());
                    continue;
                }
                Input::Event(_) if stale > 0 => { stale -= 1; continue; }
                Input::Event(crate::proto::Msg::ReleaseAll) => {
                    self.release_all().await?;
                    continue;
                }
                Input::Event(msg) => msg,
            };
            let Some(area) = geometry.get() else { continue };
            let events = events(&job.gate, &msg, area.width, area.height);
            for event in events {
                if job.stopped.load(Ordering::Acquire) || job.input.is_closed() { return Ok(()); }
                if geometry.get() != Some(area) { break; }
                self.dispatch(event, area).await?;
            }
        }
        Ok(())
    }

    async fn dispatch(&mut self, event: Event, area: capture::Area) -> Result<()> {
        use KeyState::{Pressed, Released};
        let api = self.desktop;
        let s = self.session;
        let state = |down| if down { Pressed } else { Released };
        match event {
            Event::Key { code, down } => {
                api.notify_keyboard_keycode(s, code as i32, state(down), Default::default()).await?;
                if down { self.keys.insert(code); } else { self.keys.remove(&code); }
            }
            Event::Text { keysym } => {
                api.notify_keyboard_keysym(s, keysym as i32, Pressed, Default::default()).await?;
                api.notify_keyboard_keysym(s, keysym as i32, Released, Default::default()).await?;
            }
            Event::Button { code, down } => {
                api.notify_pointer_button(s, code as i32, state(down), Default::default()).await?;
                if down { self.buttons.insert(code); } else { self.buttons.remove(&code); }
            }
            Event::Move { x, y } => {
                let (x, y) = area.logical(x, y, self.logical.context("missing portal coordinate space")?);
                api.notify_pointer_motion_absolute(s, self.node, x, y, Default::default()).await?;
            }
            Event::Relative { dx, dy } => api.notify_pointer_motion(s, dx, dy, Default::default()).await?,
            Event::Axis { x, y } => {
                for (index, (axis, delta)) in [(Axis::Horizontal, x), (Axis::Vertical, y)].into_iter().enumerate() {
                    self.wheel[index] += delta;
                    let steps = self.wheel[index].trunc() as i32;
                    if steps != 0 {
                        api.notify_pointer_axis_discrete(s, axis, steps, Default::default()).await?;
                        self.wheel[index] -= f64::from(steps);
                    }
                }
            }
            Event::ReleaseAll => self.release_all().await?,
        }
        Ok(())
    }

    async fn release_all(&mut self) -> Result<()> {
        self.wheel = [0.; 2];
        for code in std::mem::take(&mut self.keys) {
            self.desktop.notify_keyboard_keycode(self.session, code as i32, KeyState::Released, Default::default()).await?;
        }
        for code in std::mem::take(&mut self.buttons) {
            self.desktop.notify_pointer_button(self.session, code as i32, KeyState::Released, Default::default()).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_optional_private_and_single_use() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("rc-portal-test-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let token = Restore(dir.join("view.token"));
        token.replace(None)?;
        assert!(token.consume()?.is_none());
        token.replace(Some("first"))?;
        assert_eq!(fs::metadata(&token.0)?.mode() & 0o777, 0o600);
        assert_eq!(token.consume()?.as_deref(), Some("first"));
        // A rejected restore or backend without a replacement cannot replay it.
        assert!(token.consume()?.is_none());
        token.replace(Some("second"))?;
        assert_eq!(token.consume()?.as_deref(), Some("second"));
        fs::remove_dir(dir)?;
        Ok(())
    }

    #[test]
    fn unusable_owned_state_falls_back_to_a_fresh_request() -> Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = std::env::temp_dir().join(format!("rc-portal-bad-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let token = Restore(dir.join("view.token"));
        for bytes in [vec![], vec![0xff], b"bad\0token".to_vec(), vec![b'a'; 4097]] {
            fs::write(&token.0, bytes)?;
            fs::set_permissions(&token.0, fs::Permissions::from_mode(0o600))?;
            assert_eq!(token.consume()?, None);
            assert!(!token.0.exists());
        }
        fs::write(&token.0, "not-private")?;
        fs::set_permissions(&token.0, fs::Permissions::from_mode(0o644))?;
        assert_eq!(token.consume()?, None);
        let unrelated = dir.join("other");
        fs::write(&unrelated, "keep")?;
        symlink(&unrelated, &token.0)?;
        assert!(token.consume().is_err());
        assert!(token.0.is_symlink());
        assert_eq!(fs::read(&unrelated)?, b"keep");
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn partial_grant_keeps_video_only_and_notifies_the_viewer() {
        use tokio::sync::{mpsc, oneshot};
        use crate::{host::InputGate, proto::Msg};
        for devices in [DeviceType::empty(), DeviceType::KEYBOARD, DeviceType::POINTER] {
            let (response, mut notices) = mpsc::channel(2);
            let gate = InputGate::new(true, response);
            let (tx, input) = mpsc::channel(2);
            let (clip, rx) = mpsc::channel(1);
            let (outbound, out) = mpsc::channel(1);
            let (sender, _video) = mpsc::channel(1);
            let frames = std::rc::Rc::new(crate::host::CaptureSink::new(sender, || false).0);
            let mut job = Job { gate, input, frames, stopped: Arc::default(), clipboard: Some(rx), outbound: Some(outbound) };
            let (pause, mut ack) = oneshot::channel();
            assert!(tx.try_send(Input::Event(Msg::ReleaseAll)).is_ok());
            assert!(tx.try_send(Input::Pause(pause)).is_ok());
            assert!(!granted(&mut job, devices));
            assert!(job.input.is_empty() && ack.try_recv().is_ok());
            assert!(clip.is_closed() && out.is_closed());
            assert!(!job.frames.frames.is_closed() && !job.stopped.load(Ordering::Acquire));
            assert!(matches!(notices.try_recv(), Ok(Msg::VirtualDisplayError { message }) if message.starts_with("View only:")));
        }
    }

    #[test]
    fn one_invalid_event_does_not_end_input() {
        use crate::{host::InputGate, proto::Msg};
        let (response, mut notices) = tokio::sync::mpsc::channel(1);
        let gate = InputGate::new(true, response);
        assert!(events(&gate, &Msg::MouseButton { button: 9, down: true }, 10, 10).is_empty());
        assert!(matches!(notices.try_recv(), Ok(Msg::VirtualDisplayError { .. })));
        assert_eq!(events(&gate, &Msg::ReleaseAll, 10, 10), [Event::ReleaseAll]);
    }
}
