//! First-run help for hosting on this Mac. Only the user can grant access.
use super::*;
use crate::macsys::{self, HostPermission};

#[derive(Default, PartialEq, Eq)]
enum Details {
    #[default]
    Closed,
    Help,
    ConfirmReset,
}

#[derive(Default)]
pub(super) struct PermissionGuide {
    step: Option<HostPermission>,
    collapsed: bool,
    asked: bool,
    details: Details,
    // Briefly poll after an explicit action, not for the lifetime of the lobby.
    polling: Option<(Instant, Instant)>, // (next check, deadline)
}

impl PermissionGuide {
    fn sync(&mut self, (screen, input): (bool, bool)) {
        let step = if !input {
            Some(HostPermission::Input)
        } else if !screen {
            Some(HostPermission::Screen)
        } else {
            None
        };
        if step != self.step {
            // A stale confirmation must never transfer to the next permission.
            *self = Self { step, collapsed: self.collapsed && step.is_some(), ..Self::default() };
        }
    }

    fn check(&mut self, ui: &egui::Ui) {
        let now = Instant::now();
        let focused = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(true))));
        let mut force = focused;
        if let Some((next, until)) = self.polling {
            if now >= until {
                self.polling = None;
            } else if focused || now >= next {
                force = true;
                self.polling = Some((now + Duration::from_millis(500), until));
            }
        }
        self.sync(if force { macsys::refresh_host_permissions() } else { macsys::host_permissions() });
        if let Some((next, _)) = self.polling {
            ui.ctx().request_repaint_after(next.saturating_duration_since(now));
        }
    }

    fn card(&mut self, ui: &mut egui::Ui, step: HostPermission) -> anyhow::Result<()> {
        if self.collapsed {
            let show = Btn::new(tr("设置这台 Mac 的被控权限", "Set Up Access to This Mac")).look(Look::Link);
            if show.show(ui).clicked() {
                self.collapsed = false;
                self.sync(macsys::refresh_host_permissions());
            }
            return Ok(());
        }
        let (title, name, hint) = match step {
            HostPermission::Input => (
                tr("1/2  允许远程操作键盘和鼠标", "1/2  Allow remote keyboard and mouse control"),
                tr("辅助功能", "Accessibility"),
                tr("仅控制其他设备？可以跳过。", "Only controlling other devices? You can skip setup."),
            ),
            HostPermission::Screen => (
                tr("2/2  允许共享这台 Mac 的画面", "2/2  Allow screen sharing on this Mac"),
                tr("录屏与系统录音", "Screen & System Audio Recording"),
                tr("如系统提示，请选「退出并重新打开」。", "If prompted, choose Quit & Reopen."),
            ),
        };
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        ui.label(RichText::new(title).size(15.0).strong().color(pal().text));
        let path = tr("系统设置 → 隐私与安全性", "System Settings → Privacy & Security");
        let toggle = tr("打开 Remote Control 旁的开关。", "Turn on Remote Control.");
        ui.label(format!("{path} → {name}\n{toggle} {hint}"));

        if self.details == Details::ConfirmReset {
            ui.label(if is_en() {
                format!("Reset only Remote Control’s {name} permission? You’ll need to grant it again.")
            } else {
                format!("仅重置 Remote Control 的「{name}」权限？重置后需要重新授权。")
            });
            return ui.horizontal_wrapped(|ui| {
                if Btn::new(tr("取消", "Cancel")).show(ui).clicked() {
                    self.details = Details::Help;
                } else if Btn::new(tr("确认重置此项", "Reset This Permission")).look(Look::Danger).show(ui).clicked() {
                    self.sync(macsys::refresh_host_permissions());
                    if self.step == Some(step) {
                        self.details = Details::Closed;
                        step.reset()?;
                        self.asked = false;
                        self.polling = None;
                        self.sync(macsys::refresh_host_permissions());
                    }
                }
                Ok(())
            }).inner;
        }

        let primary = if self.asked { tr("打开对应设置页", "Open Settings") } else { tr("请求授权", "Request Access") };
        ui.horizontal_wrapped(|ui| -> anyhow::Result<()> {
            if Btn::new(primary).look(Look::Primary).show(ui).clicked() {
                // Native prompts are asynchronous: never open Settings alongside one.
                if self.asked {
                    step.open_settings()?;
                } else {
                    self.asked = true;
                    step.request();
                }
                let now = Instant::now();
                self.polling = Some((now, now + Duration::from_secs(30)));
                ui.ctx().request_repaint();
            }
            if Btn::new(tr("遇到问题？", "Troubleshoot")).look(Look::Ghost).show(ui).clicked() {
                self.details = if self.details == Details::Closed { Details::Help } else { Details::Closed };
            }
            if Btn::new(tr("暂时跳过", "Skip for Now")).look(Look::Ghost).show(ui).clicked() {
                self.collapsed = true;
                self.polling = None;
                self.details = Details::Closed;
            }
            Ok(())
        }).inner?;
        if self.details == Details::Help {
            ui.label(tr(
                "列表中没有 Remote Control？点「+」添加访达中选中的应用。若已开启但仍无效，请先退出并重新打开应用。",
                "Not listed? Use + to add the app shown in Finder. If already enabled, quit and reopen the app before resetting.",
            ));
            ui.horizontal_wrapped(|ui| -> anyhow::Result<()> {
                if Btn::new(tr("在访达中显示应用", "Show App in Finder")).show(ui).clicked() {
                    macsys::reveal_running_app()?;
                }
                if Btn::new(tr("重置此项…", "Reset This Permission…")).look(Look::Ghost).show(ui).clicked() {
                    self.details = Details::ConfirmReset;
                }
                Ok(())
            }).inner?;
        }
        Ok(())
    }
}

impl App {
    pub(super) fn mac_permission_card(&mut self, ui: &mut egui::Ui, gap: f32) {
        self.permissions.check(ui);
        let step = self.permissions.step;
        dev_reveal(ui, Id::new("card-permissions"), step.is_some(), gap, |ui| {
            let Some(step) = step else { return };
            let result = Frame::new().fill(w_accent_tint()).corner_radius(16).inner_margin(14).show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.permissions.card(ui, step)
            }).inner;
            if let Err(e) = result {
                self.toast(Tone::Err, format!("{e:#}"));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_is_first_and_a_pending_reset_never_follows_a_step_change() {
        let mut guide = PermissionGuide::default();
        guide.sync((false, false));
        assert_eq!(guide.step, Some(HostPermission::Input));
        guide.details = Details::ConfirmReset;
        guide.asked = true;
        guide.sync((false, true));
        assert_eq!(guide.step, Some(HostPermission::Screen));
        assert!(guide.details == Details::Closed && !guide.asked);
        guide.sync((true, true));
        assert!(guide.step.is_none());
        guide.sync((true, false));
        assert_eq!(guide.step, Some(HostPermission::Input));
    }
}
