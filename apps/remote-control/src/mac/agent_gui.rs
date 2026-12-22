//! macOS: the agent GUI requests (`remote-control windows / shot / ui …` sent
//! to this Mac). The request and answer types are the ones `agent_gui.rs`
//! uses on Windows; window listing and screenshots work, UI Automation
//! trees (`ui tree / invoke / set-value`) have no macOS counterpart yet.

#![allow(dead_code)]

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::vdisplay::VirtualDisplayManager;

/// JSON request sent inside `term::Open::text` when `what == What::Gui`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GuiReq {
    Windows {
        #[serde(default)]
        filter: String,
        /// Optional wait timeout in ms: polls every 100ms until a matching window appears.
        #[serde(default)]
        wait_ms: u32,
    },
    Shot {
        #[serde(default)]
        hwnd: u64,
        #[serde(default)]
        monitor: Option<u8>,
        #[serde(default)]
        region: Option<[i32; 4]>,
        #[serde(default = "default_max_width")]
        max_width: u32,
        #[serde(default)]
        vdisplay: bool,
        /// Output image format: `"jpg"` (default, fast & small) or `"png"`.
        #[serde(default = "default_shot_format")]
        format: String,
        /// JPEG quality 1..=100 (default 82).
        #[serde(default = "default_jpg_quality")]
        quality: u8,
    },
    UiTree {
        hwnd: u64,
        #[serde(default = "default_max_depth")]
        max_depth: usize,
        #[serde(default = "default_max_nodes")]
        max_nodes: usize,
    },
    UiInvoke {
        hwnd: u64,
        #[serde(default)]
        name: String,
        #[serde(default)]
        auto_id: String,
        #[serde(default)]
        control_type: String,
    },
    UiSetValue {
        hwnd: u64,
        #[serde(default)]
        name: String,
        #[serde(default)]
        auto_id: String,
        value: String,
    },
    UiClick {
        x: i32,
        y: i32,
        #[serde(default)]
        button: u8,
        #[serde(default)]
        double: bool,
        #[serde(default)]
        hwnd: u64,
        #[serde(default)]
        bg: bool,
        #[serde(default)]
        vdisplay: bool,
    },
    UiType {
        text: String,
        #[serde(default)]
        hwnd: u64,
        #[serde(default)]
        enter: bool,
        #[serde(default)]
        vdisplay: bool,
        /// Force raw `KEYEVENTF_UNICODE` instead of fast clipboard Ctrl+V paste for long text.
        #[serde(default)]
        raw_keys: bool,
    },
    UiKey {
        combo: String,
        #[serde(default)]
        hwnd: u64,
        #[serde(default)]
        vdisplay: bool,
    },
    UiScroll {
        x: i32,
        y: i32,
        delta: i16,
        #[serde(default)]
        horizontal: bool,
    },
    UiFocus {
        hwnd: u64,
        #[serde(default)]
        vdisplay: bool,
    },
}

fn default_max_width() -> u32 {
    1280
}
fn default_shot_format() -> String {
    "jpg".to_string()
}
fn default_jpg_quality() -> u8 {
    82
}
fn default_max_depth() -> usize {
    6
}
fn default_max_nodes() -> usize {
    120
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub index: u8,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
    pub is_virtual: bool,
    pub slot: u8,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowInfo {
    pub hwnd: u64,
    pub title: String,
    pub app_name: String,
    pub monitor: u8,
    pub minimized: bool,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Host execution result: JSON metadata + optional PNG binary payload (for `Shot`).
pub struct GuiResp {
    pub json: serde_json::Value,
    pub binary: Option<Vec<u8>>,
}


/// Executes one `GuiReq` on the host (blocking — call via `spawn_blocking`).
pub fn execute(req: GuiReq, _vdisplay: Option<VirtualDisplayManager>) -> Result<GuiResp> {
    match req {
        GuiReq::Windows { filter, wait_ms } => {
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(wait_ms as u64);
            loop {
                let sel = crate::monitors::Selection::default();
                let mons = crate::monitors::probe(&sel);
                let list = crate::winlist::enumerate(&mons);
                let f = filter.to_lowercase();
                let wins: Vec<WindowInfo> = list
                    .iter()
                    .filter(|w| f.is_empty() || w.title.to_lowercase().contains(&f) || w.app_name.to_lowercase().contains(&f))
                    .map(|w| {
                        let (x, y, width, height) = crate::winlist::window_frame(w.hwnd).unwrap_or_default();
                        WindowInfo {
                            hwnd: w.hwnd,
                            title: w.title.clone(),
                            app_name: w.app_name.clone(),
                            monitor: w.monitor,
                            minimized: w.minimized,
                            x,
                            y,
                            width,
                            height,
                        }
                    })
                    .collect();
                if !wins.is_empty() || std::time::Instant::now() >= deadline {
                    let monitors: Vec<MonitorInfo> = mons
                        .iter()
                        .enumerate()
                        .map(|(i, m)| MonitorInfo {
                            index: i as u8,
                            name: m.name.clone(),
                            x: m.x,
                            y: m.y,
                            width: m.width,
                            height: m.height,
                            primary: m.primary,
                            is_virtual: m.is_virtual,
                            slot: m.slot,
                        })
                        .collect();
                    let json = serde_json::json!({
                        "env": crate::term_proc::env_state(),
                        "monitors": monitors,
                        "windows": wins,
                    });
                    return Ok(GuiResp { json, binary: None });
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        GuiReq::Shot { .. } => bail!("screenshots of a Mac over `shot` are not supported yet; connect with the viewer"),
        _ => bail!("UI automation (`ui …`) is Windows only for now"),
    }
}

/// Formats `UiTree` JSON response into a compact, token-efficient text tree for CLI output.
pub fn format_ui_tree(val: &serde_json::Value) -> String {
    let Some(nodes) = val.get("nodes").and_then(|v| v.as_array()) else {
        return String::new();
    };
    let mut out = String::new();
    for n in nodes {
        let id = n["id"].as_str().unwrap_or("");
        let ct = n["control_type"].as_str().unwrap_or("");
        let name = n["name"].as_str().unwrap_or("");
        let auto_id = n["auto_id"].as_str().unwrap_or("");
        let value = n["value"].as_str().unwrap_or("");
        let depth = n["depth"].as_u64().unwrap_or(0) as usize;
        let rect = n["rect"].as_array();
        let (x, y, w, h) = rect
            .and_then(|a| {
                Some((
                    a.first()?.as_i64()?,
                    a.get(1)?.as_i64()?,
                    a.get(2)?.as_i64()?,
                    a.get(3)?.as_i64()?,
                ))
            })
            .unwrap_or((0, 0, 0, 0));
        let pats: Vec<&str> = n["patterns"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        let indent = "  ".repeat(depth.min(8));
        out.push_str(&format!("{indent}[{id}] {ct}"));
        if !name.is_empty() {
            out.push_str(&format!(" \"{name}\""));
        }
        if !auto_id.is_empty() {
            out.push_str(&format!(" id={auto_id}"));
        }
        if !value.is_empty() {
            out.push_str(&format!(" val=\"{value}\""));
        }
        out.push_str(&format!(" ({x},{y} {w}x{h})"));
        if !pats.is_empty() {
            out.push_str(&format!(" [{}]", pats.join(",")));
        }
        out.push('\n');
    }
    out
}
