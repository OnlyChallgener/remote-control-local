//! Wi-Fi in media streaming mode while a picture streams: the adapter stops
//! scanning for other networks in the background and dozing between
//! packets, which otherwise holds packets back for tens of milliseconds now
//! and then (Moonlight does the same, `enterLowLatencyMode`). Windows keeps
//! the mode only while our WLAN handle is open.
//!
//! `wlanapi.dll` is loaded dynamically from System32 so machines without the
//! Wireless LAN Service (Windows Server, stripped/LTSC builds) still start
//! normally instead of aborting at PE load time with `STATUS_DLL_NOT_FOUND`.

use std::{ffi::c_void, sync::OnceLock};

use windows::{
    Win32::{
        Foundation::{FreeLibrary, HANDLE},
        NetworkManagement::WiFi::{
            WLAN_INTERFACE_INFO_LIST, WLAN_INTF_OPCODE, wlan_interface_state_connected,
            wlan_intf_opcode_media_streaming_mode,
        },
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    },
    core::{GUID, PCWSTR, s, w},
};

#[derive(Clone, Copy)]
struct WlanApi {
    open_handle: unsafe extern "system" fn(u32, *const c_void, *mut u32, *mut HANDLE) -> u32,
    enum_interfaces: unsafe extern "system" fn(HANDLE, *const c_void, *mut *mut WLAN_INTERFACE_INFO_LIST) -> u32,
    set_interface:
        unsafe extern "system" fn(HANDLE, *const GUID, WLAN_INTF_OPCODE, u32, *const c_void, *const c_void) -> u32,
    free_memory: unsafe extern "system" fn(*mut c_void),
    close_handle: unsafe extern "system" fn(HANDLE, *const c_void) -> u32,
}

impl WlanApi {
    fn get() -> Option<Self> {
        static API: OnceLock<Option<WlanApi>> = OnceLock::new();
        *API.get_or_init(|| Self::load_from(w!("wlanapi.dll")))
    }

    fn load_from(dll: PCWSTR) -> Option<Self> {
        // Restrict lookup to System32 to prevent DLL planting from the exe directory.
        let lib = unsafe { LoadLibraryExW(dll, None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()?;
        let loaded = unsafe {
            let open_handle = GetProcAddress(lib, s!("WlanOpenHandle"));
            let enum_interfaces = GetProcAddress(lib, s!("WlanEnumInterfaces"));
            let set_interface = GetProcAddress(lib, s!("WlanSetInterface"));
            let free_memory = GetProcAddress(lib, s!("WlanFreeMemory"));
            let close_handle = GetProcAddress(lib, s!("WlanCloseHandle"));
            match (open_handle, enum_interfaces, set_interface, free_memory, close_handle) {
                (Some(open), Some(enu), Some(set), Some(free), Some(close)) => Some(Self {
                    open_handle: std::mem::transmute(open),
                    enum_interfaces: std::mem::transmute(enu),
                    set_interface: std::mem::transmute(set),
                    free_memory: std::mem::transmute(free),
                    close_handle: std::mem::transmute(close),
                }),
                _ => None,
            }
        };
        if loaded.is_none() {
            unsafe {
                let _ = FreeLibrary(lib);
            }
        }
        // Keep `lib` loaded for the process lifetime when `loaded` is `Some` so
        // cached function pointers remain valid across threads and `Drop`.
        loaded
    }
}

/// Guard that keeps Wi-Fi media streaming mode enabled for connected adapters
/// until dropped.
pub(crate) struct LowLatency {
    api: WlanApi,
    handle: HANDLE,
    ifaces: Vec<GUID>,
}

// SAFETY: Win32 WLAN client handles (`WlanOpenHandle`) are process-wide RPC
// handles with no thread affinity, and `WlanApi::get` keeps `wlanapi.dll`
// loaded for the process lifetime.
unsafe impl Send for LowLatency {}

impl LowLatency {
    /// Enables media streaming mode on all currently connected Wi-Fi adapters.
    /// Returns `None` quietly if `wlanapi.dll` or the WLAN service is
    /// unavailable, or no adapter succeeded.
    pub(crate) fn enter() -> Option<Self> {
        let api = WlanApi::get()?;
        let mut negotiated = 0u32;
        let mut handle = HANDLE::default();
        let err = unsafe { (api.open_handle)(2, std::ptr::null(), &mut negotiated, &mut handle) };
        if err != 0 {
            return None;
        }

        let mut list: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        let err = unsafe { (api.enum_interfaces)(handle, std::ptr::null(), &mut list) };
        if err != 0 || list.is_null() {
            if !list.is_null() {
                unsafe { (api.free_memory)(list.cast()) };
            }
            unsafe {
                let _ = (api.close_handle)(handle, std::ptr::null());
            }
            return None;
        }

        let mut ifaces = Vec::new();
        let enable: i32 = 1;
        let items = unsafe {
            std::slice::from_raw_parts((*list).InterfaceInfo.as_ptr(), (*list).dwNumberOfItems as usize)
        };
        for iface in items {
            if iface.isState != wlan_interface_state_connected {
                continue;
            }
            let len = iface
                .strInterfaceDescription
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(iface.strInterfaceDescription.len());
            let desc = String::from_utf16_lossy(&iface.strInterfaceDescription[..len]);
            let rc = unsafe {
                (api.set_interface)(
                    handle,
                    &iface.InterfaceGuid,
                    wlan_intf_opcode_media_streaming_mode,
                    std::mem::size_of::<i32>() as u32,
                    (&enable as *const i32).cast::<c_void>(),
                    std::ptr::null(),
                )
            };
            if rc == 0 {
                crate::log!("Wi-Fi {desc}: low-latency (media streaming) mode on");
                ifaces.push(iface.InterfaceGuid);
            } else {
                crate::log!("Wi-Fi {desc}: media streaming mode failed (err {rc})");
            }
        }

        unsafe { (api.free_memory)(list.cast()) };

        if ifaces.is_empty() {
            unsafe {
                let _ = (api.close_handle)(handle, std::ptr::null());
            }
            return None;
        }

        Some(Self { api, handle, ifaces })
    }
}

impl Drop for LowLatency {
    fn drop(&mut self) {
        let disable: i32 = 0;
        for guid in &self.ifaces {
            unsafe {
                let _ = (self.api.set_interface)(
                    self.handle,
                    guid,
                    wlan_intf_opcode_media_streaming_mode,
                    std::mem::size_of::<i32>() as u32,
                    (&disable as *const i32).cast::<c_void>(),
                    std::ptr::null(),
                );
            }
        }
        unsafe {
            let _ = (self.api.close_handle)(self.handle, std::ptr::null());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_dll_returns_none() {
        assert!(WlanApi::load_from(w!("__nonexistent_wlanapi_test__.dll")).is_none());
    }

    #[test]
    fn enter_and_drop_does_not_panic() {
        let guard = LowLatency::enter();
        drop(guard);
    }
}
