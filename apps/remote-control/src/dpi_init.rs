//! Set the strongest supported process DPI mode before any window is created.
use windows::{
    Win32::{
        Foundation::{E_ACCESSDENIED, E_NOTIMPL, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, GetLastError},
        System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
        UI::{HiDpi::{DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            PROCESS_PER_MONITOR_DPI_AWARE, SetProcessDpiAwareness}, WindowsAndMessaging::SetProcessDPIAware},
    },
    core::{BOOL, s, w},
};

pub(crate) fn setup_process() {
    unsafe {
        // user32 is already imported. A manifest may have set the mode before main.
        if let Some(proc) = GetModuleHandleW(w!("user32.dll")).ok()
            .and_then(|lib| GetProcAddress(lib, s!("SetProcessDpiAwarenessContext")))
        {
            let set: unsafe extern "system" fn(DPI_AWARENESS_CONTEXT) -> BOOL = std::mem::transmute(proc);
            if set(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).as_bool() { return; }
            match GetLastError() {
                ERROR_ACCESS_DENIED => return,
                ERROR_INVALID_PARAMETER => {}
                error => { eprintln!("Cannot set per-monitor DPI v2: {error:?}"); return; }
            }
        }
        match SetProcessDpiAwareness(PROCESS_PER_MONITOR_DPI_AWARE) {
            Ok(()) => {}
            Err(e) if e.code() == E_ACCESSDENIED => {}
            Err(e) if e.code() == E_NOTIMPL || e.code() == ERROR_NOT_SUPPORTED.to_hresult() => {
                if !SetProcessDPIAware().as_bool() {
                    eprintln!("Cannot set system DPI awareness: {:?}", GetLastError());
                }
            }
            Err(e) => eprintln!("Cannot set per-monitor DPI v1: {e}"),
        }
    }
}
