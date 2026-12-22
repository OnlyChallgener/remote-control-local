//! Minimal native SudoVDA virtual display manager for Windows 10/11.

mod config;
mod driver;
mod manager;
mod topology;
#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use config::{
    DEFAULT_HEIGHT, DEFAULT_HZ, DEFAULT_WIDTH, DesiredSpec, DisplayKind, DisplaySource,
    DriverState, MAX_HZ, MAX_LONG_SIDE, MAX_SHORT_SIDE, MAX_VIRTUAL_DISPLAYS, MIN_HZ,
    MIN_LONG_SIDE, MIN_SHORT_SIDE, ObservedMode, PersistentConfig, RestoreOutcome,
    SavedPersistentDisplay, VdisplayCapabilities, VirtualDisplayInfo, VirtualSpec, config_path,
    validate_spec,
};
pub use manager::VirtualDisplayManager;

#[allow(unused_imports)]
pub(crate) use topology::{
    ActivePath, TargetKey, active_mode_matches, active_path_snapshot, has_physical_active_output,
    is_headless_placeholder_path, list_active_paths, list_active_paths_result,
    physical_output_ready, same_logical_key, same_logical_target,
};
