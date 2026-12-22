//! Exercise real Windows image replacement and the existing graceful-shutdown
//! window without touching the installed service, user profile or production tray.
use super::*;
use std::{fs, os::windows::process::CommandExt, process::Command};
use windows::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, RegisterClassW,
        SW_SHOWNOACTIVATE, ShowWindow, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    },
};

#[test]
#[ignore = "child process for windows_lobby_update_handoff"]
fn lobby_child() {
    let hidden = std::env::var("RC_TEST_LOBBY_HIDDEN").unwrap() == "1";
    goaway::install(false);
    unsafe {
        let instance = GetModuleHandleW(None).unwrap();
        extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        let class = WNDCLASSW {
            hInstance: instance.into(), lpszClassName: TRAY_CLASS,
            lpfnWndProc: Some(wndproc), ..Default::default()
        };
        assert_ne!(RegisterClassW(&class), 0);
        let create = |class: PCWSTR, title: PCWSTR| {
            CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, class, title, WS_POPUP,
                -32000, -32000, 1, 1, None, None, Some(instance.into()), None,
            ).unwrap()
        };
        let _tray = create(TRAY_CLASS, w!(""));
        let main = create(w!("STATIC"), w!("Remote Control"));
        if !hidden { let _ = ShowWindow(main, SW_SHOWNOACTIVATE); }
        let deadline = Instant::now() + Duration::from_secs(25);
        while !goaway::requested() {
            assert!(Instant::now() < deadline, "fixture shutdown timeout");
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&msg); }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn windows_lobby_update_handoff() -> Result<()> {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_micros();
    let root = std::env::temp_dir().join(format!("rc-handoff-{}-{stamp}", std::process::id()));
    fs::create_dir(&root)?;
    let result = exercise(&root, false).and_then(|()| exercise(&root, true));
    // Windows may keep a just-exited image mapped briefly. Never reuse its path.
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        match fs::remove_dir_all(&root) {
            Ok(()) => break,
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(150));
            }
            Err(e) => return result.and(Err(e).context("remove isolated lobby fixtures")),
        }
    }
    result
}

fn exercise(root: &Path, hidden: bool) -> Result<()> {
    let dir = root.join(if hidden { "tray" } else { "visible" });
    fs::create_dir(&dir)?;
    let target = dir.join("fixture.exe");
    let backup = dir.join("fixture.exe.update-backup");
    let staged = dir.join("fixture.new.exe");
    let exe = std::env::current_exe()?;
    let spawn = |hidden| {
        Command::new(&target)
            .args(["--exact", "lobby::handoff::tests::lobby_child", "--ignored"])
            .env("RC_TEST_LOBBY_HIDDEN", if hidden { "1" } else { "0" })
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .spawn()
    };
    {
        fs::copy(&exe, &target).context("copy initial fixture")?;
        fs::copy(&exe, &staged).context("copy replacement fixture")?;
        assert!(capture(&target)?.is_none());
        handoff(None, false, &target, &backup, |_| panic!("must not open an absent lobby"))?;
        assert!(handoff(None, true, &target, &backup, |_| unreachable!()).is_err());
        let mut child = spawn(hidden).context("start initial lobby")?;
        let pid = child.id();
        let deadline = Instant::now() + Duration::from_secs(8);
        while visible(pid) != Some(!hidden) || window(pid, goaway::WINDOW_CLASS, PCWSTR::null()).is_none() {
            ensure!(Instant::now() < deadline && child.try_wait()?.is_none(), "fixture did not start");
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(capture(&staged)?.is_none());
        let old = capture(&target)?.context("capture original tray")?;
        assert_eq!(old.pid, pid);
        crate::update::replace_installed(&target, &staged, &backup)?;
        eprintln!("old PID={pid}, mapped={:?}", install::process_image_path(pid));
        let mut new_child = None;
        handoff(Some(old), !hidden, &target, &backup, |background| {
            assert_eq!(background, hidden);
            let new = spawn(background).context("start replacement lobby")?;
            let new_pid = new.id();
            new_child = Some(new);
            Ok(new_pid)
        })?;
        assert!(child.wait()?.success());
        let mut new = new_child.unwrap();
        assert_ne!(new.id(), pid);
        assert_eq!(visible(new.id()), Some(!hidden));
        eprintln!("new PID={}, visible={}, graceful exit confirmed", new.id(), !hidden);
        let exit = window(new.id(), goaway::WINDOW_CLASS, PCWSTR::null()).context("new exit window")?;
        unsafe { PostMessageW(Some(exit), WM_CLOSE, Default::default(), LPARAM(0))?; }
        assert!(new.wait()?.success());
    }
    Ok(())
}
