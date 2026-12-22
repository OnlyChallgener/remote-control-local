//! Windows service updates run in the helper's desktop. The user's launcher
//! is independent of the helper; starting another copy merely wakes the old one.
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
        UI::WindowsAndMessaging::{
            FindWindowExW, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, SendMessageTimeoutW,
            SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_CLOSE, WM_NULL,
        },
    },
    core::{PCWSTR, w},
};

use crate::{goaway, install};
#[cfg(not(test))]
use super::tray::CLASS as TRAY_CLASS;
#[cfg(test)]
const TRAY_CLASS: PCWSTR = w!("remote-control-handoff-test-tray");
#[cfg(test)]
mod tests;

fn windows(class: PCWSTR, title: PCWSTR) -> impl Iterator<Item = (HWND, u32)> {
    let mut last = None;
    std::iter::from_fn(move || unsafe {
        let hwnd = FindWindowExW(None, last, class, title).ok()?;
        last = Some(hwnd);
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        Some((hwnd, pid))
    })
}

fn window(pid: u32, class: PCWSTR, title: PCWSTR) -> Option<HWND> {
    windows(class, title).find_map(|(hwnd, owner)| (owner == pid).then_some(hwnd))
}

fn visible(pid: u32) -> Option<bool> {
    window(pid, PCWSTR::null(), w!("Remote Control")).map(|hwnd| unsafe { IsWindowVisible(hwnd).as_bool() })
}

fn ready(pid: u32, hidden: bool) -> bool {
    let Some(hwnd) = window(pid, PCWSTR::null(), w!("Remote Control")) else { return false };
    window(pid, TRAY_CLASS, PCWSTR::null()).is_some()
        && window(pid, goaway::WINDOW_CLASS, PCWSTR::null()).is_some()
        && unsafe {
            IsWindowVisible(hwnd).as_bool() != hidden
                && SendMessageTimeoutW(hwnd, WM_NULL, Default::default(), Default::default(),
                    SMTO_ABORTIFHUNG | SMTO_BLOCK, 250, None).0 != 0
        }
}

pub(crate) struct Lobby {
    pid: u32,
    // Pin the original process, not just its PID, across replacement and restart.
    process: OwnedHandle,
}

impl Lobby {
    fn open(pid: u32) -> Result<Self> {
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid)? };
        let process = unsafe { OwnedHandle::from_raw_handle(handle.0) };
        Ok(Self { pid, process })
    }

    fn running(&self) -> bool {
        unsafe { WaitForSingleObject(HANDLE(self.process.as_raw_handle()), 0) == WAIT_TIMEOUT }
    }
}

/// Match only this installation's tray on this desktop, before swapping files.
/// A service, helper or viewer sharing the same binary never owns a tray.
pub(crate) fn capture(target: &Path) -> Result<Option<Lobby>> {
    let mut lobby = None;
    for (_, pid) in windows(TRAY_CLASS, PCWSTR::null()) {
        let Some(image) = install::process_image_path(pid) else { continue };
        if !install::same_file(&image, target) { continue; }
        ensure!(lobby.is_none(), "multiple lobbies using this installation");
        lobby = Some(Lobby::open(pid)?);
    }
    Ok(lobby)
}

pub(crate) fn handoff(
    old: Option<Lobby>, was_open: bool, target: &Path, backup: &Path,
    launch: impl FnOnce(bool) -> Result<u32>,
) -> Result<()> {
    let Some(old) = old else {
        ensure!(!was_open, "could not identify the previous lobby");
        return Ok(()); // No lobby was running. Don't create one on unattended hosts.
    };
    ensure!(old.running(), "previous lobby already exited");
    ensure!(install::process_image_path(old.pid).is_some_and(|p| install::same_file(&p, backup)),
        "previous lobby is not using this update's backup");
    let hidden = !visible(old.pid).context("previous lobby window unavailable")?;
    let exit = window(old.pid, goaway::WINDOW_CLASS, PCWSTR::null()).context("no lobby shutdown window")?;
    // WM_CLOSE on the *goaway* window runs goodbye(), not tray Quit (which
    // would stop the freshly updated service). This also works on older versions.
    install::active_console_session()?;
    let mut owner = 0;
    unsafe { GetWindowThreadProcessId(exit, Some(&mut owner)); }
    ensure!(owner == old.pid && old.running() && window(owner, TRAY_CLASS, PCWSTR::null()).is_some(),
        "previous lobby changed during handoff");
    unsafe { PostMessageW(Some(exit), WM_CLOSE, Default::default(), Default::default())?; }
    let handle = HANDLE(old.process.as_raw_handle());
    ensure!(unsafe { WaitForSingleObject(handle, 5_000) } == WAIT_OBJECT_0, "previous lobby did not exit");

    let pid = launch(hidden)?;
    let replacement = Lobby::open(pid)?;
    ensure!(install::process_image_path(pid).is_some_and(|p| install::same_file(&p, target)),
        "replacement lobby image mismatch");
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        ensure!(replacement.running(), "replacement lobby exited before startup");
        if ready(pid, hidden) && replacement.running() { return Ok(()); }
        ensure!(Instant::now() < deadline, "replacement lobby did not become ready");
        std::thread::sleep(Duration::from_millis(100));
    }
}
