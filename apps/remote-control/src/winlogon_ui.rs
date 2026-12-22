//! Windows 10/11 Winlogon (`LogonUI.exe`) UI Automation helper for remote auto-unlock.
//!
//! Runs on a short-lived worker thread that attaches to the `Winlogon` desktop *before*
//! initializing COM/UIA, so the persistent input-injection thread never acquires COM
//! hooks/windows that would block future `SetThreadDesktop` calls.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, TreeScope_Children,
    UIA_InvokePatternId, UIA_SelectionItemPatternId, UIA_TogglePatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};
use windows::core::Interface;

const CT_BUTTON: i32 = 50000;
const CT_EDIT: i32 = 50004;
const CT_HYPERLINK: i32 = 50005;
const CT_LIST_ITEM: i32 = 50007;
const CT_TEXT: i32 = 50020;
const CT_CUSTOM: i32 = 50025;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrepareOutcome {
    /// Target credential input box is visible and focused.
    Ready,
    /// Active desktop is no longer Winlogon (unlocked or curtain not dismissed).
    NotWinlogon,
    /// UIA could not confirm or switch the tile; caller may still attempt typing.
    Fallback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CredKind {
    Pin,
    Password,
    Unknown,
}

struct Node {
    el: IUIAutomationElement,
    ct_id: i32,
    name: String,
    auto_id: String,
    is_password: bool,
    enabled: bool,
    rect: RECT,
}

struct ComGuard(bool);

impl ComGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

/// Ensures the requested PIN or Password input box is visible and focused on the
/// `Winlogon` desktop (switching away from Fingerprint / Face / mismatched tiles
/// via "Sign-in options" / "登录选项" when needed).
pub fn prepare_credential_input(is_pin: bool) -> PrepareOutcome {
    let handle = std::thread::Builder::new()
        .name("winlogon-uia".into())
        .spawn(move || prepare_on_worker(is_pin));
    match handle {
        Ok(h) => h.join().unwrap_or(PrepareOutcome::Fallback),
        Err(e) => {
            crate::log!("winlogon uia: spawn failed: {e}");
            PrepareOutcome::Fallback
        }
    }
}

fn prepare_on_worker(is_pin: bool) -> PrepareOutcome {
    if let Err(e) = crate::desktop::follow() {
        crate::log!("winlogon uia: desktop::follow failed: {e:#}");
        return PrepareOutcome::Fallback;
    }
    if !crate::desktop::is_winlogon_desktop() {
        return PrepareOutcome::NotWinlogon;
    }

    let _com = ComGuard::init();
    let uia: IUIAutomation = match unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) } {
        Ok(u) => u,
        Err(e) => {
            crate::log!("winlogon uia: CoCreateInstance failed: {e}");
            return PrepareOutcome::Fallback;
        }
    };

    let deadline = Instant::now() + Duration::from_millis(2800);
    let mut clicked_options = false;
    let mut clicked_tile = false;
    let mut logged_snapshot = false;

    for step in 0..6 {
        if Instant::now() >= deadline {
            break;
        }
        if !crate::desktop::is_winlogon_desktop() {
            return PrepareOutcome::NotWinlogon;
        }

        let nodes = collect_visible_nodes(&uia);
        if !logged_snapshot || step == 1 {
            logged_snapshot = true;
            log_node_summary(step, &nodes);
        }

        // 1. Check if a credential Edit box is already visible.
        if let Some(edit) = nodes.iter().find(|n| n.ct_id == CT_EDIT && n.enabled) {
            let kind = classify_edit(&edit.name, &edit.auto_id);
            let want = if is_pin { CredKind::Pin } else { CredKind::Password };
            let matches = kind == want || kind == CredKind::Unknown || clicked_tile;
            if matches {
                let _ = unsafe { edit.el.SetFocus() };
                crate::log!(
                    "winlogon uia: focused credential edit (name={:?}, auto_id={:?}, kind={kind:?}, is_pin={is_pin})",
                    edit.name,
                    edit.auto_id
                );
                std::thread::sleep(Duration::from_millis(120));
                return PrepareOutcome::Ready;
            }
            crate::log!(
                "winlogon uia: edit box kind {kind:?} mismatches requested is_pin={is_pin}; switching provider"
            );
        }

        // 2. If a blocking "OK / 确定" button is shown (e.g. failed login error or logon banner) without an Edit box, dismiss it.
        if !nodes.iter().any(|n| n.ct_id == CT_EDIT && n.enabled)
            && let Some(ok_btn) = nodes.iter().find(|n| n.enabled && is_ok_button(n.ct_id, &n.name, &n.auto_id))
        {
            crate::log!("winlogon uia: dismissing OK button (name={:?}, auto_id={:?})", ok_btn.name, ok_btn.auto_id);
            activate_node(ok_btn);
            std::thread::sleep(Duration::from_millis(350));
            continue;
        }

        // 3. If the target provider tile (PIN or Password) is visible in Sign-in options, select it.
        if !clicked_tile
            && let Some(tile) = nodes
                .iter()
                .find(|n| n.enabled && is_provider_tile(n.ct_id, &n.name, &n.auto_id, is_pin))
        {
            crate::log!(
                "winlogon uia: activating provider tile (name={:?}, auto_id={:?}, ct={}, is_pin={is_pin})",
                tile.name,
                tile.auto_id,
                tile.ct_id
            );
            activate_node(tile);
            clicked_tile = true;
            std::thread::sleep(Duration::from_millis(400));
            continue;
        }

        // 4. Otherwise click "Sign-in options" / "登录选项" to reveal provider tiles.
        if !clicked_options
            && let Some(opt) = nodes
                .iter()
                .find(|n| n.enabled && is_sign_in_options(n.ct_id, &n.name, &n.auto_id))
        {
            crate::log!(
                "winlogon uia: activating sign-in options (name={:?}, auto_id={:?}, ct={})",
                opt.name,
                opt.auto_id,
                opt.ct_id
            );
            activate_node(opt);
            clicked_options = true;
            std::thread::sleep(Duration::from_millis(400));
            continue;
        }

        std::thread::sleep(Duration::from_millis(200));
    }

    crate::log!("winlogon uia: did not confirm target edit box within budget; falling back to direct typing");
    PrepareOutcome::Fallback
}

fn collect_visible_nodes(uia: &IUIAutomation) -> Vec<Node> {
    let fg = unsafe { GetForegroundWindow() };
    let root = if !fg.0.is_null() {
        unsafe { uia.ElementFromHandle(fg) }
            .ok()
            .or_else(|| unsafe { uia.GetRootElement() }.ok())
    } else {
        unsafe { uia.GetRootElement() }.ok()
    };
    let Some(root) = root else { return Vec::new() };
    let Ok(cond) = (unsafe { uia.CreateTrueCondition() }) else {
        return Vec::new();
    };

    let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
    queue.push_back((root, 0));
    let mut out = Vec::new();
    let mut visited = 0usize;

    while let Some((el, depth)) = queue.pop_front() {
        visited += 1;
        if visited > 400 {
            break;
        }
        unsafe {
            let ct_id = el.CurrentControlType().map(|c| c.0).unwrap_or(0);
            let name = el.CurrentName().map(|s| s.to_string()).unwrap_or_default();
            let auto_id = el.CurrentAutomationId().map(|s| s.to_string()).unwrap_or_default();
            let enabled = el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false);
            let offscreen = el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false);
            let is_password = el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);
            let rect = el.CurrentBoundingRectangle().unwrap_or_default();
            let visible = !offscreen && (rect.right - rect.left) > 0 && (rect.bottom - rect.top) > 0;

            if visible && (ct_id == CT_EDIT || !name.trim().is_empty() || !auto_id.trim().is_empty()) {
                out.push(Node {
                    el: el.clone(),
                    ct_id,
                    name,
                    auto_id,
                    is_password,
                    enabled,
                    rect,
                });
            }

            if depth < 10
                && let Ok(children) = el.FindAll(TreeScope_Children, &cond)
                && let Ok(len) = children.Length()
            {
                for i in 0..len.min(100) {
                    if let Ok(ch) = children.GetElement(i) {
                        queue.push_back((ch, depth + 1));
                    }
                }
            }
        }
    }
    out
}

fn log_node_summary(step: usize, nodes: &[Node]) {
    let mut parts = Vec::new();
    for n in nodes {
        if matches!(n.ct_id, CT_BUTTON | CT_EDIT | CT_HYPERLINK | CT_LIST_ITEM | CT_CUSTOM)
            || n.is_password
        {
            parts.push(format!(
                "[ct={} name={:?} id={:?} en={} pw={}]",
                n.ct_id, n.name, n.auto_id, n.enabled, n.is_password
            ));
            if parts.len() >= 18 {
                break;
            }
        }
    }
    crate::log!("winlogon uia step={step} nodes={}: {}", nodes.len(), parts.join(" "));
}

fn activate_node(node: &Node) {
    unsafe {
        if let Ok(p) = node.el.GetCurrentPattern(UIA_InvokePatternId)
            && let Ok(inv) = p.cast::<IUIAutomationInvokePattern>()
            && inv.Invoke().is_ok()
        {
            return;
        }
        if let Ok(p) = node.el.GetCurrentPattern(UIA_SelectionItemPatternId)
            && let Ok(sel) = p.cast::<IUIAutomationSelectionItemPattern>()
            && sel.Select().is_ok()
        {
            return;
        }
        if let Ok(p) = node.el.GetCurrentPattern(UIA_TogglePatternId)
            && let Ok(tog) = p.cast::<IUIAutomationTogglePattern>()
            && tog.Toggle().is_ok()
        {
            return;
        }
    }
    click_rect_center(node.rect);
}

fn click_rect_center(rect: RECT) {
    let cx = (rect.left + rect.right) / 2;
    let cy = (rect.top + rect.bottom) / 2;
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        let nx = (((cx - vx) as f64) * 65535.0 / (vw as f64)).round().clamp(0.0, 65535.0) as i32;
        let ny = (((cy - vy) as f64) * 65535.0 / (vh as f64)).round().clamp(0.0, 65535.0) as i32;
        let base = MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        let inputs = [
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT { dx: nx, dy: ny, dwFlags: base | MOUSEEVENTF_MOVE, ..Default::default() },
                },
            },
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT { dx: nx, dy: ny, dwFlags: base | MOUSEEVENTF_LEFTDOWN, ..Default::default() },
                },
            },
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT { dx: nx, dy: ny, dwFlags: base | MOUSEEVENTF_LEFTUP, ..Default::default() },
                },
            },
        ];
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

fn has_ascii_word(haystack_lower: &str, word: &str) -> bool {
    let bytes = haystack_lower.as_bytes();
    let wb = word.as_bytes();
    if wb.is_empty() || bytes.len() < wb.len() {
        return false;
    }
    let mut i = 0;
    while i + wb.len() <= bytes.len() {
        if &bytes[i..i + wb.len()] == wb {
            let left_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            let right_ok = i + wb.len() == bytes.len() || !bytes[i + wb.len()].is_ascii_alphanumeric();
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn is_recovery_or_non_tile(name_lower: &str, auto_lower: &str) -> bool {
    const EXCLUDE: &[&str] = &[
        "forgot",
        "reset",
        "setup",
        "set up",
        "忘记",
        "忘記",
        "重置",
        "重設",
        "picture",
        "图片",
        "圖片",
        "ピクチャ",
        "사진",
        "bild",
    ];
    EXCLUDE.iter().any(|k| name_lower.contains(k) || auto_lower.contains(k))
}

fn classify_edit(name: &str, auto_id: &str) -> CredKind {
    let n = name.trim().to_lowercase();
    let a = auto_id.trim().to_lowercase();
    // Check visible Name first: Win11 LogonUI often uses AutomationId "PasswordField_*" even for PIN.
    if has_ascii_word(&n, "pin") || n.contains("个人识别码") || n.contains("個人識別碼") {
        return CredKind::Pin;
    }
    if n.contains("password")
        || n.contains("密码")
        || n.contains("密碼")
        || n.contains("パスワード")
        || n.contains("암호")
        || n.contains("passwort")
        || n.contains("mot de passe")
        || n.contains("contraseña")
    {
        return CredKind::Password;
    }
    if has_ascii_word(&a, "pin") {
        return CredKind::Pin;
    }
    CredKind::Unknown
}

fn is_ok_button(ct_id: i32, name: &str, auto_id: &str) -> bool {
    if ct_id != CT_BUTTON {
        return false;
    }
    let n = name.trim().to_lowercase();
    let a = auto_id.trim().to_lowercase();
    a == "okbutton" || a == "submitbutton" && (n == "ok" || n == "确定" || n == "確定") || n == "ok" || n == "确定" || n == "確定"
}

fn is_sign_in_options(ct_id: i32, name: &str, auto_id: &str) -> bool {
    if !matches!(ct_id, CT_BUTTON | CT_HYPERLINK | CT_TEXT | CT_CUSTOM) {
        return false;
    }
    let n = name.trim().to_lowercase();
    let a = auto_id.trim().to_lowercase();
    if a.starts_with("signinoptionsitem") {
        return false;
    }
    if a == "signinoptionslink" || a.contains("credentialprovideroptions") || a.contains("optionslink") {
        return true;
    }
    const LABELS: &[&str] = &[
        "登录选项",
        "登入選項",
        "sign-in options",
        "sign in options",
        "サインイン オプション",
        "로그인 옵션",
        "anmeldeoptionen",
        "options de connexion",
        "opciones de inicio de sesión",
    ];
    LABELS.iter().any(|l| n == *l || n.contains(l))
}

fn is_provider_tile(ct_id: i32, name: &str, auto_id: &str, is_pin: bool) -> bool {
    if !matches!(ct_id, CT_BUTTON | CT_LIST_ITEM | CT_HYPERLINK | CT_CUSTOM) {
        return false;
    }
    let n = name.trim().to_lowercase();
    let a = auto_id.trim().to_lowercase();
    if n.is_empty() && a.is_empty() {
        return false;
    }
    if is_recovery_or_non_tile(&n, &a) || is_sign_in_options(ct_id, name, auto_id) {
        return false;
    }
    // Language-independent Windows Credential Provider CLSIDs used by LogonUI `SignInOptionsItem_{GUID}`.
    const PIN_PROVIDER_GUID: &str = "{d6886603-9d2f-4eb2-b667-1971041fa96b}";
    const MSA_PASSWORD_GUID: &str = "{f8a0b131-5f68-486c-8040-7e8fc3c85bb6}";
    const LOCAL_PASSWORD_GUID: &str = "{60b78e88-ead8-445c-9cfd-0b87f74ea6cd}";
    if is_pin {
        a.contains(PIN_PROVIDER_GUID)
            || has_ascii_word(&n, "pin")
            || n.contains("个人识别码")
            || n.contains("個人識別碼")
            || has_ascii_word(&a, "pin")
    } else {
        let is_pw = a.contains(MSA_PASSWORD_GUID)
            || a.contains(LOCAL_PASSWORD_GUID)
            || n.contains("password")
            || n.contains("密码")
            || n.contains("密碼")
            || n.contains("パスワード")
            || n.contains("암호")
            || n.contains("passwort")
            || n.contains("mot de passe")
            || n.contains("contraseña")
            || a.contains("passwordprovider");
        is_pw && !has_ascii_word(&n, "pin")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_pin_and_password_edits_across_locales() {
        assert_eq!(classify_edit("PIN", "PasswordField_2"), CredKind::Pin);
        assert_eq!(classify_edit("输入 PIN", "PasswordField_0"), CredKind::Pin);
        assert_eq!(classify_edit("密码", "PasswordField_0"), CredKind::Password);
        assert_eq!(classify_edit("Password", "PasswordField_0"), CredKind::Password);
        assert_eq!(classify_edit("", "PasswordField_0"), CredKind::Unknown);
    }

    #[test]
    fn matches_sign_in_options_and_provider_tiles_in_zh_and_en() {
        assert!(is_sign_in_options(CT_HYPERLINK, "登录选项", "SignInOptionsLink"));
        assert!(is_sign_in_options(CT_HYPERLINK, "Sign-in options", ""));
        assert!(is_sign_in_options(CT_BUTTON, "任意の言語", "CredentialProviderOptionsLink"));
        assert!(!is_sign_in_options(
            CT_BUTTON,
            "PIN",
            "SignInOptionsItem_{D6886603-9D2F-4EB2-B667-1971041FA96B}"
        ));

        assert!(is_provider_tile(
            CT_BUTTON,
            "PIN",
            "SignInOptionsItem_{D6886603-9D2F-4EB2-B667-1971041FA96B}",
            true
        ));
        assert!(is_provider_tile(
            CT_BUTTON,
            "任意语言",
            "SignInOptionsItem_{D6886603-9D2F-4EB2-B667-1971041FA96B}",
            true
        ));
        assert!(is_provider_tile(CT_LIST_ITEM, "Windows Hello PIN", "", true));
        assert!(!is_provider_tile(CT_HYPERLINK, "忘记了我的 PIN", "", true));
        assert!(!is_provider_tile(CT_HYPERLINK, "I forgot my PIN", "", true));
        assert!(!is_provider_tile(
            CT_BUTTON,
            "Microsoft 账户密码",
            "SignInOptionsItem_{F8A0B131-5F68-486C-8040-7E8FC3C85BB6}",
            true
        ));
        assert!(!is_provider_tile(
            CT_BUTTON,
            "指纹",
            "SignInOptionsItem_{BEC09223-B018-416D-A0AC-523971B639F5}",
            true
        ));

        assert!(is_provider_tile(
            CT_BUTTON,
            "Microsoft 账户密码",
            "SignInOptionsItem_{F8A0B131-5F68-486C-8040-7E8FC3C85BB6}",
            false
        ));
        assert!(is_provider_tile(
            CT_BUTTON,
            "任意语言",
            "SignInOptionsItem_{60B78E88-EAD8-445C-9CFD-0B87F74EA6CD}",
            false
        ));
        assert!(is_provider_tile(CT_LIST_ITEM, "Password", "", false));
        assert!(!is_provider_tile(CT_BUTTON, "图片密码", "", false));
        assert!(!is_provider_tile(CT_BUTTON, "Picture password", "", false));
        assert!(!is_provider_tile(
            CT_BUTTON,
            "PIN",
            "SignInOptionsItem_{D6886603-9D2F-4EB2-B667-1971041FA96B}",
            false
        ));
    }

    #[test]
    fn matches_ok_buttons() {
        assert!(is_ok_button(CT_BUTTON, "确定", ""));
        assert!(is_ok_button(CT_BUTTON, "OK", ""));
        assert!(is_ok_button(CT_BUTTON, "", "OkButton"));
        assert!(!is_ok_button(CT_EDIT, "OK", ""));
    }
}