//! macOS sleep and wake via IOKit system power notifications.

use std::{ffi::c_void, sync::OnceLock};

use super::notify_resume;
use crate::log;

type IoConnect = u32;
type IoNotificationPortRef = *mut c_void;
type IoServiceInterestCallback = extern "C" fn(refcon: *mut c_void, service: u32, msg_type: u32, arg: *mut c_void);

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IORegisterForSystemPower(
        refcon: *mut c_void,
        port: *mut IoNotificationPortRef,
        callback: IoServiceInterestCallback,
        notifier: *mut u32,
    ) -> IoConnect;
    fn IONotificationPortGetRunLoopSource(port: IoNotificationPortRef) -> *mut c_void;
    fn IOAllowPowerChange(kernel_port: IoConnect, notification_id: isize) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopAddSource(rl: *mut c_void, source: *mut c_void, mode: *const c_void);
    fn CFRunLoopRun();
    static kCFRunLoopDefaultMode: *const c_void;
}

const K_IO_MESSAGE_CAN_SYSTEM_SLEEP: u32 = 0xe000_0270;
const K_IO_MESSAGE_SYSTEM_WILL_SLEEP: u32 = 0xe000_0280;
const K_IO_MESSAGE_SYSTEM_HAS_POWERED_ON: u32 = 0xe000_0300;

static ROOT_PORT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

extern "C" fn on_power(_refcon: *mut c_void, _service: u32, msg_type: u32, arg: *mut c_void) {
    match msg_type {
        K_IO_MESSAGE_CAN_SYSTEM_SLEEP | K_IO_MESSAGE_SYSTEM_WILL_SLEEP => unsafe {
            IOAllowPowerChange(ROOT_PORT.load(std::sync::atomic::Ordering::Relaxed), arg as isize);
        },
        K_IO_MESSAGE_SYSTEM_HAS_POWERED_ON => {
            log!("the Mac woke from sleep: refreshing network");
            notify_resume();
        }
        _ => {}
    }
}

pub(super) fn ensure_power_watch() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let _ = std::thread::Builder::new().name("power-watch".into()).spawn(|| unsafe {
            let mut port: IoNotificationPortRef = std::ptr::null_mut();
            let mut notifier = 0u32;
            let root = IORegisterForSystemPower(std::ptr::null_mut(), &mut port, on_power, &mut notifier);
            if root == 0 || port.is_null() {
                log!("sleep and wake notifications are not available");
                return;
            }
            ROOT_PORT.store(root, std::sync::atomic::Ordering::Relaxed);
            CFRunLoopAddSource(CFRunLoopGetCurrent(), IONotificationPortGetRunLoopSource(port), kCFRunLoopDefaultMode);
            CFRunLoopRun();
        });
    });
}
