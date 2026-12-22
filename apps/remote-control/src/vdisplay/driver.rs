use std::{ffi::c_void, thread, time::Duration};

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Devices::Display::{
            DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, QUERY_DISPLAY_CONFIG_FLAGS,
            SET_DISPLAY_CONFIG_FLAGS,
        },
        Foundation::{ERROR_NOT_FOUND, HANDLE, LUID},
        System::IO::DeviceIoControl,
    },
    core::GUID,
};

use super::{
    config::{DesiredSpec, DriverState, serial_from_guid},
    topology::{DisplayModeInfo, apply_target_mode, query_display_mode},
};
use crate::{
    ccd::{self, DpiApply, apply_monitor_dpi, query_display_config_raw, query_monitor_dpi},
    vdisplay_driver,
};

const EDID_NAME: &[u8] = b"RC Virtual";
const IOCTL_SUDO_ADD: u32 = (0x22 << 16) | (0x800 << 2);
const IOCTL_SUDO_REMOVE: u32 = (0x22 << 16) | (0x801 << 2);
const IOCTL_SUDO_PING: u32 = (0x22 << 16) | (0x888 << 2);

#[repr(C)]
struct SudoAddParams {
    width: u32,
    height: u32,
    refresh_rate: u32,
    monitor_guid: GUID,
    device_name: [u8; 14],
    serial_number: [u8; 14],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct SudoAddOut {
    pub(super) adapter_luid: LUID,
    pub(super) target_id: u32,
}

#[repr(C)]
struct SudoRemoveParams {
    monitor_guid: GUID,
}

pub(super) fn parse_sudo_add_out(bytes_returned: u32, out: SudoAddOut) -> Result<SudoAddOut> {
    let min_bytes = size_of::<SudoAddOut>();
    if (bytes_returned as usize) < min_bytes {
        bail!("SudoVDA IOCTL_ADD_VIRTUAL_DISPLAY 返回字节数不足: {bytes_returned} < {min_bytes}");
    }
    Ok(out)
}

/// Hardware & OS abstraction for `VirtualDisplayManager::apply()`.
pub(super) trait VdisplayHw: Send + Sync {
    fn driver_probe(&self) -> DriverState;
    fn is_elevated(&self) -> bool;
    fn before_driver_write(&self);
    fn sudo_ping(&self) -> Result<()>;
    fn sudo_add(&self, spec: DesiredSpec, guid: GUID) -> Result<SudoAddOut>;
    fn sudo_remove(&self, guid: GUID) -> Result<()>;
    fn query_config(
        &self,
        flags: QUERY_DISPLAY_CONFIG_FLAGS,
    ) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)>;
    fn set_display_config(
        &self,
        paths: Option<&[DISPLAYCONFIG_PATH_INFO]>,
        modes: Option<&[DISPLAYCONFIG_MODE_INFO]>,
        flags: SET_DISPLAY_CONFIG_FLAGS,
    ) -> i32;
    fn source_device_name(&self, path: &DISPLAYCONFIG_PATH_INFO) -> Option<String>;
    fn target_device_path(&self, adapter: LUID, target: u32) -> Option<String>;
    fn query_mode(&self, device_name: &str) -> Option<DisplayModeInfo>;
    fn apply_mode(&self, device_name: &str, w: u32, h: u32, hz: u32, persist: bool) -> Result<()>;
    fn query_dpi(&self, adapter: LUID, source_id: u32) -> Option<u16>;
    fn apply_dpi(&self, adapter: LUID, source_id: u32, percent: u16) -> DpiApply;
    fn sleep(&self, d: Duration);
}

pub(super) struct RealHw;

impl VdisplayHw for RealHw {
    fn driver_probe(&self) -> DriverState {
        vdisplay_driver::driver_probe()
    }
    fn is_elevated(&self) -> bool {
        vdisplay_driver::is_elevated()
    }
    fn before_driver_write(&self) {
        crate::host::before_display_driver_write();
    }
    fn sudo_ping(&self) -> Result<()> {
        sudo_ping()
    }
    fn sudo_add(&self, spec: DesiredSpec, guid: GUID) -> Result<SudoAddOut> {
        sudo_add_display(spec.width as u32, spec.height as u32, spec.hz as u32, guid)
    }
    fn sudo_remove(&self, guid: GUID) -> Result<()> {
        sudo_remove_display(guid)
    }
    fn query_config(
        &self,
        flags: QUERY_DISPLAY_CONFIG_FLAGS,
    ) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
        let _ = crate::desktop::follow();
        query_display_config_raw(flags)
    }
    fn set_display_config(
        &self,
        paths: Option<&[DISPLAYCONFIG_PATH_INFO]>,
        modes: Option<&[DISPLAYCONFIG_MODE_INFO]>,
        flags: SET_DISPLAY_CONFIG_FLAGS,
    ) -> i32 {
        let _ = crate::desktop::follow();
        ccd::set_display_config(paths, modes, flags)
    }
    fn source_device_name(&self, path: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
        ccd::source_device_name(path)
    }
    fn target_device_path(&self, adapter: LUID, target: u32) -> Option<String> {
        ccd::target_device_path(adapter, target)
    }
    fn query_mode(&self, device_name: &str) -> Option<DisplayModeInfo> {
        query_display_mode(device_name)
    }
    fn apply_mode(&self, device_name: &str, w: u32, h: u32, hz: u32, persist: bool) -> Result<()> {
        let _ = crate::desktop::follow();
        apply_target_mode(device_name, w, h, hz, persist)
    }
    fn query_dpi(&self, adapter: LUID, source_id: u32) -> Option<u16> {
        query_monitor_dpi(adapter, source_id)
    }
    fn apply_dpi(&self, adapter: LUID, source_id: u32, percent: u16) -> DpiApply {
        apply_monitor_dpi(adapter, source_id, percent, None)
    }
    fn sleep(&self, d: Duration) {
        thread::sleep(d);
    }
}

fn with_sudo_device<T>(ioctl: impl FnOnce(HANDLE) -> windows::core::Result<T>) -> Result<T> {
    let dev = vdisplay_driver::open_sudovda_device()?;
    Ok(ioctl(dev.0)?)
}

pub(super) fn sudo_ping() -> Result<()> {
    let mut returned = 0;
    with_sudo_device(|h| unsafe {
        DeviceIoControl(h, IOCTL_SUDO_PING, None, 0, None, 0, Some(&mut returned), None)
    })
    .context("SudoVDA IOCTL_DRIVER_PING")
}

fn sudo_add_display(w: u32, h: u32, hz: u32, guid: GUID) -> Result<SudoAddOut> {
    let mut device_name = [0u8; 14];
    device_name[..EDID_NAME.len()].copy_from_slice(EDID_NAME);
    let params = SudoAddParams {
        width: w,
        height: h,
        refresh_rate: hz * 1000,
        monitor_guid: guid,
        device_name,
        serial_number: serial_from_guid(&guid),
    };
    let (mut out, mut returned) = (SudoAddOut::default(), 0u32);
    with_sudo_device(|h| unsafe {
        DeviceIoControl(
            h,
            IOCTL_SUDO_ADD,
            Some(&params as *const _ as *const c_void),
            size_of::<SudoAddParams>() as u32,
            Some(&mut out as *mut _ as *mut c_void),
            size_of::<SudoAddOut>() as u32,
            Some(&mut returned),
            None,
        )
    })
    .context("SudoVDA IOCTL_ADD_VIRTUAL_DISPLAY")?;
    parse_sudo_add_out(returned, out)
}

pub(super) fn sudo_remove_display(guid: GUID) -> Result<()> {
    crate::host::before_display_driver_write();
    let (params, mut returned) = (SudoRemoveParams { monitor_guid: guid }, 0u32);
    let res = with_sudo_device(|h| unsafe {
        DeviceIoControl(
            h,
            IOCTL_SUDO_REMOVE,
            Some(&params as *const _ as *const c_void),
            size_of::<SudoRemoveParams>() as u32,
            None,
            0,
            Some(&mut returned),
            None,
        )
    });
    match res {
        Ok(()) => Ok(()),
        Err(e)
            if e.downcast_ref::<windows::core::Error>()
                .is_some_and(|we| we.code() == ERROR_NOT_FOUND.to_hresult()) =>
        {
            Ok(())
        }
        Err(e) => Err(e).context("SudoVDA IOCTL_REMOVE_VIRTUAL_DISPLAY"),
    }
}
