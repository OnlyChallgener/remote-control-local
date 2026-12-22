//! macOS: no virtual Xbox controller on the Mac (ViGEmBus is Windows only),
//! and the Mac viewer does not forward controllers yet. The host reports the
//! driver as missing, so controllers do not offer the virtual gamepad.

#![allow(dead_code)]

use std::sync::{Arc, atomic::AtomicBool};

use anyhow::{Result, bail};
use tokio::sync::mpsc;

use crate::{
    proto::{GamepadState, Msg},
    view::CtrlTx,
};

pub fn is_driver_installing() -> bool {
    false
}

pub fn last_driver_error() -> Option<String> {
    None
}

pub fn driver_installed() -> bool {
    false
}

pub async fn install_driver() -> Result<()> {
    bail!("{}", crate::i18n::tr("Mac 不支持虚拟手柄", "Virtual gamepads are not supported on macOS"))
}

pub async fn uninstall_driver() -> Result<()> {
    bail!("{}", crate::i18n::tr("Mac 不支持虚拟手柄", "Virtual gamepads are not supported on macOS"))
}

pub struct GamepadHost;

impl GamepadHost {
    pub fn new(_rumble_tx: mpsc::UnboundedSender<Msg>) -> Self {
        GamepadHost
    }

    pub fn reset_driver_notice(&mut self) {}

    pub fn active_slot_count(&self) -> usize {
        0
    }

    pub fn apply(&mut self, _state: GamepadState) {}

    pub fn release_all(&mut self) {}
}

pub struct GamepadViewer;

impl GamepadViewer {
    pub fn start(_ctrl_tx: CtrlTx, _focused: Arc<AtomicBool>, _host_ready: Arc<AtomicBool>) -> Self {
        GamepadViewer
    }

    pub fn rumble(&self, _slot: u8, _large_motor: u8, _small_motor: u8) {}
}
