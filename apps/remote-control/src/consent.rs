//! The popup on the host asking whether a device may control this computer
//! (`target-plan` 2). It runs on its own thread with its own message loop,
//! so the lobby and the service's helper can both show it; in the helper the
//! thread first joins the input desktop, where the user is. Enter does
//! nothing (a key typed by chance must not let anyone in); Esc refuses; no
//! answer within the countdown refuses too.
//!
//! It looks like the lobby's dialogs (`docs/redesign`): a solid card with a
//! thin edge and a soft shadow, drawn into a layered window so the corners
//! and the shadow are its own. It fades in growing slightly, and pulses once
//! when the lobby points at it ([`peek`]).

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicIsize, Ordering},
    },
    time::{Duration, Instant},
};

use tokio::sync::oneshot;
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{
                GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, PCWSTR, w},
};

use crate::{
    gdi::{Canvas, coverage, rect, rgb},
    i18n::{is_en, tr},
    log, theme,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Not in the device list: met with a connection code, or on the LAN.
    New { via_code: bool },
    Trusted,
    /// Headless / closed-lobby request to remember each other (`meet::EVENT_ASK`).
    Remember,
    Files,
    Text,
}

/// Only allow or deny: the popup never changes what the device is to this
/// computer (`devices-and-relay.md` 3.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum Answer {
    Allow,
    /// Allow and stop asking (the Mac popup's "Always allow"; never here).
    #[allow(dead_code)]
    AllowAlways,
    Deny,
    NoAnswer,
    /// Closed by the program (the viewer gave up).
    Cancelled,
}

pub struct Asking {
    hwnd: Arc<AtomicIsize>,
    cancelled: Arc<AtomicBool>,
    pub rx: oneshot::Receiver<Answer>,
}

impl Asking {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let h = self.hwnd.load(Ordering::SeqCst);
        if h != 0 {
            unsafe {
                // wParam 1: closed by the program, not the user.
                let _ = PostMessageW(Some(HWND(h as *mut _)), WM_CLOSE, WPARAM(1), LPARAM(0));
            }
        }
    }
}

const CLASS: PCWSTR = w!("remote-control-consent");
/// Asks the popup to pulse; let through from other processes (the lobby,
/// when the service's helper shows it).
const WM_PEEK: u32 = WM_APP + 1;

/// Brings the popup forward and makes it pulse once: the lobby's "Show" on
/// its banner. Nothing if no popup is open on this desktop.
pub fn peek() {
    unsafe {
        if let Ok(h) = FindWindowW(CLASS, PCWSTR::null()) {
            // The lobby was just clicked, so it may hand the foreground on.
            let _ = SetForegroundWindow(h);
            let _ = PostMessageW(Some(h), WM_PEEK, WPARAM(0), LPARAM(0));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Allow,
    Deny,
}

#[derive(Clone, Copy)]
enum Anim {
    Open,
    Peek,
}

struct Popup {
    name: String,
    preview: String,
    kind: Kind,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    left_s: u32,
    shown_at: Instant,
    tx: Option<oneshot::Sender<Answer>>,
    anim: Option<(Anim, Instant)>,
    /// The buttons in window units from the card's corner (they fit their
    /// text, so measured once the window's scaling is known).
    buttons: [(Hit, [f32; 4]); 2],
    /// The window on the screen, in pixels.
    at: (i32, i32),
    size: (i32, i32),
}

/// Ignore accidental clicks on "允许" right after the popup appears.
const COOLDOWN: Duration = Duration::from_millis(300);

/// The card in window units (96 DPI).
const WIDTH: f32 = 440.0;
const HEIGHT: f32 = 130.0;
const RADIUS: f32 = 12.0;
const PAD: f32 = 22.0;
/// Room around the card for its shadow and for the pulse.
const SIDE: f32 = 44.0;
const TOP: f32 = 26.0;
const BOTTOM: f32 = 66.0;

const OPEN: Duration = Duration::from_millis(160);
const PEEK: Duration = Duration::from_millis(500);

const TIMER: usize = 1;
const ANIM_TIMER: usize = 2;
const WM_MOUSELEAVE: u32 = 0x02A3;

/// The colours, after the demo's dialog in each theme (solid, so the text
/// stays sharp).
struct Look {
    bg: COLORREF,
    title: COLORREF,
    body: COLORREF,
    /// Button fill, hover fill, text, and optional 1px outline.
    deny: ([COLORREF; 3], Option<COLORREF>),
    allow: ([COLORREF; 3], Option<COLORREF>),
    /// The thin edge around the card: colour, opacity.
    edge: ([f32; 3], f32),
    /// The shadow: opacity, how far down, how soft (CSS blur).
    shadow: (f32, f32, f32),
}

fn look() -> Look {
    // Allow: restrained ink primary with subtle theme-hue tinting.
    // Deny: alert red tint + subtle crimson border + red text.
    let is_light = theme::light();
    let derived = theme::derive_theme(theme::axes(), is_light);
    if is_light {
        let (allow_base, allow_hover, allow_fg) = if derived.tinted {
            (
                theme::rgb_u32(derived.btn_primary),
                theme::rgb_u32(derived.btn_hover),
                theme::rgb_u32(derived.on_accent),
            )
        } else {
            (0x6b6d71, 0x5e6164, 0xffffff)
        };
        Look {
            bg: rgb(0xfbfbfc),
            title: rgb(0x1d1d1f),
            body: rgb(0x727277),
            deny: ([rgb(0xfdebec), rgb(0xfad9db), rgb(0xd92d20)], Some(rgb(0xf2b8bc))),
            allow: ([rgb(allow_base), rgb(allow_hover), rgb(allow_fg)], None),
            edge: ([0.0; 3], 0.12),
            shadow: (0.22, 16.0, 40.0),
        }
    } else {
        let (allow_base, allow_hover, allow_fg) = if derived.tinted {
            (
                theme::rgb_u32(derived.btn_primary),
                theme::rgb_u32(derived.btn_hover),
                theme::rgb_u32(derived.on_accent),
            )
        } else {
            (0xa8abae, 0xb6b9bd, 0x101214)
        };
        Look {
            bg: rgb(0x24252c),
            title: rgb(0xf5f5f7),
            body: rgb(0xa3a4ad),
            deny: ([rgb(0x47282c), rgb(0x592e33), rgb(0xff6b63)], Some(rgb(0x78383f))),
            allow: ([rgb(allow_base), rgb(allow_hover), rgb(allow_fg)], None),
            edge: ([255.0; 3], 0.10),
            shadow: (0.45, 18.0, 48.0),
        }
    }
}

fn allow_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Remember => tr("同意", "Agree"),
        _ => tr("允许", "Allow"),
    }
}

fn deny_label() -> &'static str {
    tr("拒绝", "Deny")
}

/// Pixels per window unit.
fn dpi_k(hwnd: HWND) -> f32 {
    unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0
}

/// Window units on the card to window pixels, the card grown by `scale`
/// around its centre.
struct Geo {
    k: f32,
    cx: f32,
    cy: f32,
}

impl Geo {
    fn new(dpi: f32, scale: f32) -> Geo {
        Geo { k: dpi * scale, cx: (SIDE + WIDTH / 2.0) * dpi, cy: (TOP + HEIGHT / 2.0) * dpi }
    }

    fn x(&self, v: f32) -> f32 {
        self.cx + (v - WIDTH / 2.0) * self.k
    }

    fn y(&self, v: f32) -> f32 {
        self.cy + (v - HEIGHT / 2.0) * self.k
    }

    fn rect(&self, [l, t, r, b]: [f32; 4]) -> RECT {
        rect(self.x(l).round() as i32, self.y(t).round() as i32, self.x(r).round() as i32, self.y(b).round() as i32)
    }

    /// A window pixel back to window units on the card.
    fn back(&self, x: f32, y: f32) -> (f32, f32) {
        ((x - self.cx) / self.k + WIDTH / 2.0, (y - self.cy) / self.k + HEIGHT / 2.0)
    }
}

impl Popup {
    /// 拒绝, then 允许/同意 at the right edge: 30 high, at least 76 wide, 8 apart.
    fn layout(dpi: f32, kind: Kind) -> [(Hit, [f32; 4]); 2] {
        let mut m = Canvas::offscreen(1, 1, COLORREF(0));
        let f = m.font_weight((13.0 * dpi).round() as i32, 600);
        let width = |s: &str| (m.text_width(s, f) as f32 / dpi + 28.0).max(76.0);
        let (top, bottom) = (82.0, 112.0);
        let allow_r = WIDTH - PAD;
        let allow_l = allow_r - width(allow_label(kind));
        let deny_r = allow_l - 8.0;
        let deny_l = deny_r - width(deny_label());
        [(Hit::Deny, [deny_l, top, deny_r, bottom]), (Hit::Allow, [allow_l, top, allow_r, bottom])]
    }

    /// How large and how opaque the card is now, and whether that is still
    /// changing.
    fn motion(&self) -> (f32, f32, bool) {
        let Some((anim, since)) = self.anim else { return (1.0, 1.0, false) };
        let t = since.elapsed().as_secs_f32();
        match anim {
            // From 98% and clear, eased out (`consent-in`).
            Anim::Open => {
                let t = t / OPEN.as_secs_f32();
                if t >= 1.0 {
                    return (1.0, 1.0, false);
                }
                let e = ease_out(t);
                (0.98 + 0.02 * e, e, true)
            }
            // Up to 102.5% at 30% of the way and back (`consent-peek`).
            Anim::Peek => {
                let t = t / PEEK.as_secs_f32();
                if t >= 1.0 {
                    return (1.0, 1.0, false);
                }
                let s = if t < 0.3 { 1.0 + 0.025 * ease_out(t / 0.3) } else { 1.025 - 0.025 * ease_out((t - 0.3) / 0.7) };
                (s, 1.0, true)
            }
        }
    }

    fn hit(&self, hwnd: HWND, x: i32, y: i32) -> Option<Hit> {
        let g = Geo::new(dpi_k(hwnd), self.motion().0);
        let (x, y) = g.back(x as f32 + 0.5, y as f32 + 0.5);
        self.buttons.iter().find(|(_, [l, t, r, b])| x >= *l && x < *r && y >= *t && y < *b).map(|(h, _)| *h)
    }
}

/// CSS `ease-out`: cubic-bezier(0, 0, .58, 1).
fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let curve = |u: f32, p1: f32, p2: f32| 3.0 * (1.0 - u) * (1.0 - u) * u * p1 + 3.0 * (1.0 - u) * u * u * p2 + u * u * u;
    // Find where on the curve x is t, then read y there.
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..20 {
        let mid = (lo + hi) / 2.0;
        if curve(mid, 0.0, 0.58) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    curve((lo + hi) / 2.0, 0.0, 1.0)
}

/// The error function (Abramowitz and Stegun 7.1.26, within 2e-7): how a
/// blurred edge falls off.
fn erf(x: f32) -> f32 {
    let (s, x) = (x.signum(), x.abs());
    let t = 1.0 / (1.0 + 0.327_591_1 * x);
    let poly = ((((1.061_405_4 * t - 1.453_152) * t + 1.421_413_7) * t - 0.284_496_74) * t + 0.254_829_6) * t;
    s * (1.0 - poly * (-x * x).exp())
}

/// How much of a blurred span `a..b` (CSS blur `sigma` = blur / 2) reaches
/// the point `v`.
fn blurred(v: f32, a: f32, b: f32, sigma: f32) -> f32 {
    let k = 1.0 / (sigma * std::f32::consts::SQRT_2);
    0.5 * (erf((v - a) * k) - erf((v - b) * k))
}

/// Shows the popup; the answer arrives on `Asking::rx`.
pub fn ask(name: &str, kind: Kind, wait: Duration) -> Asking {
    ask_with_preview(name, kind, wait, "")
}

pub fn ask_with_preview(name: &str, kind: Kind, wait: Duration, preview: &str) -> Asking {
    let hwnd = Arc::new(AtomicIsize::new(0));
    let cancelled = Arc::new(AtomicBool::new(false));
    let (tx, rx) = oneshot::channel();
    let wait_s = wait.as_secs().max(1) as u32;
    let popup = Popup {
        name: name.to_string(),
        preview: preview.to_owned(),
        kind,
        hover: None,
        pressed: None,
        left_s: wait_s,
        shown_at: Instant::now(),
        tx: Some(tx),
        anim: None,
        buttons: [(Hit::Deny, [0.0; 4]), (Hit::Allow, [0.0; 4])],
        at: (0, 0),
        size: (1, 1),
    };
    let (h, c) = (hwnd.clone(), cancelled.clone());
    let r = std::thread::Builder::new().name("consent".into()).spawn(move || {
        match crate::desktop::follow() {
            Ok(Some(name)) if popup.kind == Kind::Text && !name.eq_ignore_ascii_case("Default") => return,
            Err(_) if popup.kind == Kind::Text => return,
            Err(e) => log!("confirmation popup: {e:#}"),
            _ => {}
        }
        if popup.kind == Kind::Text && crate::desktop::session_locked(false) != Some(false) { return; }
        if let Err(e) = run(popup, &h, &c) {
            log!("confirmation popup could not open: {e:#}");
        }
    });
    if let Err(e) = r {
        log!("confirmation popup thread: {e}");
    }
    Asking { hwnd, cancelled, rx }
}

fn run(mut popup: Popup, hwnd_out: &AtomicIsize, cancelled: &AtomicBool) -> windows::core::Result<()> {
    unsafe {
        if cancelled.load(Ordering::SeqCst) {
            if let Some(tx) = popup.tx.take() {
                let _ = tx.send(Answer::Cancelled);
            }
            return Ok(());
        }
        let inst = GetModuleHandleW(None)?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: theme::icon(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let ptr = Box::into_raw(Box::new(popup));
        // Unowned, so it has a taskbar button to find it by (and to flash).
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST,
            CLASS,
            &HSTRING::from(tr("远程控制", "Remote Control")),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(inst.into()),
            Some(ptr as *const _),
        );
        let hwnd = match hwnd {
            Ok(h) => h,
            Err(e) => {
                if let Some(tx) = Box::from_raw(ptr).tx.take() {
                    let _ = tx.send(Answer::NoAnswer);
                }
                return Err(e);
            }
        };
        if cancelled.load(Ordering::SeqCst) {
            finish(hwnd, Answer::Cancelled);
            return Ok(());
        }
        let _ = ChangeWindowMessageFilterEx(hwnd, WM_PEEK, MSGFLT_ALLOW, None);
        let dpi = dpi_k(hwnd);
        let size = (((WIDTH + 2.0 * SIDE) * dpi).round() as i32, ((HEIGHT + TOP + BOTTOM) * dpi).round() as i32);
        // The card, not the shadow around it, in the middle of the screen.
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let at = (sw / 2 - ((SIDE + WIDTH / 2.0) * dpi).round() as i32, sh / 2 - ((TOP + HEIGHT / 2.0) * dpi).round() as i32);
        if let Some(p) = self::popup(hwnd) {
            p.buttons = Popup::layout(dpi, p.kind);
            p.at = at;
            p.size = size;
            p.anim = Some((Anim::Open, Instant::now()));
            draw(hwnd, p);
        }
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
        if let Some(p) = self::popup(hwnd) {
            p.shown_at = Instant::now();
            p.anim = Some((Anim::Open, Instant::now()));
        }
        SetTimer(Some(hwnd), ANIM_TIMER, 10, None);
        if !SetForegroundWindow(hwnd).as_bool() {
            let _ = FlashWindow(hwnd, true);
        }
        SetTimer(Some(hwnd), TIMER, 1000, None);
        hwnd_out.store(hwnd.0 as isize, Ordering::SeqCst);
        if cancelled.load(Ordering::SeqCst) {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(1), LPARAM(0));
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        hwnd_out.store(0, Ordering::SeqCst);
        Ok(())
    }
}

/// The window's popup; valid until WM_NCDESTROY.
unsafe fn popup<'a>(hwnd: HWND) -> Option<&'a mut Popup> {
    unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Popup).as_mut() }
}

/// Sends the answer and closes; the popup is gone afterwards.
unsafe fn finish(hwnd: HWND, answer: Answer) {
    unsafe {
        if let Some(p) = popup(hwnd)
            && let Some(tx) = p.tx.take()
        {
            let _ = tx.send(answer);
        }
        let _ = DestroyWindow(hwnd);
    }
}

fn xy(lp: LPARAM) -> (i32, i32) {
    ((lp.0 & 0xffff) as i16 as i32, ((lp.0 >> 16) & 0xffff) as i16 as i32)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_NCCREATE => {
                let cs = &*(lp.0 as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_MOUSEMOVE => {
                if let Some(p) = popup(hwnd) {
                    let (x, y) = xy(lp);
                    let h = p.hit(hwnd, x, y);
                    if h != p.hover {
                        p.hover = h;
                        draw(hwnd, p);
                    }
                    let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                    let _ = TrackMouseEvent(&mut t);
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                if let Some(p) = popup(hwnd) {
                    let changed = p.hover.take().is_some() || p.pressed.take().is_some();
                    if changed {
                        draw(hwnd, p);
                    }
                }
                LRESULT(0)
            }
            WM_CAPTURECHANGED => {
                if let Some(p) = popup(hwnd)
                    && p.pressed.take().is_some()
                {
                    draw(hwnd, p);
                }
                LRESULT(0)
            }
            WM_SETCURSOR if (lp.0 & 0xffff) as u32 == HTCLIENT => {
                let hand = popup(hwnd).is_some_and(|p| p.hover.is_some());
                let _ = SetCursor(LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }).ok());
                LRESULT(1)
            }
            WM_LBUTTONDOWN => {
                if let Some(p) = popup(hwnd) {
                    let (x, y) = xy(lp);
                    let h = p.hit(hwnd, x, y);
                    if h == Some(Hit::Allow) && p.shown_at.elapsed() < COOLDOWN {
                        return LRESULT(0);
                    }
                    if h != p.pressed {
                        p.pressed = h;
                        draw(hwnd, p);
                    }
                    if h.is_some() {
                        SetCapture(hwnd);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (x, y) = xy(lp);
                let Some(p) = popup(hwnd) else { return LRESULT(0) };
                let was = p.pressed.take();
                if GetCapture() == hwnd {
                    let _ = ReleaseCapture();
                }
                // Capture changes may have drawn already; the popup is still ours.
                let Some(p) = popup(hwnd) else { return LRESULT(0) };
                let hit_now = p.hit(hwnd, x, y);
                if hit_now == Some(Hit::Allow) && p.shown_at.elapsed() < COOLDOWN {
                    if was.is_some() {
                        draw(hwnd, p);
                    }
                    return LRESULT(0);
                }
                if let (Some(w), Some(now)) = (was, hit_now)
                    && w == now
                {
                    match now {
                        Hit::Allow => finish(hwnd, Answer::Allow),
                        Hit::Deny => finish(hwnd, Answer::Deny),
                    }
                } else if was.is_some() {
                    draw(hwnd, p);
                }
                LRESULT(0)
            }
            WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => {
                finish(hwnd, Answer::Deny);
                LRESULT(0)
            }
            WM_PEEK => {
                if let Some(p) = popup(hwnd) {
                    p.anim = Some((Anim::Peek, Instant::now()));
                    SetTimer(Some(hwnd), ANIM_TIMER, 10, None);
                    draw(hwnd, p);
                }
                let _ = SetForegroundWindow(hwnd);
                LRESULT(0)
            }
            WM_TIMER if wp.0 == ANIM_TIMER => {
                if let Some(p) = popup(hwnd)
                    && !draw(hwnd, p)
                {
                    let _ = KillTimer(Some(hwnd), ANIM_TIMER);
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if let Some(p) = popup(hwnd) {
                    p.left_s = p.left_s.saturating_sub(1);
                    if p.left_s == 0 {
                        finish(hwnd, Answer::NoAnswer);
                        return LRESULT(0);
                    }
                    draw(hwnd, p);
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                finish(hwnd, if wp.0 == 1 { Answer::Cancelled } else { Answer::Deny });
                LRESULT(0)
            }
            WM_NCDESTROY => {
                let _ = KillTimer(Some(hwnd), TIMER);
                let _ = KillTimer(Some(hwnd), ANIM_TIMER);
                let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Popup;
                if !p.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    let mut b = Box::from_raw(p);
                    if let Some(tx) = b.tx.take() {
                        let _ = tx.send(Answer::Cancelled);
                    }
                }
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Draws the popup as it is now and puts it on the screen; true while it
/// is still moving.
fn draw(hwnd: HWND, p: &mut Popup) -> bool {
    let (scale, opacity, moving) = p.motion();
    if !moving {
        p.anim = None;
    }
    let look = look();
    let dpi = dpi_k(hwnd);
    let g = Geo::new(dpi, scale);
    let (w, h) = p.size;
    let mut c = Canvas::offscreen(w, h, look.bg);
    let font = |v: f32| (v * g.k).round() as i32;
    let (title, body, button) = (c.font_weight(font(15.0), 600), c.font(font(13.0), false), c.font(font(13.0), false));
    let heading = match (p.kind, is_en()) {
        (Kind::Remember, true) => format!("{} wants to remember this PC", p.name),
        (Kind::Remember, false) => format!("{} 请求互相记住本机", p.name),
        (Kind::Text, true) => format!("{} wants to send text · {}s", p.name, p.left_s),
        (Kind::Text, false) => format!("{} 想发送文字 · {} 秒后自动拒绝", p.name, p.left_s),
        (Kind::Files, true) => format!("{} wants to send files", p.name),
        (Kind::Files, false) => format!("{} 想给本机发送文件", p.name),
        (_, true) => format!("{} wants to control this PC", p.name),
        (_, false) => format!("{} 请求控制本机", p.name),
    };
    // 20 from the top; lines 20.25 and 19.5 high, 4 apart.
    c.text(&g.rect([PAD, 20.0, WIDTH - PAD, 40.25]), &heading, title, look.title, false);
    let what = match p.kind {
        Kind::Trusted => tr("信任设备", "Trusted device"),
        Kind::New { via_code: true } => tr("临时设备 · 经连接码", "Temporary device · via code"),
        Kind::New { via_code: false } => tr("临时设备 · 来自局域网", "Temporary device · on LAN"),
        Kind::Remember => tr("同意后仅互相可见，控制仍需确认", "Visible after agreeing; control still asks"),
        Kind::Text => &p.preview,
        Kind::Files => tr("仅本次允许接收文件", "Accept files for this connection only"),
    };
    let left = if p.kind == Kind::Text {
        what.to_owned()
    } else if is_en() {
        format!("{what} · Auto-deny in {}s", p.left_s)
    } else {
        format!("{what} · {} 秒后自动拒绝", p.left_s)
    };
    c.text(&g.rect([PAD, 44.25, WIDTH - PAD, 63.75]), &left, body, look.body, false);
    for (hit, at) in p.buttons {
        let lit = p.hover == Some(hit) || p.pressed == Some(hit);
        let (([fill, fill_lit, text], edge), label) = match hit {
            Hit::Allow => (look.allow, allow_label(p.kind)),
            Hit::Deny => (look.deny, deny_label()),
        };
        let b = g.rect(at);
        let outline = edge.map(|col| (col, g.k.round().max(1.0) as i32));
        c.round(&b, font(7.0), Some(if lit { fill_lit } else { fill }), outline);
        c.text(&b, label, button, text, true);
    }
    // The card, a one-pixel edge around it, and under both a shadow that is
    // a smaller box blurred and moved down (`0 18px 48px -12px`).
    let card = [g.x(0.0), g.y(0.0), g.x(WIDTH), g.y(HEIGHT)];
    let e = g.k;
    let outer = [card[0] - e, card[1] - e, card[2] + e, card[3] + e];
    let (radius, outer_radius) = (RADIUS * g.k, (RADIUS + 1.0) * g.k);
    let (shadow_a, down, blur) = look.shadow;
    let sigma = blur / 2.0 * g.k;
    let (sl, sr) = (g.x(12.0), g.x(WIDTH - 12.0));
    let (st, sb) = (g.y(12.0 + down), g.y(HEIGHT - 12.0 + down));
    let fx: Vec<f32> = (0..w).map(|x| blurred(x as f32 + 0.5, sl, sr, sigma)).collect();
    let fy: Vec<f32> = (0..h).map(|y| blurred(y as f32 + 0.5, st, sb, sigma)).collect();
    let (edge, edge_a) = look.edge;
    c.present_layered_with(hwnd, p.at.0, p.at.1, |x, y, rgb| {
        let inside = coverage(card, radius, x, y);
        let ring = (coverage(outer, outer_radius, x, y) - inside).max(0.0) * edge_a;
        let shadow = shadow_a * fx[x as usize] * fy[y as usize];
        // Stacked: the shadow (black), the edge over it, the card on top;
        // like CSS, the shadow only shows outside the card.
        let col: [f32; 3] = std::array::from_fn(|i| (rgb[i] * inside + edge[i] * ring * (1.0 - inside)) * opacity);
        let a = inside + (ring + shadow * (1.0 - ring)) * (1.0 - inside);
        (col, a * opacity)
    });
    moving
}
