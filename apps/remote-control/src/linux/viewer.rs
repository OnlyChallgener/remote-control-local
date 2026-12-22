//! A Linux session owns exactly one window and one authenticated device link.
use crate::{
    codec::Picture,
    i18n::tr,
    proto::{AudioCfg, Msg},
};
use anyhow::Result;
use clap::Args;
use egui::{Pos2, Rect, Vec2};
use iroh::{EndpointId, RelayUrl};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rc_viewer::control::{StampedMsg, is_common_input};
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use winit::{
    error::ExternalError,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    keyboard::{KeyCode, PhysicalKey},
    platform::scancode::PhysicalKeyExtScancode,
    window::{CursorGrabMode, Window},
};

#[path = "gui.rs"]
pub(crate) mod gui;
#[path = "view_link.rs"]
mod link;
use link::{Action, Outbox, Shared};

#[derive(Args)]
pub struct ViewArgs {
    id: EndpointId,
    #[arg(long)]
    addr: Vec<SocketAddr>,
    #[arg(long)]
    via: Vec<RelayUrl>,
    #[arg(long, value_delimiter = ',')]
    relay: Vec<RelayUrl>,
    #[arg(long)]
    key: Option<PathBuf>,
    #[arg(long)]
    no_public: bool,
    #[arg(long)]
    view_only: bool,
    #[arg(long,default_value_t=60,value_parser=clap::value_parser!(u8).range(1..=144))]
    fps: u8,
    #[arg(long)]
    seconds: Option<u64>,
}

pub fn run(args: ViewArgs) -> Result<()> {
    let key = args.key.clone().unwrap_or_else(crate::net::default_key_path);
    crate::i18n::init_from_key(&key);
    let rt = crate::runtime()?;
    let view_only = args.view_only;
    let deadline = args
        .seconds
        .and_then(|s| Instant::now().checked_add(Duration::from_secs(s)));
    let tx = Arc::new(Outbox::default());
    let rx = tx.clone();
    let mut task = None;
    let result = gui::run(
        format!("{} · {}", tr("远程控制", "Remote Control"), args.id),
        [1120., 720.],
        |proxy| {
            let shared = Shared {
                proxy,
                state: Default::default(),
                sound: Default::default(),
            };
            shared.update(|s| {
                s.view_only = view_only;
                s.status = tr("连接中…", "Connecting…").into();
            });
            let ui = shared.clone();
            task = Some(rt.spawn(async move {
                let result = link::connect(args, ui.clone(), rx).await;
                ui.sound.set(false);
                ui.update(|s| {
                    s.ready = false;
                    s.received = None;
                    s.next = None;
                    s.status = match result {
                        Ok(()) => tr("已断开", "Disconnected").into(),
                        Err(e) => format!("{}: {e:#}", tr("已断开", "Disconnected")),
                    };
                });
            }));
            Ok(Box::new(Viewer {
                shared,
                tx,
                view_only,
                deadline,
                epoch: Instant::now(),
                size: None,
                rect: None,
                pointer: None,
                active: false,
                relative: false,
                relative_remainder: (0., 0.),
                clipboard: false,
                draft: String::new(),
                closed: false,
            }))
        },
    );
    if let Some(task) = task {
        rt.block_on(async {
            // Allow QUIC's close/drain period to finish after a cancelled dial.
            let _ = tokio::time::timeout(Duration::from_secs(5), task).await;
        });
    }
    rt.shutdown_timeout(Duration::from_secs(1));
    result
}

struct Viewer {
    shared: Shared,
    tx: Arc<Outbox>,
    view_only: bool,
    deadline: Option<Instant>,
    epoch: Instant,
    size: Option<Vec2>,
    rect: Option<Rect>,
    pointer: Option<Pos2>,
    active: bool,
    relative: bool,
    relative_remainder: (f64, f64),
    clipboard: bool,
    draft: String,
    closed: bool,
}

fn fit(area: Rect, source: Vec2) -> Rect {
    let scale = (area.width() / source.x)
        .min(area.height() / source.y)
        .max(0.);
    Rect::from_center_size(area.center(), source * scale)
}
fn coordinate(area: Rect, point: Pos2) -> Option<(u16, u16)> {
    if !area.is_positive() || !area.contains(point) {
        return None;
    }
    let p = (point - area.min) / area.size();
    Some(((p.x * 65535.).round() as u16, (p.y * 65535.).round() as u16))
}
fn button(b: MouseButton) -> Option<u8> {
    Some(match b {
        MouseButton::Left => 0,
        MouseButton::Right => 1,
        MouseButton::Middle => 2,
        MouseButton::Back => 3,
        MouseButton::Forward => 4,
        _ => return None,
    })
}

fn grab_relative(window: &Window) -> Result<(), ExternalError> {
    // winit's X11 backend implements confinement, but not locked pointers.
    // Never turn a Wayland lock denial or an OS error into another grab.
    match window.set_cursor_grab(CursorGrabMode::Locked) {
        Err(ExternalError::NotSupported(_))
            if window.window_handle().is_ok_and(|w| {
                matches!(w.as_raw(), RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_))
            }) => window.set_cursor_grab(CursorGrabMode::Confined),
        result => result,
    }
}

impl Viewer {
    fn send(&mut self, msg: Msg) {
        let input = is_common_input(&msg);
        if input && (self.view_only || !self.active) {
            return;
        }
        let stamp = StampedMsg {
            msg,
            tick_ms: input.then(|| self.epoch.elapsed().as_millis() as u32),
        };
        if !self.tx.send(Action::Control(stamp)) {
            self.active = false;
            self.shared.update(|s| {
                s.notice = Some(
                    tr(
                        "连接繁忙，输入已暂停。点击画面继续控制。",
                        "Input paused: connection busy. Click the video to resume.",
                    )
                    .into(),
                );
            });
        }
    }
    fn release(&mut self, window: &Window) {
        if self.active {
            self.send(Msg::ReleaseAll);
        }
        if self.relative {
            let _ = window.set_cursor_grab(CursorGrabMode::None);
            window.set_cursor_visible(true);
        }
        self.active = false;
        self.relative = false;
        self.relative_remainder = (0., 0.);
        window.request_redraw();
    }
    fn position(&self) -> Option<(u16, u16)> {
        coordinate(self.rect?, self.pointer?)
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.shared.sound.set(false);
        self.tx.send(Action::Close);
    }
}

impl gui::App for Viewer {
    fn finished(&self) -> bool {
        self.closed || self.deadline.is_some_and(|d| Instant::now() >= d)
    }
    fn picture(&mut self) -> Option<Picture> {
        let p = self.shared.state.lock().unwrap().next.take()?;
        self.size = Some(egui::vec2(p.width as f32, p.height as f32));
        Some(p)
    }
    fn viewport(&self) -> Option<Rect> {
        self.rect
    }
    fn ui(&mut self, ui: &mut egui::Ui, window: &Window) {
        let (ready, status, hint, displays, current, received, decoded, superseded, view_only) = {
            let s = self.shared.state.lock().unwrap();
            (
                s.ready,
                s.status.clone(),
                s.hint,
                s.displays.clone(),
                s.current,
                s.received.is_some(),
                s.decoded,
                s.superseded,
                s.view_only,
            )
        };
        if view_only && !self.view_only {
            self.view_only = true;
            self.clipboard = false;
            self.draft.clear();
        }
        if (self.active || self.relative) && (!ready || self.view_only || !self.active) {
            self.release(window);
        }
        ui.horizontal_wrapped(|ui| {
            ui.strong(if self.view_only {
                tr("仅查看", "View only")
            } else if self.relative {
                tr("相对模式 · 按 Esc 释放", "Relative · Esc to release")
            } else if self.active {
                tr("控制中 · 按 Esc 释放", "Control · Esc to release")
            } else if ready {
                tr("点击画面开始控制", "Click video to control")
            } else {
                tr("等待画面…", "Waiting for video…")
            });
            if ui.button(tr("断开", "Disconnect")).clicked() {
                self.release(window);
                self.closed = true;
            }
            if !ready {
                return;
            }
            if ui.button(tr("请求关键帧", "Request IDR")).clicked() {
                self.send(Msg::NeedKey { epoch: 0 });
            }
            if displays.len() > 1 {
                egui::ComboBox::from_id_salt("display")
                    .selected_text(displays.get(current).cloned().unwrap_or_default())
                    .show_ui(ui, |ui| {
                        for (i, name) in displays.iter().take(256).enumerate() {
                            if ui.selectable_label(i == current, name).clicked() {
                                self.release(window);
                                self.send(Msg::SelectMonitor { index: i as u8 });
                            }
                        }
                    });
            }
            let mut audio = self.shared.sound.ticket().is_some();
            if ui.checkbox(&mut audio, tr("音频", "Audio")).changed() {
                self.shared.sound.set(audio);
                self.send(Msg::Audio(AudioCfg {
                    enabled: audio,
                    channels: 2,
                    lossless: false,
                    ..Default::default()
                }));
            }
            if !self.view_only && self.size.is_some() {
                if ui.button(tr("相对鼠标", "Relative mouse")).clicked() {
                    self.release(window);
                    match grab_relative(window) {
                        Ok(()) => {
                            self.active = true;
                            self.relative = true;
                            window.set_cursor_visible(false);
                        }
                        Err(_) => self.shared.status(tr(
                            "当前桌面环境无法锁定鼠标指针",
                            "Pointer lock is unavailable on this compositor",
                        )),
                    }
                }
                if ui
                    .button(if received {
                        tr("剪贴板 •", "Clipboard •")
                    } else {
                        tr("剪贴板", "Clipboard")
                    })
                    .clicked()
                {
                    self.release(window);
                    self.clipboard = !self.clipboard;
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label(status);
            if decoded > 0 {
                ui.weak(format!(
                    "{decoded} {} · {superseded} {}",
                    tr("帧已解码", "decoded"),
                    tr("帧被新帧替代", "superseded"),
                ));
            }
        });
        if let Some(text) = hint {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(egui::Color32::from_rgb(255, 212, 128), text);
            });
        }
        let notice = self.shared.state.lock().unwrap().notice.clone();
        if let Some(text) = notice {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(egui::Color32::YELLOW, text);
                if ui.button(tr("关闭", "Dismiss")).clicked() {
                    self.shared.state.lock().unwrap().notice = None;
                }
            });
        }
        if self.clipboard && ready && !self.view_only {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr(
                    "在此粘贴要发送的文本（最多 64 KiB）：",
                    "Paste text here to share (64 KiB max):",
                ));
                ui.text_edit_singleline(&mut self.draft);
                if ui
                    .add_enabled(
                        link::valid_text(&self.draft),
                        egui::Button::new(tr("发送文本", "Send text")),
                    )
                    .clicked()
                {
                    if self.tx.send(Action::SendText(self.draft.clone())) {
                        self.draft.clear();
                    } else {
                        self.shared.status(tr("连接繁忙，文本未发送", "Connection busy: text not sent"));
                    }
                }
                if received && ui.button(tr("复制到本机剪贴板", "Copy received text locally")).clicked() {
                    let mut state = self.shared.state.lock().unwrap();
                    if state.ready && !state.view_only && let Some(text) = state.received.take() {
                        ui.ctx().copy_text(text);
                    }
                }
                if received && ui.button(tr("丢弃", "Discard")).clicked() {
                    self.shared.state.lock().unwrap().received = None;
                }
            });
        }
        self.rect = if ready {
            self.size
                .map(|size| fit(ui.available_rect_before_wrap(), size))
        } else {
            None
        };
    }
    fn event(&mut self, w: &Window, event: &WindowEvent) -> bool {
        match event {
            WindowEvent::Focused(false) | WindowEvent::CloseRequested => {
                self.release(w);
                self.pointer = None;
            }
            WindowEvent::CursorLeft { .. } => {
                self.pointer = None;
                if !self.relative {
                    self.release(w);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let logical = position.to_logical::<f32>(w.scale_factor());
                self.pointer = Some(egui::pos2(logical.x, logical.y));
                if !self.relative
                    && self.active
                    && let Some((x, y)) = self.position()
                {
                    self.send(Msg::MouseMove { x, y });
                }
            }
            WindowEvent::MouseInput {
                state, button: b, ..
            } if !self.view_only => {
                let down = *state == ElementState::Pressed;
                if !self.relative && down {
                    let Some((x, y)) = self.position() else {
                        self.release(w);
                        return false;
                    };
                    self.active = true;
                    self.clipboard = false;
                    self.send(Msg::MouseMove { x, y });
                    w.request_redraw();
                }
                if self.active
                    && let Some(button) = button(*b)
                {
                    self.send(Msg::MouseButton { button, down });
                    return true;
                }
            }
            WindowEvent::MouseWheel { delta, .. }
                if self.active && (self.relative || self.position().is_some()) =>
            {
                let (x, y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (*x * 120., *y * 120.),
                    MouseScrollDelta::PixelDelta(p) => (p.x as f32, p.y as f32),
                };
                for (n, horizontal) in [(x, true), (y, false)] {
                    if n.round() != 0. {
                        self.send(Msg::Wheel {
                            delta: n.round() as i16,
                            horizontal,
                        });
                    }
                }
                return true;
            }
            WindowEvent::KeyboardInput {
                event: k,
                is_synthetic: false,
                ..
            } if self.active => {
                if k.physical_key == PhysicalKey::Code(KeyCode::Escape) {
                    self.release(w);
                    return true;
                }
                if let Some(scan) = k.physical_key.to_scancode().and_then(crate::keys::set1) {
                    self.send(Msg::Key {
                        scan,
                        down: k.state == ElementState::Pressed,
                    });
                }
                return true;
            }
            _ => {}
        }
        false
    }
    fn motion(&mut self, (x, y): (f64, f64)) {
        if !self.relative || !self.active {
            return;
        }
        let (x, y) = (x + self.relative_remainder.0, y + self.relative_remainder.1);
        self.relative_remainder = (x.fract(), y.fract());
        let (dx, dy) = (x as i16, y as i16);
        if dx != 0 || dy != 0 {
            self.send(Msg::MouseDelta { dx, dy });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn letterbox_never_sends_outside_clicks() {
        let rect = fit(
            Rect::from_min_size(Pos2::ZERO, egui::vec2(800., 600.)),
            egui::vec2(1920., 1080.),
        );
        assert_eq!(coordinate(rect, egui::pos2(400., 10.)), None);
        assert_eq!(coordinate(rect, rect.center()), Some((32768, 32768)));
        assert_eq!(coordinate(rect, rect.right_bottom()), Some((65535, 65535)));
    }
}
