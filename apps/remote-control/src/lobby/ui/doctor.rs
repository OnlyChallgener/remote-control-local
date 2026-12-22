use super::*;

#[derive(Default)]
pub(super) struct NetCheckShared {
    pub(super) gen_id: u64,
    pub(super) running: bool,
    pub(super) fixing: Option<String>,
    pub(super) report: Option<crate::doctor::DoctorReport>,
    pub(super) fix_done: Option<Result<String, String>>,
    pub(super) collapsed: bool,
}

#[derive(Clone, Default)]
pub(super) struct NetCheck {
    pub(super) shared: Arc<Mutex<NetCheckShared>>,
    pub(super) show_raw: bool,
}

impl NetCheck {
    pub(super) fn snapshot(&self) -> (bool, Option<String>, Option<crate::doctor::DoctorReport>, bool) {
        let sh = self.shared.lock().unwrap();
        (sh.running, sh.fixing.clone(), sh.report.clone(), sh.collapsed)
    }

    pub(super) fn toggle_collapsed(&self) {
        let mut sh = self.shared.lock().unwrap();
        sh.collapsed = !sh.collapsed;
    }

    pub(super) fn take_fix_done(&self) -> Option<Result<String, String>> {
        self.shared.lock().unwrap().fix_done.take()
    }

    pub(super) fn start(&self, ctx: &egui::Context, input: crate::doctor::DoctorInput) {
        if super::backend::PREVIEW {
            return;
        }
        let gen_id = {
            let mut sh = self.shared.lock().unwrap();
            sh.gen_id += 1;
            sh.running = true;
            sh.collapsed = false;
            sh.gen_id
        };
        let shared = self.shared.clone();
        let thread_ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("net-doctor".into()).spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_multi_thread().enable_all().build() else {
                let mut sh = shared.lock().unwrap();
                if sh.gen_id == gen_id {
                    sh.running = false;
                }
                thread_ctx.request_repaint();
                return;
            };
            let report = rt.block_on(crate::doctor::diagnose(input));
            let mut sh = shared.lock().unwrap();
            if sh.gen_id == gen_id {
                sh.report = Some(report);
                sh.running = false;
            }
            thread_ctx.request_repaint();
        });
        if spawned.is_err() {
            let mut sh = self.shared.lock().unwrap();
            if sh.gen_id == gen_id {
                sh.running = false;
            }
        }
        ctx.request_repaint();
    }

    pub(super) fn start_fix(&self, ctx: &egui::Context, action: crate::doctor::FixAction, label: String) {
        if super::backend::PREVIEW {
            return;
        }
        {
            let mut sh = self.shared.lock().unwrap();
            if sh.fixing.is_some() {
                return;
            }
            sh.fixing = Some(label);
        }
        let shared = self.shared.clone();
        let thread_ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("net-fix".into()).spawn(move || {
            let res = crate::doctor::run_fix_elevated(&action).map_err(|e| format!("{e:#}"));
            let mut sh = shared.lock().unwrap();
            sh.fixing = None;
            sh.fix_done = Some(res);
            thread_ctx.request_repaint();
        });
        if spawned.is_err() {
            let mut sh = self.shared.lock().unwrap();
            sh.fixing = None;
            sh.fix_done = Some(Err(tr("无法启动修复线程", "Failed to start fix thread").into()));
        }
        ctx.request_repaint();
    }
}

impl App {
    pub(super) fn start_net_check(&self, ctx: &egui::Context, snap: &Snap, public_override: Option<bool>, lan_override: Option<bool>) {
        let own_relays = snap
            .relays
            .iter()
            .map(|r| crate::store::relay_urls(&r.url))
            .filter(|v| !v.is_empty())
            .collect();
        let input = crate::doctor::DoctorInput {
            public_relays: public_override.unwrap_or(snap.public),
            lan_visible: lan_override.unwrap_or(snap.lan),
            own_relays,
        };
        self.net_check.start(ctx, input);
    }

    pub(super) fn handle_doctor_action(&mut self, ctx: &egui::Context, snap: &Snap, action: crate::doctor::FixAction) {
        use crate::doctor::FixAction;
        match action {
            FixAction::EnablePublicRelays => match self.b.request("set\tpublic\t1") {
                Ok(_) => {
                    self.toast(Tone::Ok, tr("已开启公网辅助连接，正在重新检测…", "Enabled Public Assist, re-testing…"));
                    self.start_net_check(ctx, snap, Some(true), None);
                }
                Err(e) => self.toast(Tone::Err, format!("{e:#}")),
            },
            FixAction::EnableLanDiscovery => match self.b.request("set\tlan\t1") {
                Ok(_) => {
                    self.toast(Tone::Ok, tr("已开启局域网发现，正在重新检测…", "Enabled LAN Discovery, re-testing…"));
                    self.start_net_check(ctx, snap, None, Some(true));
                }
                Err(e) => self.toast(Tone::Err, format!("{e:#}")),
            },
            FixAction::EnableIpv6 { .. } | FixAction::AllowFirewall | FixAction::SetPrivateNetwork { .. } => {
                let label = action.label().to_string();
                self.net_check.start_fix(ctx, action, label);
            }
            FixAction::CopyText { text, .. } => {
                ctx.copy_text(text.clone());
                self.toast(
                    Tone::Ok,
                    if is_en() {
                        format!("Copied: {text}")
                    } else {
                        format!("已复制：{text}")
                    },
                );
            }
            FixAction::OpenUrl { url, .. } => {
                if let Err(e) = crate::doctor::open_shell_target(&url) {
                    self.toast(Tone::Err, format!("{e:#}"));
                }
            }
            FixAction::OpenNetworkAdapters => {
                if let Err(e) = crate::doctor::open_shell_target("ncpa.cpl") {
                    self.toast(Tone::Err, format!("{e:#}"));
                }
            }
            FixAction::OpenNetworkSettings => {
                if let Err(e) = crate::doctor::open_shell_target("ms-settings:network-status") {
                    self.toast(Tone::Err, format!("{e:#}"));
                }
            }
            FixAction::JumpRelays => {
                self.jump_settings(SettingsTarget::Relays);
            }
        }
    }

    pub(super) fn net_check_panel(
        &mut self,
        ui: &mut egui::Ui,
        rep: &crate::doctor::DoctorReport,
        busy: bool,
        pending_action: &mut Option<crate::doctor::FixAction>,
        copy_report: &mut Option<String>,
    ) {
        use crate::doctor::{FixAction, Level};
        let c = pal();
        // `.doc`: under the network check line, past its icon (padding 4 16 16 48).
        let top = ui.cursor().top();
        ui.painter().hline(ui.max_rect().x_range(), top, Stroke::new(1.0, c.sep));
        // Icon, its colour, and the tint of the card it is on.
        let look = |l: Level| match l {
            Level::Ok => (ic::OK, c.green, c.green_tint),
            Level::Warn => (ic::WARN, c.amber_text, c.amber_tint),
            Level::Err => (ic::ERR, c.danger, c.red_tint),
            Level::Info => (ic::INFO, w_accent_text(), w_accent_tint()),
        };
        Frame::new().inner_margin(Margin { left: 48, right: 16, top: 4, bottom: 16 }).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(8.0, 0.0);

            // `.doc-verdict`: the overall result on its colour, 复制报告 at the top right.
            let (v_icon, v_fg, v_bg) = look(rep.level);
            Frame::new().fill(v_bg).corner_radius(14).inner_margin(Margin { left: 14, right: 10, top: 12, bottom: 12 }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let full = ui.available_rect_before_wrap();
                let mut acts = ui.new_child(
                    UiBuilder::new().max_rect(Rect::from_min_size(full.min, vec2(full.width(), 30.0))).layout(Layout::right_to_left(Align::Min)),
                );
                if Btn::new(tr("复制报告", "Copy Report")).icon(ic::COPY).look(Look::Ghost).height(30.0).enabled(!busy).show(&mut acts).clicked() {
                    *copy_report = Some(rep.to_plain_text());
                }
                let text_x = full.left() + 19.0 + 10.0;
                let text_w = (acts.min_rect().left() - 10.0 - text_x).max(60.0);
                glyph(ui.painter(), pos2(full.left() + 9.5, full.top() + 10.5), v_icon, 17.0, v_fg);
                let mut y = full.top();
                let h = set_text(ui, &rep.headline, font(13.5), c.text, 19.6, text_w);
                let hh = h.size().y;
                ui.painter().galley(pos2(text_x, y), h, c.text);
                y += hh;
                if !rep.summary.is_empty() {
                    let s = set_text(ui, &rep.summary, font(12.0), c.text2, 17.4, text_w);
                    let sh = s.size().y;
                    ui.painter().galley(pos2(text_x, y), s, c.text2);
                    y += sh;
                }
                ui.allocate_exact_size(vec2(full.width(), (y - full.top()).max(30.0)), Sense::hover());
            });

            // `.doc-issue`: what to fix, each on a faint card ringed in its colour.
            let expanded: Vec<_> = rep
                .items
                .iter()
                .filter(|it| matches!(it.level, Level::Err | Level::Warn) || (it.level == Level::Info && (!it.guidance.is_empty() || !it.actions.is_empty())))
                .collect();
            for item in expanded {
                ui.add_space(8.0);
                let (icon, fg, ring) = look(item.level);
                let card = Frame::new().fill(w_row_hover()).corner_radius(14).inner_margin(Margin::symmetric(13, 11)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let w = ui.available_width();
                    let g = set_text(ui, &item.title, font(13.0), c.text, 18.85, w - 24.0);
                    let (head, _) = ui.allocate_exact_size(vec2(w, g.size().y), Sense::hover());
                    glyph(ui.painter(), pos2(head.left() + 8.0, head.center().y), icon, 15.0, fg);
                    ui.painter().galley(pos2(head.left() + 24.0, head.top()), g, c.text);
                    if !item.detail.is_empty() {
                        ui.add_space(2.0);
                        set_para(ui, &item.detail, font(12.0), c.text2, 17.4, 24.0);
                    }
                    if !item.guidance.is_empty() {
                        ui.add_space(4.0);
                        set_para(ui, &item.guidance, font(12.5), c.text, 18.1, 24.0);
                    }
                    if !item.actions.is_empty() {
                        ui.add_space(9.0);
                        let at = ui.cursor().min + vec2(24.0, 0.0);
                        let mut row = ui.new_child(
                            UiBuilder::new()
                                .max_rect(Rect::from_min_size(at, vec2(w - 24.0, f32::INFINITY)))
                                .layout(Layout::left_to_right(Align::Min).with_main_wrap(true)),
                        );
                        row.spacing_mut().item_spacing = vec2(8.0, 8.0);
                        for act in &item.actions {
                            let is_direct_fix = matches!(
                                act,
                                FixAction::EnablePublicRelays
                                    | FixAction::EnableLanDiscovery
                                    | FixAction::EnableIpv6 { .. }
                                    | FixAction::AllowFirewall
                                    | FixAction::SetPrivateNetwork { .. }
                            );
                            let mut btn = Btn::new(act.label()).height(30.0);
                            if is_direct_fix {
                                btn = btn.look(Look::Primary).enabled(!busy);
                                if act.needs_admin() {
                                    btn = btn.icon(ic::SHIELD);
                                }
                            } else if matches!(act, FixAction::CopyText { .. }) {
                                btn = btn.icon(ic::COPY);
                            } else if matches!(act, FixAction::OpenUrl { .. } | FixAction::OpenNetworkAdapters | FixAction::OpenNetworkSettings) {
                                btn = btn.icon(ic::LINK);
                            }
                            if btn.show(&mut row).clicked() {
                                *pending_action = Some(act.clone());
                            }
                        }
                        let h = row.min_rect().height();
                        ui.allocate_exact_size(vec2(w, h), Sense::hover());
                    }
                });
                ui.painter().rect_stroke(card.response.rect, 14.0, Stroke::new(1.0, ring), StrokeKind::Inside);
            }

            // `.doc-pass`: what is fine, one short line each.
            let compact: Vec<_> = rep
                .items
                .iter()
                .filter(|it| it.level == Level::Ok || (it.level == Level::Info && it.guidance.is_empty() && it.actions.is_empty()))
                .collect();
            if !compact.is_empty() {
                ui.add_space(8.0);
                Frame::new().fill(w_row_hover()).corner_radius(14).inner_margin(Margin::symmetric(13, 7)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let w = ui.available_width();
                    for item in compact {
                        let (icon, col) = if item.level == Level::Ok { (ic::OK, c.green) } else { (ic::INFO, w_accent_text()) };
                        let line = if item.detail.is_empty() { item.title.clone() } else { format!("{}  ·  {}", item.title, item.detail) };
                        let g = set_text(ui, &line, font(12.5), c.text2, 24.4, w - 22.0);
                        let (rect, _) = ui.allocate_exact_size(vec2(w, g.size().y), Sense::hover());
                        glyph(ui.painter(), pos2(rect.left() + 7.0, rect.top() + 12.2), icon, 13.0, col);
                        ui.painter().galley(pos2(rect.left() + 22.0, rect.top()), g, c.text2);
                    }
                });
            }

            // `.doc-foot`: the technical details toggle, and how long it took.
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let label = if self.net_check.show_raw {
                    tr("收起技术详情", "Hide Technical Details")
                } else {
                    tr("查看技术详情", "Show Technical Details")
                };
                if Btn::new(label).look(Look::Ghost).height(28.0).show(ui).clicked() {
                    self.net_check.show_raw = !self.net_check.show_raw;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let ms = rep.elapsed_ms;
                    let note = if is_en() { format!("Completed in {ms} ms") } else { format!("耗时 {ms} ms") };
                    ui.label(RichText::new(note).size(11.5).color(c.text3));
                });
            });
            if self.net_check.show_raw && !rep.raw_lines.is_empty() {
                ui.add_space(4.0);
                Frame::new().fill(c.field).corner_radius(10).inner_margin(Margin::symmetric(11, 9)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let g = set_text(ui, &rep.raw_lines.join("\n"), FontId::monospace(11.5), c.text2, 18.4, ui.available_width());
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), g.size().y), Sense::hover());
                    ui.painter().galley(rect.min, g, c.text2);
                });
            }
        });
    }

}
