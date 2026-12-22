//! macOS: the popup asking whether a device may control this Mac. AppKit
//! windows belong to the main thread, which the lobby's event loop owns (and
//! a headless `host` has none), so the popup is a system dialog shown by
//! `osascript` in a process of its own. As on Windows: Return does not
//! allow (the default button is Deny), Esc denies, and no answer within the
//! countdown denies. A trusted device also gets "Always allow", which makes
//! it one of "my devices" so it is not asked again (reaching the Mac from
//! outside would otherwise need someone at it to click).

use std::{
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::sync::oneshot;

use crate::i18n::{is_en, tr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    New { via_code: bool },
    Trusted,
    Remember,
    Files,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum Answer {
    Allow,
    /// Allow, and from now on without asking (makes it "my device").
    AllowAlways,
    Deny,
    NoAnswer,
    Cancelled,
}

pub struct Asking {
    child: Arc<Mutex<Option<Child>>>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    pub rx: oneshot::Receiver<Answer>,
}

impl Asking {
    pub fn cancel(&self) {
        self.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(c) = self.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
    }
}

/// AppleScript string literal.
fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Shows the popup; the answer arrives on `Asking::rx`.
pub fn ask(name: &str, kind: Kind, wait: Duration) -> Asking {
    ask_with_preview(name, kind, wait, "")
}

pub fn ask_with_preview(name: &str, kind: Kind, wait: Duration, preview: &str) -> Asking {
    let (tx, rx) = oneshot::channel();
    let child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
    let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let wait_s = wait.as_secs().max(1);
    let heading = match (kind, is_en()) {
        (Kind::Remember, true) => format!("{name} wants to remember this Mac"),
        (Kind::Remember, false) => format!("{name} 请求互相记住本机"),
        (Kind::Text, true) => format!("{name} wants to send text"),
        (Kind::Text, false) => format!("{name} 想发送文字"),
        (Kind::Files, true) => format!("{name} wants to send files"),
        (Kind::Files, false) => format!("{name} 想给本机发送文件"),
        (_, true) => format!("{name} wants to control this Mac"),
        (_, false) => format!("{name} 请求控制本机"),
    };
    let what = match kind {
        Kind::Trusted => tr(
            "信任设备（「始终允许」将设为我的设备，免确认远控及远程管理）",
            "Trusted device (\"Always Allow\" adds to My Devices for unattended control & management)",
        ),
        Kind::New { via_code: true } => tr("临时设备 · 经连接码", "Temporary device · via code"),
        Kind::New { via_code: false } => tr("临时设备 · 来自局域网", "Temporary device · on LAN"),
        Kind::Remember => tr("同意后仅互相可见，控制仍需确认", "Visible after agreeing; control still asks"),
        Kind::Text => preview,
        Kind::Files => tr("仅本次允许接收文件", "Accept files for this connection only"),
    };
    let left = if is_en() {
        format!("{what}\nAuto-deny in {wait_s} s")
    } else {
        format!("{what}\n{wait_s} 秒后自动拒绝")
    };
    let allow = if kind == Kind::Remember { tr("同意", "Agree") } else { tr("允许", "Allow") };
    let deny = tr("拒绝", "Deny");
    let always = tr("始终允许", "Always Allow");
    // Only a remembered device can become "my device"; a temporary one is
    // remembered first.
    let buttons = if kind == Kind::Trusted {
        format!("{{{}, {}, {}}}", quote(deny), quote(always), quote(allow))
    } else {
        format!("{{{}, {}}}", quote(deny), quote(allow))
    };
    let script = format!(
        "display dialog {} with title {} buttons {} default button {} cancel button {} giving up after {} with icon caution",
        quote(&format!("{heading}\n\n{left}")),
        quote(tr("远程控制", "Remote Control")),
        buttons,
        quote(deny),
        quote(deny),
        wait_s
    );
    let (child2, cancelled2) = (child.clone(), cancelled.clone());
    let allow = allow.to_string();
    std::thread::Builder::new()
        .name("consent".into())
        .spawn(move || {
            let spawned = Command::new("/usr/bin/osascript")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            let mut c = match spawned {
                Ok(c) => c,
                Err(e) => {
                    crate::log!("consent: osascript: {e}");
                    let _ = tx.send(Answer::NoAnswer);
                    return;
                }
            };
            if let Some(mut input) = c.stdin.take()
                && std::io::Write::write_all(&mut input, script.as_bytes()).is_err()
            {
                let _ = c.kill();
                let _ = c.wait();
                let _ = tx.send(Answer::NoAnswer);
                return;
            }
            let stdout = {
                let mut g = child2.lock().unwrap();
                *g = Some(c);
                g.as_mut().and_then(|c| c.stdout.take())
            };
            let mut out = String::new();
            if let Some(mut s) = stdout {
                let _ = std::io::Read::read_to_string(&mut s, &mut out);
            }
            let status = child2.lock().unwrap().take().and_then(|mut c| c.wait().ok());
            let answer = if cancelled2.load(std::sync::atomic::Ordering::SeqCst) {
                Answer::Cancelled
            } else if out.contains("gave up:true") {
                Answer::NoAnswer
            } else if status.is_some_and(|s| s.success()) && out.contains(&format!("button returned:{always}")) {
                Answer::AllowAlways
            } else if status.is_some_and(|s| s.success()) && out.contains(&format!("button returned:{allow}")) {
                Answer::Allow
            } else {
                Answer::Deny
            };
            let _ = tx.send(answer);
        })
        .expect("consent thread");
    Asking { child, cancelled, rx }
}

/// Brings the popup forward (the lobby's "Show" on its banner).
pub fn peek() {
    let _ = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg("tell application \"System Events\" to set frontmost of (first process whose name is \"osascript\") to true")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}
