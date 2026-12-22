//! The lobby's icon in the taskbar's notification area, while it runs: a
//! click opens the window, the menu opens it or quits. Closing the window
//! only hides it. A second lobby started asks this one to show its window.

use std::{cell::{Cell, RefCell}, path::{Path, PathBuf}, sync::{
    Mutex,
    OnceLock,
    atomic::{AtomicBool, AtomicIsize, Ordering},
}};

use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey},
            Shell::{
                NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIN_BALLOONHIDE, NIN_BALLOONTIMEOUT, NIN_BALLOONUSERCLICK, NOTIFYICONDATAW,
                NOTIFY_ICON_MESSAGE, Shell_NotifyIconW, ShellExecuteW,
            },
            WindowsAndMessaging::{
                AllowSetForegroundWindow, AppendMenuW, ChangeWindowMessageFilterEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
                DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, HICON,
                IMAGE_ICON, IsIconic, IsWindowVisible, LR_DEFAULTCOLOR, LR_SHARED, LoadImageW, MF_SEPARATOR, MF_STRING, MSG, MSGFLT_ALLOW,
                PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON,
                SMTO_ABORTIFHUNG, SMTO_BLOCK, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, SendMessageTimeoutW, SetForegroundWindow,
                ShowWindow, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE,
                RemovePropW, SetPropW, ShowWindowAsync, WM_HOTKEY, WM_APP, WM_COMMAND, WM_CONTEXTMENU, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_POPUP,
            },
        },
    },
    core::{HSTRING, PCWSTR, w},
};

#[path = "file_notice.rs"]
mod file_notice;

pub(super) const CLASS: PCWSTR = w!("remote-control-tray");
/// From the icon (`uCallbackMessage`).
const WM_TRAY: u32 = WM_APP + 1;
/// From a second lobby: show the window.
const WM_OPEN: u32 = WM_APP + 2;
const CMD_OPEN: usize = 1;
const CMD_QUIT: usize = 2;
const CMD_OFFLINE: usize = 4;
#[cfg(rc_local_build)]
static LOCAL_SERVICE_CONNECTED: AtomicBool = AtomicBool::new(false);
#[cfg(rc_local_build)]
pub(super) fn set_local_service_connected(connected: bool) {
    LOCAL_SERVICE_CONNECTED.store(connected, Ordering::SeqCst);
}
const CMD_RESTORE: usize = 3;
const WM_BIND_BOSS: u32 = WM_APP + 3;
const WM_TRAY_HINT: u32 = WM_APP + 4;
const WM_TRAY_TEXT: u32 = WM_APP + 5;
const WM_TRAY_FILES: u32 = WM_APP + 6;
// Read by viewers spawned while the group is hidden.
const BOSS_HIDDEN_PROP: PCWSTR = w!("remote-control.boss-hidden");
use crate::hotkeys::{Action, Hotkey, Hotkeys, win};

thread_local! {
    static BINDING: Cell<Option<(i32, Hotkey)>> = const { Cell::new(None) };
    static BOSS: Cell<Option<bool>> = const { Cell::new(None) };
    static SHELL_QUEUE: Cell<ShellQueue> = const { Cell::new(ShellQueue { text: false, hint: false }) };
    static BALLOON_BUSY: Cell<bool> = const { Cell::new(false) };
    static BALLOON_FOLDER: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}
static PROFILE: OnceLock<usize> = OnceLock::new();

fn register_boss(hwnd: HWND, next: Option<Hotkey>) -> windows::core::Result<()> {
    BINDING.with(|binding| {
        let old = binding.get();
        if old.map(|(_, key)| key) == next { return Ok(()); }
        let new = if let Some(key) = next {
            let id = if old.is_some_and(|(id, _)| id == 1) { 2 } else { 1 };
            unsafe { RegisterHotKey(Some(hwnd), id, win::win32_mods(key), key.vk().into())? };
            Some((id, key))
        } else { None };
        if let Some((id, _)) = old
            && let Err(e) = unsafe { UnregisterHotKey(Some(hwnd), id) }
        {
            if let Some((id, _)) = new
                && let Err(cleanup) = unsafe { UnregisterHotKey(Some(hwnd), id) }
            {
                crate::log!("tray: remove trial registration: {cleanup}");
            }
            return Err(e);
        }
        binding.set(new);
        Ok(())
    })
}

pub(super) fn set_boss_key(key: Option<Hotkey>) -> anyhow::Result<()> {
    let hwnd = ICON.load(Ordering::SeqCst);
    anyhow::ensure!(hwnd != 0, "{}", crate::i18n::tr("托盘尚未启动", "Tray is not ready"));
    let packed = key.map_or(0, |key| usize::from(key.vk()) | usize::from(key.modifiers()) << 8);
    let mut result = 0;
    let sent = unsafe {
        SendMessageTimeoutW(HWND(hwnd as *mut _), WM_BIND_BOSS, WPARAM(packed), LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK, 500, Some(&mut result))
    };
    anyhow::ensure!(sent.0 != 0 && result == 1, "{}",
        crate::i18n::tr("无法注册全局快捷键，可能已被系统或其他程序占用",
                       "Cannot register global shortcut. It may be in use by Windows or another app."));
    Ok(())
}

fn set_boss_hidden(hidden: bool) {
    let Some(&hash) = PROFILE.get() else { return };
    BOSS.with(|boss| {
        if hidden && boss.get().is_some() { return; }
        let icon = HWND(ICON.load(Ordering::SeqCst) as *mut _);
        if hidden {
            if let Err(e) = unsafe { SetPropW(icon, BOSS_HIDDEN_PROP, Some(HANDLE(1 as *mut _))) } {
                crate::log!("tray: publish boss mode state: {e}");
                return;
            }
        } else if boss.get().is_some() && let Err(e) = unsafe { RemovePropW(icon, BOSS_HIDDEN_PROP) } {
            crate::log!("tray: clear boss mode state: {e}");
        }
        let was_hidden = BOSS_HIDDEN.swap(hidden, Ordering::SeqCst);
        let msg = win::wm_boss_set();
        if msg != 0 {
            for hwnd in win::enum_session_windows(hash) {
                if let Err(e) = unsafe { PostMessageW(Some(hwnd), msg, WPARAM(hidden as usize), LPARAM(hash as isize)) } {
                    crate::log!("tray: boss mode notification failed: {e}");
                }
            }
        }
        if hidden {
            let visible = window().is_some_and(|h| unsafe { IsWindowVisible(h).as_bool() });
            boss.set(Some(visible));
            if visible && let Some(h) = window() {
                let _ = unsafe { ShowWindowAsync(h, SW_HIDE) };
            }
        } else if boss.take() == Some(true) && let Some(h) = window() {
            let _ = unsafe { ShowWindowAsync(h, SW_SHOW) };
        }
        if hidden {
            finish_balloon();
            SHELL_QUEUE.set(ShellQueue::default());
            WAITING_FILES.lock().unwrap().take();
            file_notice::close();
        }
        update_icon(icon, !was_hidden);
    });
}

fn toggle_boss() {
    set_boss_hidden(BOSS.with(|boss| boss.get().is_none()));
}

/// The lobby window, once it exists.
static LOBBY: AtomicIsize = AtomicIsize::new(0);
/// The icon's window, once it is up.
static ICON: AtomicIsize = AtomicIsize::new(0);
static TOLD: AtomicBool = AtomicBool::new(false);
static BOSS_HIDDEN: AtomicBool = AtomicBool::new(false);
static QUITTING: AtomicBool = AtomicBool::new(false);

struct Handlers {
    shown: Box<dyn Fn() + Send + Sync>,
    quit: Box<dyn Fn(bool) + Send + Sync>,
}

static HANDLERS: OnceLock<Handlers> = OnceLock::new();
static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();

pub fn set_window(hwnd: HWND) {
    LOBBY.store(hwnd.0 as isize, Ordering::SeqCst);
}

fn window() -> Option<HWND> {
    let h = LOBBY.load(Ordering::SeqCst);
    (h != 0).then_some(HWND(h as *mut _))
}

/// Set when `show()` is requested (including if clicked before the window handle
/// is registered during startup).
static WANT_VISIBLE: AtomicBool = AtomicBool::new(false);

pub fn want_visible() -> bool {
    WANT_VISIBLE.load(Ordering::SeqCst)
}

/// Shows the lobby window in front, and tells the backend.
pub fn show() {
    set_boss_hidden(false);
    WANT_VISIBLE.store(true, Ordering::SeqCst);
    if let Some(h) = window() {
        unsafe {
            let _ = ShowWindow(h, if IsIconic(h).as_bool() { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(h);
        }
    }
    if let Some(hs) = HANDLERS.get() {
        (hs.shown)();
    }
}

/// Hides the lobby window (the icon stays). The first time, a notification
/// says where it went.
pub fn hide() {
    WANT_VISIBLE.store(false, Ordering::SeqCst);
    if let Some(h) = window() {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
    if !TOLD.load(Ordering::SeqCst) {
        post_balloon(WM_TRAY_HINT);
    }
}

pub fn notify_text() {
    if window().is_some_and(|h| unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() }) {
        return;
    }
    post_balloon(WM_TRAY_TEXT);
}

use crate::files::progress::SavedBatch;
static WAITING_FILES: Mutex<Option<SavedBatch>> = Mutex::new(None);
pub(super) fn open_received_folder(folder: &Path) -> bool {
    if !folder.is_absolute() || !folder.is_dir() { return false; }
    let path = HSTRING::from(folder.as_os_str());
    let result = unsafe { ShellExecuteW(None, w!("open"), PCWSTR(path.as_ptr()), None, None, SW_SHOWNORMAL) };
    result.0 as isize > 32
}

pub fn notify_files(batch: SavedBatch) {
    if batch.count() == 0 { return; }
    let mut pending = WAITING_FILES.lock().unwrap();
    if !tray_visible() { return; }
    pending.get_or_insert_with(Default::default).merge(batch);
    drop(pending);
    post_balloon(WM_TRAY_FILES);
}

fn finish_balloon() -> Option<PathBuf> {
    BALLOON_BUSY.set(false);
    BALLOON_FOLDER.with(|slot| slot.borrow_mut().take())
}

// Text balloons all open the same pending-text list, so coalesce like events;
 // a file HWND and an unrelated shell balloon do not share an occupancy flag.
#[derive(Default, Copy, Clone)]
struct ShellQueue { text: bool, hint: bool }
impl ShellQueue {
    fn push(&mut self, msg: u32) {
        if msg == WM_TRAY_TEXT { self.text = true; }
        if msg == WM_TRAY_HINT { self.hint = true; }
    }
    fn take(&mut self, busy: bool) -> Option<u32> {
        if busy { return None; }
        if std::mem::take(&mut self.text) { Some(WM_TRAY_TEXT) }
        else if std::mem::take(&mut self.hint) { Some(WM_TRAY_HINT) } else { None }
    }
}
fn show_queued_shell(hwnd: HWND) {
    let mut q = SHELL_QUEUE.get();
    let next = q.take(BALLOON_BUSY.get());
    SHELL_QUEUE.set(q);
    match next {
        Some(WM_TRAY_TEXT) => notify(hwnd, crate::release::display_name(), crate::i18n::tr("收到新文字，点击查看", "New text received. Click to view.")),
        Some(WM_TRAY_HINT) if !TOLD.swap(true, Ordering::SeqCst) => notify(hwnd,
            &format!("{}{}", crate::release::display_name(), crate::i18n::tr("还在运行", " is still running")),
            crate::i18n::tr("点这里的图标打开窗口，右键可以退出", "Click this icon to open the window, or right-click to quit")),
        _ => {}
    }
}

fn show_next_file(hwnd: HWND) {
    if file_notice::active() { return; }
    let batch = WAITING_FILES.lock().unwrap().take();
    if let Some(mut batch) = batch {
        if file_notice::show(hwnd, &batch) { return; }
        if BALLOON_BUSY.get() {
            let mut pending = WAITING_FILES.lock().unwrap();
            if let Some(newer) = pending.take() { batch.merge(newer); }
            *pending = Some(batch);
            return;
        }
        let target = batch.open_target().map(Path::to_owned);
        let title = if target.is_some() { crate::i18n::tr("文件已接收 · 点击打开文件夹", "Files received · Click to open folder") }
            else { crate::i18n::tr("文件已接收", "Files received") };
        let body = format!("×{} · {}", batch.count(), batch.locations());
        notify(hwnd, title, &body);
        if BALLOON_BUSY.get() { BALLOON_FOLDER.with(|slot| *slot.borrow_mut() = target); }
    }
}

fn tray_visible() -> bool {
    !BOSS_HIDDEN.load(Ordering::SeqCst) && !QUITTING.load(Ordering::SeqCst)
}

// Serialize balloon delivery with icon removal on the tray thread.
fn post_balloon(msg: u32) {
    let icon = ICON.load(Ordering::SeqCst);
    if icon == 0 || !tray_visible() { return; }
    if let Err(e) = unsafe { PostMessageW(Some(HWND(icon as *mut _)), msg, WPARAM(0), LPARAM(0)) } {
        crate::log!("tray: post notification: {e}");
    }
}

fn notify(hwnd: HWND, title: &str, message: &str) {
    let mut nid = notify_data(hwnd);
    nid.uFlags = NIF_INFO;
    nid.dwInfoFlags = NIIF_INFO;
    for (dst, s) in [(&mut nid.szInfoTitle[..], title), (&mut nid.szInfo[..], message)] {
        let max = dst.len().saturating_sub(1);
        let mut n = 0;
        for unit in s.encode_utf16().take(max) {
            dst[n] = unit;
            n += 1;
        }
        if n > 0 && (0xD800..=0xDBFF).contains(&dst[n - 1]) {
            dst[n - 1] = 0;
        }
    }
    if unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool() {
        BALLOON_BUSY.set(true);
    } else {
        crate::log!("tray: notification unavailable");
    }
}

/// Asks the lobby already running to show its window; false if there is none
/// or it is currently shutting down.
pub fn open_running(key: &Path) -> bool {
    unsafe {
        let Some(h) = win::find_tray_window(win::profile_hash(key)) else { return false };
        // The running lobby may come to the front: this process was just started by the user.
        let _ = AllowSetForegroundWindow(u32::MAX);
        let mut res = 0usize;
        let ok = SendMessageTimeoutW(
            h,
            WM_OPEN,
            WPARAM(0),
            LPARAM(0),
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            500,
            Some(&mut res),
        );
        ok.0 != 0 && res == 1
    }
}

fn notify_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid = notify_data(hwnd);
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    unsafe {
        // Id 1: the exe's icon (build.rs), at the size the tray draws.
        // LR_SHARED reuses the shared icon handle without leaking GDI handles.
        if let Ok(m) = GetModuleHandleW(None)
            && let Ok(icon) = LoadImageW(
                Some(m.into()),
                PCWSTR(1 as _),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_DEFAULTCOLOR | LR_SHARED,
            )
        {
            nid.hIcon = HICON(icon.0);
        }
    }
    let tip: Vec<u16> = crate::release::display_name().encode_utf16().collect();
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    nid
}

fn icon_change(present: bool, hidden: bool, quitting: bool) -> Option<NOTIFY_ICON_MESSAGE> {
    match (present, hidden, quitting) {
        (true, true, false) => Some(NIM_DELETE),
        (false, false, false) => Some(NIM_ADD),
        _ => None,
    }
}

fn update_icon(hwnd: HWND, present: bool) {
    let hidden = BOSS_HIDDEN.load(Ordering::SeqCst);
    let Some(change) = icon_change(present, hidden, QUITTING.load(Ordering::SeqCst)) else { return };
    let data = if change == NIM_ADD { icon_data(hwnd) } else { notify_data(hwnd) };
    if !unsafe { Shell_NotifyIconW(change, &data) }.as_bool() {
        crate::log!("tray: icon update failed: {change:?}");
    }
}

fn menu(hwnd: HWND) {
    unsafe {
        let Ok(m) = CreatePopupMenu() else { return };
        let open_label = HSTRING::from(crate::i18n::tr("打开", "Open"));
        let quit_label = if cfg!(rc_local_build) {
            HSTRING::from(crate::i18n::tr("退出界面", "Quit Lobby"))
        } else { HSTRING::from(crate::i18n::tr("退出", "Quit")) };
        let _ = AppendMenuW(m, MF_STRING, CMD_OPEN, &open_label);
        if BOSS.with(|boss| boss.get().is_some()) {
            let label = HSTRING::from(crate::i18n::tr("恢复隐藏窗口", "Restore hidden windows"));
            let _ = AppendMenuW(m, MF_STRING, CMD_RESTORE, &label);
        }
        let _ = AppendMenuW(m, MF_SEPARATOR, 0, None);
        let _ = AppendMenuW(m, MF_STRING, CMD_QUIT, &quit_label);
        #[cfg(rc_local_build)]
        if LOCAL_SERVICE_CONNECTED.load(Ordering::SeqCst) {
            let label = HSTRING::from(crate::i18n::tr("退出并停止后台服务", "Quit and Stop Background Service"));
            let _ = AppendMenuW(m, MF_STRING, CMD_OFFLINE, &label);
        }
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        // Without this the menu stays open when clicking elsewhere.
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(m, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, p.x, p.y, Some(0), hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(m);
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY_HINT | WM_TRAY_TEXT if tray_visible() => {
            let mut q = SHELL_QUEUE.get();
            q.push(msg);
            SHELL_QUEUE.set(q);
            show_queued_shell(hwnd);
        }
        WM_TRAY_FILES if tray_visible() => show_next_file(hwnd),
        WM_TRAY => match (lp.0 & 0xffff) as u32 {
            NIN_BALLOONUSERCLICK if tray_visible() => {
                if let Some(folder) = finish_balloon() {
                    let _ = open_received_folder(&folder);
                } else {
                    show();
                }
                show_queued_shell(hwnd);
                post_balloon(WM_TRAY_FILES);
            }
            NIN_BALLOONHIDE | NIN_BALLOONTIMEOUT => {
                finish_balloon();
                show_queued_shell(hwnd);
                post_balloon(WM_TRAY_FILES);
            }
            WM_LBUTTONUP if tray_visible() => show(),
            WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd),
            _ => {}
        },
        WM_OPEN => {
            if QUITTING.load(Ordering::SeqCst) {
                return LRESULT(0);
            }
            show();
            return LRESULT(1);
        }
        WM_BIND_BOSS => {
            let key = if wp.0 == 0 { None } else {
                let Ok(key) = Hotkey::from_vk(wp.0 as u8, (wp.0 >> 8) as u8) else { return LRESULT(0) };
                Some(key)
            };
            return match register_boss(hwnd, key) {
                Ok(()) => LRESULT(1),
                Err(e) => {
                    crate::log!("tray: register boss key: {e}");
                    LRESULT(0)
                }
            };
        }
        WM_HOTKEY if BINDING.with(|b| b.get().is_some_and(|(id, _)| id as usize == wp.0)) => toggle_boss(),
        m if m != 0 && m == win::wm_boss_toggle() => {
            if PROFILE.get().copied() == Some(lp.0 as usize) && BINDING.with(|b| b.get().is_some()) {
                toggle_boss();
            }
        }
        WM_COMMAND if wp.0 & 0xffff == CMD_OPEN => show(),
        WM_COMMAND if wp.0 & 0xffff == CMD_RESTORE => set_boss_hidden(false),
        WM_COMMAND if wp.0 & 0xffff == CMD_QUIT || (cfg!(rc_local_build) && wp.0 & 0xffff == CMD_OFFLINE) => {
            let offline = !cfg!(rc_local_build) || wp.0 & 0xffff == CMD_OFFLINE;
            file_notice::close();
            if !QUITTING.swap(true, Ordering::SeqCst) {
                set_boss_hidden(false);
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &notify_data(hwnd));
                    ICON.store(0, Ordering::SeqCst);
                    if let Some(h) = window() {
                        let _ = ShowWindow(h, SW_HIDE);
                    }
                    let _ = register_boss(hwnd, None);
                    win::clear_window_profile(hwnd);
                    let _ = DestroyWindow(hwnd);
                    PostQuitMessage(0);
                }
                if HANDLERS.get().is_some() {
                    std::thread::spawn(move || {
                        if let Some(hs) = HANDLERS.get() {
                            (hs.quit)(offline);
                        }
                    });
                }
            }
            return LRESULT(0);
        }
        // Explorer restarted: the icon is gone from the new taskbar.
        m if Some(&m) == TASKBAR_CREATED.get() => {
            finish_balloon();
            update_icon(hwnd, false);
            if tray_visible() { show_queued_shell(hwnd); }
            post_balloon(WM_TRAY_FILES);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Puts the icon up, on a thread of its own. `shown`: the window was shown
/// from the icon (or by a second lobby); `quit`: 退出 in the menu.
pub fn spawn(key: &Path, shown: impl Fn() + Send + Sync + 'static, quit: impl Fn(bool) + Send + Sync + 'static) {
    let _ = PROFILE.set(win::profile_hash(key));
    let boss_key = Hotkeys::load_for_key(key).get(Action::Boss);
    let _ = HANDLERS.set(Handlers { shown: Box::new(shown), quit: Box::new(quit) });
    std::thread::Builder::new()
        .name("tray".into())
        .spawn(move || unsafe {
            let taskbar_created = RegisterWindowMessageW(&HSTRING::from("TaskbarCreated"));
            let _ = TASKBAR_CREATED.set(taskbar_created);
            let Ok(module) = GetModuleHandleW(None) else { return };
            let class = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: module.into(), lpszClassName: CLASS, ..Default::default() };
            RegisterClassW(&class);
            // A hidden top-level window: message-only windows miss TaskbarCreated.
            let Ok(hwnd) =
                CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, w!("remote control tray"), WS_POPUP, 0, 0, 0, 0, None, None, Some(module.into()), None)
            else {
                return;
            };
            // Allow medium-integrity relaunch (WM_OPEN), viewers (boss toggle), and Explorer
            // (TaskbarCreated) to reach the tray window even if the lobby runs elevated.
            let _ = ChangeWindowMessageFilterEx(hwnd, WM_OPEN, MSGFLT_ALLOW, None);
            let boss_toggle = win::wm_boss_toggle();
            if boss_toggle != 0 {
                let _ = ChangeWindowMessageFilterEx(hwnd, boss_toggle, MSGFLT_ALLOW, None);
            }
            if taskbar_created != 0 {
                let _ = ChangeWindowMessageFilterEx(hwnd, taskbar_created, MSGFLT_ALLOW, None);
            }
            win::set_window_profile(hwnd, *PROFILE.get().unwrap());
            if let Err(e) = register_boss(hwnd, boss_key) {
                crate::log!("tray: register startup boss key: {e}");
            }
            update_icon(hwnd, false);
            ICON.store(hwnd.0 as isize, Ordering::SeqCst);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .expect("tray thread");
}

#[test]
fn tray_icon_changes_only_on_visibility_edges() {
    assert_eq!(icon_change(true, true, false), Some(NIM_DELETE));
    assert_eq!(icon_change(false, false, false), Some(NIM_ADD));
    assert_eq!(icon_change(true, false, false), None); // WM_OPEN while visible
    assert_eq!(icon_change(false, true, false), None); // Explorer restarted while hidden
    assert_eq!(icon_change(false, false, true), None); // CMD_QUIT clears boss mode
}

#[test]
fn file_popup_does_not_discard_text_queued_behind_a_shell_balloon() {
    let mut q = ShellQueue::default();
    q.push(WM_TRAY_HINT);
    q.push(WM_TRAY_TEXT);
    q.push(WM_TRAY_TEXT);
    assert_eq!(q.take(true), None);
    assert_eq!(q.take(false), Some(WM_TRAY_TEXT));
    assert_eq!(q.take(true), None);
    assert_eq!(q.take(false), Some(WM_TRAY_HINT));
    assert_eq!(q.take(false), None);
}
