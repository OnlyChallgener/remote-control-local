//! Wayland worker. A trusted connection and local consent are prerequisites,
//! not substitutes for an active login session and a live desktop portal grant.
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use futures_util::StreamExt;
use tokio::time::{sleep, timeout};

#[cfg(feature = "wayland-host")]
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
#[cfg(feature = "wayland-host")]
use tokio::sync::mpsc;
#[cfg(feature = "wayland-host")]
use crate::host::{CaptureSink, ClipboardWrite, Input, InputGate, LocalClip};

#[cfg(feature = "wayland-host")]
#[path = "capture.rs"]
mod capture;
#[cfg(feature = "wayland-host")]
#[path = "portal.rs"]
mod portal;
#[cfg(feature = "wayland-host")]
#[path = "portal_clipboard.rs"]
mod clipboard;

#[derive(Debug)]
pub(crate) struct Locked(pub &'static str);

impl std::fmt::Display for Locked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Locked {}

pub(crate) struct Login {
    session: zbus::Proxy<'static>,
    probe: zbus::Proxy<'static>,
    screensaver: Option<zbus::Proxy<'static>>,
}

fn desktop_is(name: &str) -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().split(':')
        .any(|part| part.eq_ignore_ascii_case(name))
}

/// wlroots and unknown desktops are deliberately view-only. Even on the
/// supported desktops, the actual grants are checked again after Start.
#[cfg(feature = "wayland-host")]
pub(crate) async fn can_control() -> bool {
    use ashpd::desktop::remote_desktop::{DeviceType, RemoteDesktop};
    if !desktop_is("GNOME") && !desktop_is("KDE") { return false; }
    matches!(timeout(Duration::from_secs(2), async {
        let bus = zbus::Connection::session().await.ok()?;
        let api = RemoteDesktop::with_connection(bus).await.ok()?;
        let supported = api.available_device_types().await.ok()?;
        Some(supported.contains(DeviceType::KEYBOARD | DeviceType::POINTER))
    }).await, Ok(Some(true)))
}

#[cfg(feature = "wayland-host")]
pub(crate) async fn clipboard_supported() -> bool {
    matches!(timeout(Duration::from_secs(2), async {
        let bus = zbus::Connection::session().await.ok()?;
        let portal = ashpd::desktop::clipboard::Clipboard::with_connection(bus).await.ok()?;
        Some(portal.version() >= 1)
    }).await, Ok(Some(true)))
}

#[cfg(not(feature = "wayland-host"))]
pub(crate) async fn can_control() -> bool { false }

#[cfg(not(feature = "wayland-host"))]
pub(crate) async fn clipboard_supported() -> bool { false }

const LOGIN_SERVICE: &str = "org.freedesktop.login1";
const LOGIN_SESSION: &str = "org.freedesktop.login1.Session";

fn is_no_session_for_pid(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::MethodError(name, _, _) if name.as_str() == "org.freedesktop.login1.NoSessionForPID")
}

fn explicit_session_id(raw: &std::ffi::OsStr) -> Result<&str> {
    let id = raw.to_str().context("XDG_SESSION_ID is not UTF-8")?;
    ensure!(!matches!(id, "" | "auto" | "self"), "invalid explicit login session ID");
    Ok(id)
}

async fn local_session_probe(
    bus: &zbus::Connection, path: zbus::wire::OwnedObjectPath, euid: u32, declared: Option<&str>,
) -> Result<Option<zbus::Proxy<'static>>> {
    let probe: zbus::Proxy<'static> = zbus::proxy::Builder::new(bus)
        .destination(LOGIN_SERVICE).path(path).interface(LOGIN_SESSION)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build().await?;
    let (uid, _): (u32, zbus::wire::OwnedObjectPath) = probe.get_property("User").await?;
    let kind: String = probe.get_property("Type").await?;
    let remote: bool = probe.get_property("Remote").await?;
    let local = uid == euid && !remote && matches!(kind.as_str(), "x11" | "wayland")
        && declared.is_none_or(|ty| ty.eq_ignore_ascii_case(&kind));
    Ok(local.then_some(probe))
}

async fn resolve_session(bus: &zbus::Connection) -> Result<zbus::Proxy<'static>> {
    let manager = zbus::Proxy::new(bus, LOGIN_SERVICE, "/org/freedesktop/login1", "org.freedesktop.login1.Manager").await?;
    let path = match manager.call("GetSessionByPID", &(std::process::id(),)).await {
        Ok(path) => Some(path),
        Err(e) if is_no_session_for_pid(&e) => match std::env::var_os("XDG_SESSION_ID") {
            Some(raw) => Some(manager.call("GetSession", &(explicit_session_id(&raw)?,)).await.context("GetSession")?),
            None => None,
        },
        Err(e) => return Err(e).context("GetSessionByPID"),
    };
    let euid = unsafe { libc::geteuid() };
    let declared = std::env::var_os("XDG_SESSION_TYPE")
        .map(|raw| raw.into_string().map_err(|_| anyhow::anyhow!("XDG_SESSION_TYPE is not UTF-8")))
        .transpose()?;
    if let Some(path) = path {
        return local_session_probe(bus, path, euid, declared.as_deref()).await?
            .context("sharing requires this user's matching local graphical login");
    }

    // A user service may have neither a PID-bound session nor an inherited ID.
    // Establish identity before checking lock state; never prefer the unlocked session.
    let rows: Vec<(String, u32, String, String, zbus::wire::OwnedObjectPath)> =
        manager.call("ListSessions", &()).await.context("ListSessions")?;
    let mut candidate = None;
    for (_, row_uid, _, _, path) in rows {
        if row_uid != euid { continue; }
        if let Some(probe) = local_session_probe(bus, path, euid, declared.as_deref()).await? {
            ensure!(candidate.is_none(), "multiple local graphical login sessions");
            candidate = Some(probe);
        }
    }
    candidate.context("no graphical login session")
}

impl Login {
    pub(crate) async fn connect() -> Result<Self> {
        let bus = zbus::Connection::system().await?;
        let probe = resolve_session(&bus).await?;
        // Watch changes on a cached proxy; active() uses the uncached identity probe.
        let session = zbus::Proxy::new(&bus, LOGIN_SERVICE, probe.path().clone(), LOGIN_SESSION).await?;
        let screen = if desktop_is("GNOME") {
            Some(("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"))
        } else if desktop_is("KDE") {
            Some(("org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver"))
        } else { None };
        let screensaver = if let Some((service, path)) = screen {
            let client = zbus::Connection::session().await?;
            Some(zbus::Proxy::new(&client, service, path, service).await?)
        } else { None };
        Ok(Self { session, probe, screensaver })
    }

    pub(crate) async fn active(&self) -> Result<bool> {
        let active: bool = self.probe.get_property("Active").await?;
        let locked: bool = self.probe.get_property("LockedHint").await?;
        let saved: bool = match &self.screensaver {
            Some(saver) => saver.call("GetActive", &()).await?,
            None => false,
        };
        Ok(active && !locked && !saved)
    }

    // Never resume an old permission after a lock/unlock cycle. Watch signals
    // before checking the initial state; loss of a monitor also ends the grant.
    pub(crate) async fn revoked(&self) -> Result<()> {
        let mut owner = self.session.receive_owner_changed().await?;
        let mut locks = self.session.receive_signal("Lock").await?;
        let mut active = self.session.receive_property_changed::<bool>("Active").await;
        let mut locked = self.session.receive_property_changed::<bool>("LockedHint").await;
        let mut saver = match &self.screensaver {
            Some(proxy) => Some(proxy.receive_signal("ActiveChanged").await?),
            None => None,
        };
        let health = async {
            let mut failures = 0u8;
            loop {
                match timeout(Duration::from_secs(5), self.active()).await {
                    Ok(Ok(true)) => failures = 0,
                    Ok(Ok(false)) => bail!(Locked("desktop locked or inactive")),
                    Ok(Err(e)) => {
                        failures += 1;
                        crate::log!("login1 active check error ({failures}/3): {e:#}");
                        ensure!(failures < 3, "login1 active check failed: {e:#}");
                    }
                    Err(_) => {
                        failures += 1;
                        crate::log!("login1 active check timed out ({failures}/3)");
                        ensure!(failures < 3, "login1 active check timed out");
                    }
                }
                sleep(Duration::from_secs(3)).await;
            }
        };
        tokio::pin!(health);
        loop {
            tokio::select! {
                biased;
                _ = owner.next() => bail!("login monitor disconnected"),
                msg = locks.next() => {
                    msg.context("login lock monitor disconnected")?;
                    bail!(Locked("login locked"));
                }
                msg = active.next() => ensure!(msg.context("login monitor closed")?.get().await?, Locked("login inactive")),
                msg = locked.next() => ensure!(!msg.context("lock monitor closed")?.get().await?, Locked("login locked")),
                msg = async { saver.as_mut().unwrap().next().await }, if saver.is_some() => {
                    let changed = msg.context("screen saver monitor disconnected")?;
                    let on: bool = changed.body().deserialize()?;
                    ensure!(!on, Locked("screen saver active"));
                }
                result = &mut health => return result,
            }
        }
    }
}

#[cfg(test)]
mod login_tests {
    use super::*;
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    #[test]
    fn only_no_session_for_pid_allows_fallback() {
        let call = zbus::Message::method_call("/org/freedesktop/login1", "GetSessionByPID")
            .build(&(123u32,)).unwrap();
        let error = |name: &str| zbus::Error::from(zbus::Message::error(&call.header(), name)
            .build(&"org.freedesktop.login1.NoSessionForPID").unwrap());
        assert!(is_no_session_for_pid(&error("org.freedesktop.login1.NoSessionForPID")));
        for name in ["org.freedesktop.login1.NoSuchSession", "org.freedesktop.DBus.Error.AccessDenied",
                     "org.freedesktop.DBus.Error.NoReply", "org.freedesktop.DBus.Error.ServiceUnknown"] {
            assert!(!is_no_session_for_pid(&error(name)), "{name}");
        }
        assert!(!is_no_session_for_pid(&zbus::Error::InvalidReply));
    }

    #[test]
    fn explicit_id_must_be_literal_and_utf8() {
        for id in ["2", "c1"] { assert_eq!(explicit_session_id(OsStr::new(id)).unwrap(), id); }
        for id in ["", "auto", "self"] { assert!(explicit_session_id(OsStr::new(id)).is_err()); }
        assert!(explicit_session_id(OsStr::from_bytes(&[0xff])).is_err());
    }

    #[tokio::test]
    #[ignore = "requires a private login1 D-Bus fixture"]
    async fn private_dbus_login_probe() -> Result<()> {
        let result = timeout(Duration::from_secs(5), async {
            let login = Login::connect().await?;
            Ok::<_, anyhow::Error>((login.active().await?, login))
        }).await?;
        let state = match &result {
            Ok((true, _)) => "unlocked",
            Ok((false, _)) => "locked",
            Err(e) => { eprintln!("login probe: {e:#}"); "err" }
        };
        println!("PROBE_RESULT={state}");
        if let Some(expect) = std::env::var_os("RC_TEST_EXPECT") {
            assert_eq!(expect, OsStr::new(state));
        }
        if std::env::var_os("RC_TEST_REVOKE").is_some() {
            let (active, login) = result?;
            ensure!(active, "revocation test must start unlocked");
            let err = timeout(Duration::from_secs(10), login.revoked()).await?.unwrap_err();
            ensure!(err.is::<Locked>(), "unexpected revocation reason: {err:#}");
        }
        Ok(())
    }
}

/// The host checks the session before presenting a local consent dialog.
pub(crate) async fn unlocked() -> Result<bool> {
    timeout(Duration::from_secs(5), async { Login::connect().await?.active().await }).await?
}

#[cfg(feature = "wayland-host")]
struct Job {
    gate: InputGate,
    frames: std::rc::Rc<CaptureSink>,
    input: mpsc::Receiver<Input>,
    clipboard: Option<mpsc::Receiver<ClipboardWrite>>,
    outbound: Option<mpsc::Sender<LocalClip>>,
    stopped: Arc<AtomicBool>,
}

#[cfg(feature = "wayland-host")]
impl Job {
    // Called before the first frame and before constructing any input controller.
    // No key can be held yet. Block the producer first, then drain stale events.
    fn view_only(&mut self) {
        self.gate.view_only();
        self.clipboard.take();
        self.outbound.take();
        while let Ok(item) = self.input.try_recv() {
            if let Input::Pause(ack) = item { let _ = ack.send(()); }
        }
    }

    fn revoke(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.input.close();
        while self.input.try_recv().is_ok() {}
        self.clipboard.take();
        self.outbound.take();
    }
}

#[cfg(feature = "wayland-host")]
pub(crate) fn run(
    control: bool,
    frames: CaptureSink,
    input: mpsc::Receiver<Input>,
    stopped: Arc<AtomicBool>,
    clipboard: Option<mpsc::Receiver<ClipboardWrite>>,
    local_clip_tx: mpsc::Sender<LocalClip>,
    gate: InputGate,
) -> Result<()> {
    let outbound = clipboard.is_some().then_some(local_clip_tx);
    let mut job = Job { gate, frames: std::rc::Rc::new(frames), input, clipboard, outbound, stopped };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let result = rt.block_on(async {
        ensure!(!control || desktop_is("GNOME") || desktop_is("KDE"), "this Wayland desktop supports view-only sharing");
        ensure!(control || job.clipboard.is_none(), "clipboard requires explicit control permission");
        let login = timeout(Duration::from_secs(5), Login::connect()).await??;
        ensure!(timeout(Duration::from_secs(5), login.active()).await??, Locked("desktop locked or inactive"));
        portal::share(&mut job, control, &login).await
    });
    job.revoke();
    result
}

#[cfg(all(test, feature = "wayland-host"))]
mod tests {
    use super::*;

    #[test]
    fn revocation_discards_pending_input_and_clipboard_requests() {
        let (sender, _) = mpsc::channel(1);
        let frames = std::rc::Rc::new(CaptureSink::new(sender, || false).0);
        let (tx, input) = mpsc::channel(1);
        let (clipboard, rx) = mpsc::channel(1);
        let (outbound, mut requests) = mpsc::channel(1);
        let gate = InputGate::new(true, mpsc::channel(1).0);
        let mut job = Job { gate, frames, input, stopped: Arc::default(), clipboard: Some(rx), outbound: Some(outbound) };
        let (pause, mut ack) = tokio::sync::oneshot::channel();
        let (applied, mut reply) = tokio::sync::oneshot::channel();
        assert!(tx.try_send(Input::Pause(pause)).is_ok());
        assert!(clipboard.try_send(ClipboardWrite { content: crate::host::IncomingClip::Text("pending".into()), applied }).is_ok());
        assert!(job.outbound.as_ref().unwrap().try_send(LocalClip::Text("pending".into())).is_ok());
        job.revoke();
        assert!(job.stopped.load(Ordering::Acquire));
        assert!(tx.is_closed() && clipboard.is_closed() && requests.is_closed());
        assert!(matches!(requests.try_recv().unwrap(), LocalClip::Text(s) if s == "pending"));
        assert!(job.input.is_empty());
        use tokio::sync::oneshot::error::TryRecvError;
        assert_eq!(ack.try_recv(), Err(TryRecvError::Closed));
        assert!(matches!(reply.try_recv(), Err(TryRecvError::Closed)));
    }
}
