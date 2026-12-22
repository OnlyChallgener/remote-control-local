use super::*;

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum InstallPhase {
    Unavailable,
    NotInstalled,
    Installing,
    Removing,
    InstallFailed,
    Installed,
}

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewSim {
    NotInstalled,
    Installing(Instant),
    Installed,
    Removing(Instant),
}

#[cfg(windows)]
impl PreviewSim {
    /// 预览模式本地推进「未安装 → 安装中 → 已安装 → 卸载中 → 未安装」动效状态。
    fn step<'a>(
        &mut self,
        ctx: &egui::Context,
        enabled: bool,
        live_status: &'a str,
        expanded: &mut bool,
    ) -> (InstallPhase, &'a str) {
        match *self {
            Self::Installing(t0) if t0.elapsed() >= Duration::from_millis(850) => {
                *self = Self::Installed;
                *expanded = true;
            }
            Self::Removing(t0) if t0.elapsed() >= Duration::from_millis(550) => {
                *self = Self::NotInstalled;
            }
            Self::Installing(_) | Self::Removing(_) => {
                ctx.request_repaint_after(Duration::from_millis(40));
            }
            Self::NotInstalled | Self::Installed => {}
        }
        match *self {
            Self::NotInstalled => (InstallPhase::NotInstalled, tr("未安装", "Not installed")),
            Self::Installing(_) => (InstallPhase::Installing, tr("正在下载并校验", "Downloading & verifying")),
            Self::Removing(_) => (InstallPhase::Removing, tr("正在删除", "Removing")),
            Self::Installed => (
                InstallPhase::Installed,
                if enabled { live_status } else { tr("已安装，未启用", "Installed, off") },
            ),
        }
    }
}

#[cfg(windows)]
const EASYTIER_PLUGIN_REPO_URL: &str = "https://github.com/Peteroooooooo/rc-easytier-plugin";
#[cfg(windows)]
const SUDOVDA_REPO_URL: &str = "https://github.com/SudoMaker/SudoVDA";
#[cfg(windows)]
const VIGEMBUS_REPO_URL: &str = crate::gamepad::VIGEMBUS_REPO_URL;

#[cfg(windows)]
pub(super) struct RoomEditor {
    id: iroh::EndpointId,
    service: bool,
    room: crate::plugin_easytier::Room,
    public_peers: Vec<bool>,
    custom_peers: String,
    qr: Option<qr::QrCode>,
    expanded: bool,
    info_open: bool,
    advanced_open: bool,
    was_installing: bool,
    dirty: bool,
    pending_save_at: Option<Instant>,
    preview: PreviewSim,
}

#[cfg(windows)]
impl RoomEditor {
    pub(super) fn clear_qr(&mut self) {
        self.qr = None;
    }

    fn split_peers(peers: &[String]) -> (Vec<bool>, String) {
        let presets = crate::plugin_easytier::PUBLIC_PEERS;
        let selected = presets
            .iter()
            .map(|(_, _, url)| peers.iter().any(|p| p == url))
            .collect();
        let custom = peers
            .iter()
            .filter(|p| !presets.iter().any(|(_, _, url)| p.as_str() == *url))
            .cloned()
            .collect::<Vec<_>>()
            .join(" ");
        (selected, custom)
    }

    fn sync_peers(&mut self) {
        let mut out = Vec::new();
        for ((_, _, url), &on) in crate::plugin_easytier::PUBLIC_PEERS
            .iter()
            .zip(&self.public_peers)
        {
            if on {
                out.push((*url).to_owned());
            }
        }
        for tok in self.custom_peers.split_whitespace() {
            if !out.iter().any(|p| p == tok) {
                out.push(tok.to_owned());
            }
        }
        self.room.peers = out;
    }

    fn reset_default_peers(&mut self) {
        self.public_peers.fill(true);
        self.custom_peers.clear();
        self.dirty = true;
        self.qr = None;
    }
}

pub(super) struct VdispUi {
    pub(super) expanded: bool,
    info_open: bool,
    err_open: bool,
    add_open: bool,
    w: String,
    h: String,
    hz: String,
    form_init: bool,
}

impl Default for VdispUi {
    fn default() -> Self {
        Self {
            expanded: false,
            info_open: false,
            err_open: false,
            add_open: false,
            w: "1920".into(),
            h: "1080".into(),
            hz: "60".into(),
            form_init: false,
        }
    }
}

#[derive(Default)]
pub(super) struct GamepadUi {
    expanded: bool,
    info_open: bool,
    err_open: bool,
}

#[cfg(windows)]
pub(super) struct AutoUnlockUi {
    expanded: bool,
    info_open: bool,
    loaded: bool,
    meta: std::collections::BTreeMap<String, crate::unlock_vault::VaultMeta>,
    editing_id: Option<String>,
    secret: String,
    is_pin: bool,
    auto: bool,
}

#[cfg(windows)]
impl Default for AutoUnlockUi {
    fn default() -> Self {
        Self {
            expanded: false,
            info_open: false,
            loaded: false,
            meta: std::collections::BTreeMap::new(),
            editing_id: None,
            secret: String::new(),
            is_pin: true,
            auto: true,
        }
    }
}

/// 统一的「展开 / 收起」胶囊按钮，宽度锁定为两者较大值，切换时不抖动。
fn expand_pill_btn(ui: &mut egui::Ui, open: bool) -> egui::Response {
    let open_lbl = tr("展开", "Expand");
    let close_lbl = tr("收起", "Hide");
    let min_w = {
        let w1 = ui.painter().layout_no_wrap(open_lbl.into(), font(12.0), Color32::PLACEHOLDER).size().x;
        let w2 = ui.painter().layout_no_wrap(close_lbl.into(), font(12.0), Color32::PLACEHOLDER).size().x;
        w1.max(w2) + 36.0
    };
    let (label, icon) = if open {
        (close_lbl, ic::CHEVRON_UP)
    } else {
        (open_lbl, ic::CHEVRON_DOWN)
    };
    Btn::new(label).trail_icon(icon).min_width(min_w).height(28.0).show(ui)
}

/// 插件抽屉内统一的顶部分隔线 + 缩进容器。
fn drawer_section(ui: &mut egui::Ui, margin: Margin, add: impl FnOnce(&mut egui::Ui)) {
    let top = ui.cursor().top();
    ui.painter().hline(ui.max_rect().x_range(), top, Stroke::new(1.0, pal().sep));
    Frame::NONE.inner_margin(margin).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

/// 插件抽屉底部标准水平操作栏。
fn drawer_bar(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    drawer_section(ui, Margin { left: 48, right: 14, top: 10, bottom: 10 }, |ui| {
        ui.horizontal(add);
    });
}

fn skill_badge(st: crate::term::SkillState, c: &Pal) -> Option<(&'static str, Color32, Color32)> {
    match st {
        crate::term::SkillState::Installed => Some((tr("已安装", "Installed"), c.green_tint, c.green)),
        crate::term::SkillState::Outdated => Some((tr("有更新", "Update"), c.amber_tint, c.amber_text)),
        crate::term::SkillState::NotInstalled => None,
    }
}

#[cfg(windows)]
fn easytier_phase(status: &str) -> InstallPhase {
    match status {
        "未安装" => InstallPhase::NotInstalled,
        "正在下载并校验" => InstallPhase::Installing,
        "正在删除" => InstallPhase::Removing,
        "插件下载或校验失败" => InstallPhase::InstallFailed,
        "" | "已停用" | "正在检查插件" | "无 IPv4 监听端口" => InstallPhase::Unavailable,
        s if s.starts_with("插件不可用") => InstallPhase::Unavailable,
        _ => InstallPhase::Installed,
    }
}

#[cfg(windows)]
fn easytier_status_badge(status: &str, available: bool, c: &Pal) -> (&'static str, Color32, Color32) {
    if !available || status == "无 IPv4 监听端口" {
        return (tr("未就绪", "Unavailable"), c.fill, c.text2);
    }
    if status.contains("不可用")
        || status.contains("失败")
        || status.contains("错误")
        || status.contains("Error")
        || status.contains("Failed")
    {
        (tr("异常", "Error"), c.red_tint, c.danger)
    } else if status.contains("运行中") || status.contains("Running") {
        (tr("运行中", "Running"), c.green_tint, c.green)
    } else if status.contains("正在")
        || status.contains("下载")
        || status.contains("启动")
        || status.contains("Starting")
        || status.contains("Downloading")
    {
        (tr("处理中", "Working"), c.amber_tint, c.amber_text)
    } else {
        (tr("未启用", "Off"), c.fill, c.text2)
    }
}

impl App {
    /// 插件页：每个插件默认收成极简单行，点击展开抽屉再展示完整配置与卸载。
    pub(super) fn plugins(&mut self, ui: &mut egui::Ui, snap: &Snap) {
        let spacing = ui.spacing().item_spacing;
        ui.spacing_mut().item_spacing.y = 0.0;
        set_title(ui, tr("插件", "Plugins"));
        set_head(
            ui,
            tr("扩展插件", "Extensions"),
            Some(tr("按需安装，点击展开配置", "Install on demand, expand to configure")),
        );
        #[cfg(windows)]
        self.easytier_card(ui, snap);
        #[cfg(not(windows))]
        {
            group(ui, |ui| {
                Item::new(Lead::Icon(ic::GLOBE), "EasyTier")
                    .desc(tr("当前平台暂未提供 EasyTier 插件", "EasyTier plugin is not available on this platform yet"))
                    .first(true)
                    .show(ui, |_| {});
            });
        }
        ui.add_space(12.0);
        #[cfg(windows)]
        self.vdisplay_plugin_card(ui, snap);
        #[cfg(not(windows))]
        {
            group(ui, |ui| {
                Item::new(Lead::Icon(ic::DESKTOP), tr("虚拟显示器", "Virtual Display"))
                    .desc(tr("当前平台暂不支持虚拟显示器插件", "Virtual Display plugin is not supported on this platform yet"))
                    .first(true)
                    .show(ui, |_| {});
            });
        }
        ui.add_space(12.0);
        #[cfg(windows)]
        self.gamepad_plugin_card(ui, snap);
        #[cfg(not(windows))]
        {
            group(ui, |ui| {
                Item::new(Lead::Icon(ic::GAMEPAD), tr("虚拟手柄", "Virtual Gamepad"))
                    .desc(tr("当前平台暂不支持虚拟手柄插件", "Virtual Gamepad plugin is not supported on this platform yet"))
                    .first(true)
                    .show(ui, |_| {});
            });
        }
        #[cfg(windows)]
        if !snap.host_only {
            ui.add_space(12.0);
            self.auto_unlock_plugin_card(ui, snap);
        }
        if !snap.host_only {
            ui.add_space(12.0);
            self.ai_skill_plugin_card(ui);
        }
        ui.spacing_mut().item_spacing = spacing;
    }

    #[cfg(windows)]
    fn easytier_card(&mut self, ui: &mut egui::Ui, snap: &Snap) {
        let mut install_plugin = false;
        let mut remove_plugin = false;
        let mut save_json: Option<String> = None;
        let mut toast_msg: Option<(Tone, String)> = None;
        let mut open_repo = false;

        group(ui, |ui| {
            let c = pal();
            let intro = tr("异地组网与跨网设备发现", "Mesh networking & cross-network device discovery");

            let Some(id) = snap.easytier_available.then(|| snap.me.parse().ok()).flatten() else {
                let (badge_text, badge_bg, badge_fg) = easytier_status_badge(&snap.easytier, false, &c);
                Item::new(Lead::Icon(ic::GLOBE), "EasyTier")
                    .title_badge(badge_text, badge_bg, badge_fg)
                    .desc(if snap.easytier.is_empty() { intro } else { &snap.easytier })
                    .first(true)
                    .show(ui, |_| {});
                return;
            };

            if self.easytier.as_ref().is_none_or(|e| e.id != id || e.service != snap.service) {
                let room = if super::backend::PREVIEW {
                    let mut preview_room = crate::plugin_easytier::Room::default();
                    preview_room.enabled = true;
                    preview_room.room_name = "my-home-room".into();
                    preview_room.room_secret = "preview-secret".into();
                    preview_room
                } else {
                    match crate::plugin_easytier::Room::local(id, snap.service) {
                        Ok(room) => room,
                        Err(e) => {
                            let msg = e.to_string();
                            Item::new(Lead::Icon(ic::GLOBE), "EasyTier")
                                .title_badge(tr("异常", "Error"), c.red_tint, c.danger)
                                .desc(&msg)
                                .first(true)
                                .show(ui, |_| {});
                            return;
                        }
                    }
                };
                let (public_peers, custom_peers) = RoomEditor::split_peers(&room.peers);
                self.easytier = Some(RoomEditor {
                    id,
                    service: snap.service,
                    public_peers,
                    custom_peers,
                    room,
                    qr: None,
                    expanded: false,
                    info_open: false,
                    advanced_open: false,
                    was_installing: false,
                    dirty: false,
                    pending_save_at: None,
                    preview: PreviewSim::NotInstalled,
                });
            }

            let editor = self.easytier.as_mut().unwrap();

            let (phase, status_text) = if super::backend::PREVIEW {
                editor.preview.step(ui.ctx(), editor.room.enabled, snap.easytier.as_str(), &mut editor.expanded)
            } else {
                let p = easytier_phase(&snap.easytier);
                if editor.was_installing && p == InstallPhase::Installed {
                    editor.expanded = true;
                }
                editor.was_installing = p == InstallPhase::Installing;
                // 若后台拒绝了启用（如节点地址校验失败），超时后将开关回正为实际停用态。
                if snap.easytier == "已安装，未启用" {
                    let settled = editor.pending_save_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(1500));
                    if settled && editor.room.enabled && !editor.dirty {
                        editor.room.enabled = false;
                        editor.pending_save_at = None;
                    }
                } else if snap.easytier != "正在保存设置" {
                    editor.pending_save_at = None;
                }
                (p, snap.easytier.as_str())
            };

            if phase != InstallPhase::Installed {
                editor.expanded = false;
                editor.advanced_open = false;
                editor.qr = None;
            }

            let (badge, desc, right_w) = match phase {
                InstallPhase::Unavailable => (
                    Some(easytier_status_badge(status_text, status_text != "无 IPv4 监听端口", &c)),
                    if status_text.is_empty() { intro } else { status_text },
                    0.0,
                ),
                InstallPhase::NotInstalled => (None, intro, 96.0),
                InstallPhase::Installing => (
                    Some((tr("安装中", "Installing"), c.amber_tint, c.amber_text)),
                    status_text,
                    120.0,
                ),
                InstallPhase::Removing => (
                    Some((tr("卸载中", "Removing"), c.amber_tint, c.amber_text)),
                    status_text,
                    120.0,
                ),
                InstallPhase::InstallFailed => (
                    Some((tr("安装失败", "Failed"), c.red_tint, c.danger)),
                    status_text,
                    96.0,
                ),
                InstallPhase::Installed => (
                    Some(easytier_status_badge(status_text, true, &c)),
                    if status_text.is_empty() { intro } else { status_text },
                    156.0,
                ),
            };

            let mut item = Item::new(Lead::Icon(ic::GLOBE), "EasyTier")
                .title_info(editor.info_open, tr("EasyTier 说明", "About EasyTier"))
                .desc(desc)
                .first(true)
                .right_width(right_w);
            if let Some((bt, bg, fg)) = badge {
                item = item.title_badge(bt, bg, fg);
            }

            let info_resp = item.show(ui, |ui| match phase {
                InstallPhase::Unavailable => {}
                InstallPhase::NotInstalled | InstallPhase::InstallFailed => {
                    let label = if phase == InstallPhase::InstallFailed {
                        tr("重试", "Retry")
                    } else {
                        tr("安装", "Install")
                    };
                    if Btn::new(label).look(Look::Primary).height(30.0).show(ui).clicked() {
                        if super::backend::PREVIEW {
                            editor.preview = PreviewSim::Installing(Instant::now());
                        } else {
                            install_plugin = true;
                        }
                    }
                }
                InstallPhase::Installing | InstallPhase::Removing => {
                    let label = if phase == InstallPhase::Installing {
                        tr("安装中…", "Installing…")
                    } else {
                        tr("卸载中…", "Removing…")
                    };
                    Btn::new(label).busy().enabled(false).height(30.0).show(ui);
                }
                InstallPhase::Installed => {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    // Item 右侧为 right_to_left 排布：先画开关放最右，再画展开胶囊放其左。
                    if switch(ui, &mut editor.room.enabled, true, "EasyTier").changed() {
                        editor.qr = None;
                        if editor.room.enabled
                            && (editor.room.room_name.trim().is_empty() || editor.room.room_secret.trim().is_empty())
                        {
                            editor.room.enabled = false;
                            editor.expanded = true;
                            toast_msg = Some((
                                Tone::Warn,
                                tr("请先填写房间名和密码，再点击保存并应用", "Enter room name and password, then click Save and apply").into(),
                            ));
                        } else if !super::backend::PREVIEW {
                            editor.sync_peers();
                            if let Ok(json) = serde_json::to_string(&editor.room) {
                                editor.dirty = false;
                                editor.pending_save_at = Some(Instant::now());
                                save_json = Some(json);
                            }
                        }
                    }
                    if expand_pill_btn(ui, editor.expanded).clicked() {
                        editor.expanded = !editor.expanded;
                        if !editor.expanded {
                            editor.qr = None;
                        }
                    }
                }
            });
            if info_resp.is_some_and(|r| r.clicked()) {
                editor.info_open = !editor.info_open;
            }

            reveal(ui, Id::new("et-help"), editor.info_open, 0.0, |ui| {
                let (hide, clicked_repo) = set_band_with_link(
                    ui,
                    tr(
                        "安装后支持：\n· 通过相同房间名和密码自动发现并互联跨网设备\n· 优先直连打洞，不通时经由公共或自建节点转发",
                        "Enables:\n· Automatic cross-network discovery and mesh connectivity via shared room credentials\n· Direct hole-punching first, with public or self-hosted peer fallback",
                    ),
                    c.text2,
                    tr("如无需要，可不安装", "Optional if you don't need it"),
                    tr("收起", "Hide"),
                    Some(("GitHub", EASYTIER_PLUGIN_REPO_URL)),
                );
                if hide {
                    editor.info_open = false;
                }
                if clicked_repo {
                    open_repo = true;
                }
            });

            if phase != InstallPhase::Installed {
                return;
            }

            // 点击展开后滑落淡入完整配置与卸载按钮。
            reveal(ui, Id::new("et-drawer"), editor.expanded, 0.0, |ui| {
                Item::new(Lead::Icon(ic::LINK), tr("房间名", "Room name"))
                    .desc(tr("相同房间名与密码的设备会自动互相发现", "Devices sharing the same room name and password discover each other"))
                    .sub()
                    .right_width(240.0)
                    .show(ui, |ui| {
                        let edit = TextEdit::singleline(&mut editor.room.room_name)
                            .hint_text(tr("输入房间名", "Enter room name"));
                        if set_field(ui, edit, vec2(220.0, 32.0), 12, font(13.5), true).changed() {
                            editor.dirty = true;
                            editor.qr = None;
                        }
                    });

                Item::new(Lead::Icon(ic::LOCK), tr("房间密码", "Room password"))
                    .desc(tr("用于加密房间内节点通信", "Encrypts mesh traffic within the room"))
                    .sub()
                    .right_width(240.0)
                    .show(ui, |ui| {
                        let edit = TextEdit::singleline(&mut editor.room.room_secret)
                            .password(true)
                            .hint_text(tr("输入房间密码", "Enter room password"));
                        if set_field(ui, edit, vec2(220.0, 32.0), 12, font(13.5), true).changed() {
                            editor.dirty = true;
                            editor.qr = None;
                        }
                    });

                drawer_bar(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let adv_icon = if editor.advanced_open { ic::CHEVRON_UP } else { ic::CHEVRON_DOWN };
                    if Btn::new(tr("高级设置", "Advanced"))
                        .look(Look::Ghost)
                        .trail_icon(adv_icon)
                        .height(28.0)
                        .show(ui)
                        .clicked()
                    {
                        editor.advanced_open = !editor.advanced_open;
                        if !editor.advanced_open {
                            editor.qr = None;
                        }
                    }
                    if Btn::new(tr("卸载", "Uninstall"))
                        .look(Look::Danger)
                        .icon(ic::DEL)
                        .height(28.0)
                        .show(ui)
                        .clicked()
                    {
                        if super::backend::PREVIEW {
                            editor.preview = PreviewSim::Removing(Instant::now());
                        } else {
                            remove_plugin = true;
                        }
                    }
                    ui.add_space(4.0);
                    if set_head_link(ui, "GitHub", EASYTIER_PLUGIN_REPO_URL).clicked() {
                        open_repo = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if Btn::new(tr("保存并应用", "Save and apply"))
                            .look(Look::Primary)
                            .height(28.0)
                            .show(ui)
                            .clicked()
                        {
                            editor.sync_peers();
                            if editor.room.peers.is_empty() {
                                toast_msg = Some((
                                    Tone::Err,
                                    tr("请至少选择一个公共节点或填写自定义节点", "Select at least one public peer or enter a custom peer").into(),
                                ));
                            } else {
                                match serde_json::to_string(&editor.room) {
                                    Ok(json) => {
                                        editor.dirty = false;
                                        editor.pending_save_at = Some(Instant::now());
                                        save_json = Some(json);
                                    }
                                    Err(_) => toast_msg = Some((Tone::Err, tr("设置无效", "Invalid settings").into())),
                                }
                            }
                        }
                    });
                });

                reveal(ui, Id::new("et-advanced"), editor.advanced_open, 0.0, |ui| {
                    drawer_section(ui, Margin { left: 48, right: 16, top: 10, bottom: 14 }, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(tr("公共节点（多选）", "Public peers"))
                                    .font(font(12.0))
                                    .color(c.text2),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if Btn::new(tr("恢复默认", "Reset"))
                                    .look(Look::Ghost)
                                    .height(22.0)
                                    .show(ui)
                                    .clicked()
                                {
                                    editor.reset_default_peers();
                                }
                            });
                        });
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                            for (i, &(zh, en, url)) in crate::plugin_easytier::PUBLIC_PEERS.iter().enumerate() {
                                let on = editor.public_peers.get(i).copied().unwrap_or(false);
                                if set_chip(ui, tr(zh, en), on).on_hover_text(url).clicked() {
                                    if let Some(slot) = editor.public_peers.get_mut(i) {
                                        *slot = !*slot;
                                    }
                                    editor.dirty = true;
                                    editor.qr = None;
                                }
                            }
                        });
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(tr(
                                "自定义节点（可选，空格分隔，支持 tcp:// 或 udp://）",
                                "Custom peers (optional, space-separated tcp:// or udp://)",
                            ))
                            .font(font(12.0))
                            .color(c.text2),
                        );
                        ui.add_space(6.0);
                        let peers_edit = TextEdit::singleline(&mut editor.custom_peers)
                            .hint_text("tcp://your-node.example:11010");
                        if set_field(ui, peers_edit, vec2(ui.available_width(), 32.0), 12, font(13.0), true).changed() {
                            editor.dirty = true;
                            editor.qr = None;
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let qr_label = if editor.qr.is_some() {
                                tr("隐藏房间二维码", "Hide room QR")
                            } else {
                                tr("显示房间二维码", "Show room QR")
                            };
                            if Btn::new(qr_label).height(28.0).show(ui).clicked() {
                                if editor.qr.is_some() {
                                    editor.qr = None;
                                } else if editor.dirty && !super::backend::PREVIEW {
                                    toast_msg = Some((
                                        Tone::Warn,
                                        tr("请先点击「保存并应用」再生成二维码", "Save and apply changes before showing QR").into(),
                                    ));
                                } else {
                                    editor.sync_peers();
                                    match editor.room.code() {
                                        Ok(code) => editor.qr = qr::QrCode::encode(&code),
                                        Err(e) => toast_msg = Some((Tone::Err, e.to_string())),
                                    }
                                }
                            }
                        });

                        reveal(ui, Id::new("et-qr"), editor.qr.is_some(), 0.0, |ui| {
                            let Some(q) = &editor.qr else { return };
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(tr(
                                    "含房间密码，请仅向受信任的人展示。",
                                    "Contains the room password. Share only with people you trust.",
                                ))
                                .font(font(12.0))
                                .color(c.amber_text),
                            );
                            ui.add_space(8.0);
                            let side = ui.available_width().min(204.0);
                            let (rect, _) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
                            ui.painter().rect(
                                rect,
                                CornerRadius::same(12),
                                Color32::WHITE,
                                Stroke::new(1.0, c.stroke),
                                StrokeKind::Inside,
                            );
                            devices::paint_qr_matrix(ui.painter(), rect, q, 1.0);
                        });
                    });
                });
            });
        });

        if install_plugin {
            self.b.act("easytier-install");
        }
        if remove_plugin {
            self.b.act("easytier-remove");
        }
        if let Some(json) = save_json {
            if super::backend::PREVIEW {
                self.b.preview_only();
            } else {
                self.b.act(&format!("easytier-save\t{json}"));
            }
        }
        if open_repo && let Err(e) = crate::doctor::open_shell_target(EASYTIER_PLUGIN_REPO_URL) {
            self.toast(Tone::Warn, format!("{e:#}"));
        }
        if let Some((tone, msg)) = toast_msg {
            self.toast(tone, msg);
        }
    }

    /// 虚拟显示器插件卡片：与 EasyTier 统一的单行 + 点击展开抽屉 + 安装/卸载规格。
    #[cfg(windows)]
    fn vdisplay_plugin_card(&mut self, ui: &mut egui::Ui, snap: &Snap) {
        let vd_hi = self.settings_highlight(ui.ctx(), SettingsTarget::Vdisplay);
        let vd = snap.vdriver.as_ref();
        let status = vd.map_or("not_installed", |v| v.status.as_str());
        let busy = self.b.vdisplay_busy() || status == "installing";
        let installed = status == "installed";
        let failed = status == "failed";
        let fail_err = vd.map(|v| v.error.as_str()).unwrap_or("");
        if !installed {
            self.vdisp.expanded = false;
            self.vdisp.add_open = false;
            self.vdisp.form_init = false;
        }

        let mut open_repo = false;
        let vd_resp = group_highlighted(ui, vd_hi, |ui| {
            let c = pal();
            let help_open = self.vdisp.info_open && !failed;
            let summary = if installed {
                if snap.vdisplays.is_empty() {
                    tr("已就绪，可新建最多 4 块虚拟屏", "Ready — create up to 4 virtual displays").to_string()
                } else if is_en() {
                    format!("{} active virtual display(s)", snap.vdisplays.len())
                } else {
                    format!("当前 {} 块活跃虚拟屏", snap.vdisplays.len())
                }
            } else if failed {
                tr("虚拟屏驱动安装未完成", "Virtual display driver installation failed").to_string()
            } else {
                tr("无显示器 / 合盖远程查看，或将其他设备用作副屏", "Headless remote viewing & extra virtual side displays").to_string()
            };

            let mut line = Item::new(Lead::Icon(ic::DESKTOP), tr("虚拟显示器", "Virtual Display"))
                .desc(&summary)
                .first(true)
                .right_width(140.0);
            if busy {
                line = line.title_badge(tr("处理中", "Working"), c.amber_tint, c.amber_text);
            } else if installed {
                line = line.title_badge(tr("已安装", "Installed"), c.green_tint, c.green);
            } else if failed {
                line = line.title_badge(tr("安装失败", "Failed"), c.red_tint, c.danger);
            }
            if !failed {
                line = line.title_info(help_open, tr("虚拟屏说明", "About virtual displays"));
            }

            let info = line.show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if busy {
                    Btn::new(tr("处理中…", "Working…")).busy().enabled(false).height(30.0).show(ui);
                } else if installed {
                    if expand_pill_btn(ui, self.vdisp.expanded).clicked() {
                        self.vdisp.expanded = !self.vdisp.expanded;
                    }
                } else {
                    let label = if failed { tr("重试", "Retry") } else { tr("安装", "Install") };
                    let mut btn = Btn::new(label).look(Look::Primary).height(30.0);
                    if !snap.service {
                        btn = btn.icon(ic::SHIELD);
                    }
                    if btn.show(ui).clicked() {
                        self.b.vdisplay_driver(true, snap.service);
                    }
                    if failed
                        && icon_button(ui, ic::INFO, 28.0, 14.0, tr("查看失败原因", "Show failure details"), false).clicked()
                    {
                        self.vdisp.err_open = !self.vdisp.err_open;
                    }
                }
            });
            if info.is_some_and(|r| r.clicked()) {
                self.vdisp.info_open = !self.vdisp.info_open;
            }

            reveal(ui, Id::new("vd-help"), help_open, 0.0, |ui| {
                let (hide, clicked_repo) = set_band_with_link(
                    ui,
                    tr(
                        "安装后支持：\n· 未连接显示器或笔记本合盖时，仍可远程查看桌面\n· 为电脑添加虚拟屏，将其他设备用作副屏",
                        "Enables:\n· Remote desktop even with no monitor or laptop lid closed\n· Extra virtual displays for phones or other PCs as side screens",
                    ),
                    c.text2,
                    tr("如无需要，可不安装", "Optional if you don't need it"),
                    tr("收起", "Hide"),
                    Some(("GitHub", SUDOVDA_REPO_URL)),
                );
                if hide {
                    self.vdisp.info_open = false;
                }
                if clicked_repo {
                    open_repo = true;
                }
            });
            reveal(ui, Id::new("vd-err"), failed && self.vdisp.err_open, 0.0, |ui| {
                let msg = if fail_err.is_empty() {
                    tr("安装未完成，可尝试以管理员身份运行 remote-control vdisplay install", "Install did not complete; try running remote-control vdisplay install as administrator").to_string()
                } else {
                    fail_err.to_string()
                };
                if set_band(ui, &msg, c.danger, "", tr("收起", "Hide")) {
                    self.vdisp.err_open = false;
                }
            });

            if !installed {
                return;
            }

            // 展开抽屉：活跃虚拟屏列表 + 新建表单 + 底部卸载按钮。
            reveal(ui, Id::new("vd-drawer"), self.vdisp.expanded, 0.0, |ui| {
                for d in &snap.vdisplays {
                    let (kind_tag, tag_bg, tag_fg) = match d.kind.as_str() {
                        "persistent" => (tr("常驻", "Pinned"), w_accent_tint(), c.text),
                        "auto" => (tr("自动", "Auto"), c.green_tint, c.green),
                        _ => (tr("临时", "Temp"), rgba(0xaf82ff, 0.18), hex(0xb99bff)),
                    };
                    let title = if is_en() {
                        format!("Virtual {}", d.slot)
                    } else {
                        format!("虚拟屏 {}", d.slot)
                    };
                    let src_desc = if d.kind == "persistent" {
                        tr("本机新建，手动关闭前一直保留", "Created locally; kept until closed").to_string()
                    } else {
                        let who = if d.source_name.is_empty() {
                            tr("控制端", "Controller").to_string()
                        } else {
                            d.source_name.clone()
                        };
                        match (d.kind.as_str(), d.expires_in_secs) {
                            ("auto", Some(s)) => {
                                if is_en() {
                                    format!("Auto-created by {who}, removing in {s}s")
                                } else {
                                    format!("{who}自动创建，{s} 秒后删除")
                                }
                            }
                            ("auto", None) => {
                                if is_en() {
                                    format!("Auto-created by {who} on connect")
                                } else {
                                    format!("{who}连接时自动创建")
                                }
                            }
                            (_, Some(s)) => {
                                if is_en() {
                                    format!("Requested by {who}, removing in {s}s")
                                } else {
                                    format!("{who}请求创建，{s} 秒后删除")
                                }
                            }
                            (_, None) => {
                                if is_en() {
                                    format!("Requested by {who}")
                                } else {
                                    format!("{who}请求创建")
                                }
                            }
                        }
                    };
                    let desc = format!("{}×{} · {}Hz · {src_desc}", d.width, d.height, d.hz);
                    Item::new(Lead::Icon(ic::DESKTOP), &title)
                        .sub()
                        .title_badge(kind_tag, tag_bg, tag_fg)
                        .desc(&desc)
                        .right_width(120.0)
                        .show(ui, |ui| {
                            if Btn::new(tr("关闭", "Close")).enabled(!busy).show(ui).clicked() {
                                self.b.vdisplay_close(d.id.clone());
                            }
                        });
                }

                let at_limit = snap.vdisplays.iter().filter(|d| d.slot != 0).count() >= crate::vdisplay::MAX_VIRTUAL_DISPLAYS;
                let form_open = self.vdisp.add_open && !at_limit;
                if form_open && !self.vdisp.form_init {
                    let (lw, lh, lhz) = vd
                        .map(|v| (v.last_width, v.last_height, v.last_hz))
                        .unwrap_or((crate::vdisplay::DEFAULT_WIDTH, crate::vdisplay::DEFAULT_HEIGHT, crate::vdisplay::DEFAULT_HZ));
                    self.vdisp.w = lw.to_string();
                    self.vdisp.h = lh.to_string();
                    self.vdisp.hz = lhz.to_string();
                    self.vdisp.form_init = true;
                }
                reveal(ui, Id::new("vd-form"), form_open, 0.0, |ui| {
                    drawer_section(ui, Margin { left: 48, right: 20, top: 8, bottom: 10 }, |ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
                        let parsed_w = self.vdisp.w.trim().parse::<u16>().ok();
                        let parsed_h = self.vdisp.h.trim().parse::<u16>().ok();
                        let parsed_hz = self.vdisp.hz.trim().parse::<u16>().ok();

                        set_vd_row(ui, tr("分辨率", "Size"), |ui| {
                            for &(pw, ph, label) in &[
                                (1280u16, 720u16, "1280×720"),
                                (1920, 1080, "1920×1080"),
                                (2560, 1440, "2560×1440"),
                                (2560, 1600, "2560×1600"),
                                (3840, 2160, "3840×2160"),
                            ] {
                                if set_chip(ui, label, parsed_w == Some(pw) && parsed_h == Some(ph)).clicked() {
                                    self.vdisp.w = pw.to_string();
                                    self.vdisp.h = ph.to_string();
                                }
                            }
                        });
                        set_vd_row(ui, "", |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            set_num(ui, &mut self.vdisp.w);
                            ui.label(RichText::new("×").size(12.0).color(c.text2));
                            set_num(ui, &mut self.vdisp.h);
                        });
                        set_vd_row(ui, tr("刷新率", "Refresh"), |ui| {
                            for &phz in &[60u16, 120, 144, 165, 240] {
                                if set_chip(ui, &phz.to_string(), parsed_hz == Some(phz)).clicked() {
                                    self.vdisp.hz = phz.to_string();
                                }
                            }
                        });
                        set_vd_row(ui, "", |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            set_num(ui, &mut self.vdisp.hz);
                            ui.label(RichText::new("Hz").size(12.0).color(c.text2));
                        });

                        let spec_ok = match (parsed_w, parsed_h, parsed_hz) {
                            (Some(w), Some(h), Some(hz)) => crate::vdisplay::validate_spec(w, h, hz),
                            (Some(_), Some(_), None) => Err(anyhow::anyhow!("{}", tr("刷新率范围：60 到 240 Hz", "Refresh rate: 60 to 240 Hz"))),
                            _ => Err(anyhow::anyhow!("{}", tr("分辨率范围：1280×720 到 3840×2160（横竖都可以）", "Resolution: 1280×720 to 3840×2160 (landscape or portrait)"))),
                        };
                        let (err_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 16.0), Sense::hover());
                        if let Err(err) = &spec_ok {
                            ui.painter().text(err_rect.left_center() + vec2(58.0, 0.0), Align2::LEFT_CENTER, format!("{err}"), font(11.5), c.danger);
                        }

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.add_space(-6.0);
                            ui.label(RichText::new(tr("手动关闭前一直保留，重启后自动恢复", "Kept until closed; auto-restored on reboot")).size(11.5).color(c.text2));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                if Btn::new(tr("创建", "Create")).look(Look::Primary).height(30.0).enabled(!busy && spec_ok.is_ok()).show(ui).clicked()
                                    && let Ok((w, h, hz)) = spec_ok
                                {
                                    self.b.vdisplay_add(w, h, hz);
                                    self.vdisp.add_open = false;
                                    self.vdisp.form_init = false;
                                }
                                if Btn::new(tr("取消", "Cancel")).look(Look::Ghost).height(30.0).show(ui).clicked() {
                                    self.vdisp.add_open = false;
                                    self.vdisp.form_init = false;
                                }
                            });
                        });
                        ui.add_space(2.0);
                    });
                });
                if !form_open {
                    let note = at_limit.then(|| tr("最多 4 块虚拟屏", "Max 4 virtual displays"));
                    if set_add_row(ui, tr("新建虚拟屏", "New virtual display"), 48.0, false, note).clicked() {
                        self.vdisp.add_open = true;
                        self.vdisp.form_init = false;
                    }
                }

                drawer_bar(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if Btn::new(tr("卸载", "Uninstall"))
                        .look(Look::Danger)
                        .icon(ic::DEL)
                        .enabled(!busy)
                        .height(28.0)
                        .show(ui)
                        .clicked()
                    {
                        self.b.vdisplay_driver(false, snap.service);
                    }
                    ui.add_space(4.0);
                    if set_head_link(ui, "GitHub", SUDOVDA_REPO_URL).clicked() {
                        open_repo = true;
                    }
                });
            });
        });

        if open_repo && let Err(e) = crate::doctor::open_shell_target(SUDOVDA_REPO_URL) {
            self.toast(Tone::Warn, format!("{e:#}"));
        }

        if self.scroll_to_settings == Some(SettingsTarget::Vdisplay) {
            self.scroll_to_settings = None;
            ui.scroll_to_rect(vd_resp.rect, Some(Align::Center));
        }
    }

    /// 虚拟手柄插件卡片：ViGEmBus 驱动安装、卸载与状态展示。
    #[cfg(windows)]
    fn gamepad_plugin_card(&mut self, ui: &mut egui::Ui, snap: &Snap) {
        let gp = snap.gdriver.as_ref();
        let status = gp.map_or("not_installed", |g| g.status.as_str());
        let busy = self.b.gamepad_busy() || status == "installing";
        let installed = status == "installed";
        let failed = status == "failed";
        let fail_err = gp.map(|g| g.error.as_str()).unwrap_or("");
        if !installed {
            self.gamepad.expanded = false;
        }

        let mut open_repo = false;
        group(ui, |ui| {
            let c = pal();
            let help_open = self.gamepad.info_open && !failed;
            let summary = if installed {
                tr("已就绪，远程连接手柄时自动生效", "Ready — activates automatically on remote gamepad input")
            } else if failed {
                tr("虚拟手柄驱动安装未完成", "Virtual gamepad driver installation failed")
            } else {
                tr(
                    "通过 ViGEmBus 模拟 Xbox 360 手柄，支持远程手柄游玩与震动反馈",
                    "Emulates Xbox 360 controllers via ViGEmBus with rumble feedback",
                )
            };

            let mut line = Item::new(Lead::Icon(ic::GAMEPAD), tr("虚拟手柄", "Virtual Gamepad"))
                .desc(summary)
                .first(true)
                .right_width(140.0);
            if busy {
                line = line.title_badge(tr("处理中", "Working"), c.amber_tint, c.amber_text);
            } else if installed {
                line = line.title_badge(tr("已安装", "Installed"), c.green_tint, c.green);
            } else if failed {
                line = line.title_badge(tr("安装失败", "Failed"), c.red_tint, c.danger);
            }
            if !failed {
                line = line.title_info(help_open, tr("虚拟手柄说明", "About virtual gamepad"));
            }

            let info = line.show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if busy {
                    Btn::new(tr("处理中…", "Working…")).busy().enabled(false).height(30.0).show(ui);
                } else if installed {
                    if expand_pill_btn(ui, self.gamepad.expanded).clicked() {
                        self.gamepad.expanded = !self.gamepad.expanded;
                    }
                } else {
                    let label = if failed { tr("重试", "Retry") } else { tr("安装", "Install") };
                    let mut btn = Btn::new(label).look(Look::Primary).height(30.0);
                    if !snap.service {
                        btn = btn.icon(ic::SHIELD);
                    }
                    if btn.show(ui).clicked() {
                        self.b.gamepad_driver(true, snap.service);
                    }
                    if failed
                        && icon_button(ui, ic::INFO, 28.0, 14.0, tr("查看失败原因", "Show failure details"), false).clicked()
                    {
                        self.gamepad.err_open = !self.gamepad.err_open;
                    }
                }
            });
            if info.is_some_and(|r| r.clicked()) {
                self.gamepad.info_open = !self.gamepad.info_open;
            }

            reveal(ui, Id::new("gp-help"), help_open, 0.0, |ui| {
                let (hide, clicked_repo) = set_band_with_link(
                    ui,
                    tr(
                        "安装后支持：\n· 远程控制端接入物理手柄时，自动在本机映射为虚拟 Xbox 360 手柄（最多 4 个）\n· 支持游戏震动反馈回传，无需额外配置",
                        "Enables:\n· Automatically maps remote physical controllers to up to 4 virtual Xbox 360 gamepads\n· Forwards rumble feedback back to the controller with no extra setup",
                    ),
                    c.text2,
                    tr("如无需要，可不安装", "Optional if you don't need it"),
                    tr("收起", "Hide"),
                    Some(("GitHub", VIGEMBUS_REPO_URL)),
                );
                if hide {
                    self.gamepad.info_open = false;
                }
                if clicked_repo {
                    open_repo = true;
                }
            });
            reveal(ui, Id::new("gp-err"), failed && self.gamepad.err_open, 0.0, |ui| {
                let msg = if fail_err.is_empty() {
                    tr("安装未完成，请检查网络连接或重试", "Install did not complete; check your connection and try again")
                } else {
                    fail_err
                };
                if set_band(ui, msg, c.danger, "", tr("收起", "Hide")) {
                    self.gamepad.err_open = false;
                }
            });

            if !installed {
                return;
            }

            reveal(ui, Id::new("gp-drawer"), self.gamepad.expanded, 0.0, |ui| {
                drawer_section(ui, Margin { left: 48, right: 16, top: 10, bottom: 10 }, |ui| {
                    ui.label(
                        RichText::new(tr(
                            "支持最多 4 个虚拟 Xbox 360 手柄与震动反馈。远程连接时检测到控制端手柄会自动启用，无需额外设置。",
                            "Supports up to 4 virtual Xbox 360 controllers with rumble feedback. Activates automatically when a remote gamepad is connected.",
                        ))
                        .font(font(12.5))
                        .color(c.text2),
                    );
                });
                drawer_bar(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if Btn::new(tr("卸载", "Uninstall"))
                        .look(Look::Danger)
                        .icon(ic::DEL)
                        .enabled(!busy)
                        .height(28.0)
                        .show(ui)
                        .clicked()
                    {
                        self.b.gamepad_driver(false, snap.service);
                    }
                    ui.add_space(4.0);
                    if set_head_link(ui, "GitHub", VIGEMBUS_REPO_URL).clicked() {
                        open_repo = true;
                    }
                });
            });
        });

        if open_repo && let Err(e) = crate::doctor::open_shell_target(VIGEMBUS_REPO_URL) {
            self.toast(Tone::Warn, format!("{e:#}"));
        }
    }

    #[cfg(windows)]
    fn auto_unlock_plugin_card(&mut self, ui: &mut egui::Ui, snap: &Snap) {
        if !self.auto_unlock.loaded {
            self.auto_unlock.meta = crate::unlock_vault::list_meta();
            self.auto_unlock.loaded = true;
        }
        let mut toast_msg: Option<(Tone, String)> = None;

        group(ui, |ui| {
            let c = pal();
            let saved_n = self.auto_unlock.meta.len();
            let summary = if saved_n > 0 {
                if is_en() {
                    format!("{saved_n} saved device credential(s)")
                } else {
                    format!("已保存 {saved_n} 台设备解锁凭据")
                }
            } else {
                tr("连入已锁屏的 Windows 电脑时自动解锁（凭据仅本地加密存储）", "Auto-unlock locked Windows PCs on connect (credentials encrypted locally)").to_string()
            };

            let mut line = Item::new(Lead::Icon(ic::LOCK), tr("自动解锁", "Auto-Unlock"))
                .desc(&summary)
                .first(true)
                .right_width(140.0)
                .title_info(self.auto_unlock.info_open, tr("自动解锁说明", "About auto-unlock"));
            if saved_n > 0 {
                line = line.title_badge(tr("已配置", "Ready"), c.green_tint, c.green);
            } else {
                line = line.title_badge(tr("未启用", "Off"), c.fill, c.text2);
            }

            let info = line.show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if expand_pill_btn(ui, self.auto_unlock.expanded).clicked() {
                    self.auto_unlock.expanded = !self.auto_unlock.expanded;
                }
            });
            if info.is_some_and(|r| r.clicked()) {
                self.auto_unlock.info_open = !self.auto_unlock.info_open;
            }

            reveal(ui, Id::new("unlock-help"), self.auto_unlock.info_open, 0.0, |ui| {
                if set_band(
                    ui,
                    tr(
                        "· 凭据使用 Windows DPAPI 仅加密保存在当前控制端本机，绝不上传或写入被控端硬盘\n· 支持 Windows Hello PIN、Microsoft 账号密码与本地密码，连入锁屏桌面时自动解锁\n· 被控端需安装后台服务，且仅对「我的设备」免确认连接生效",
                        "· Credentials are encrypted locally with Windows DPAPI on the controller only — never synced or stored on the host\n· Supports Windows Hello PIN, Microsoft account, and local passwords\n· Host requires background service and \"My Devices\" auto-accept",
                    ),
                    c.text2,
                    tr("单次锁屏最多自动尝试 1 次，防止触发账号锁定", "Max 1 auto-attempt per lock cycle to prevent lockout"),
                    tr("收起", "Hide"),
                ) {
                    self.auto_unlock.info_open = false;
                }
            });

            reveal(ui, Id::new("unlock-drawer"), self.auto_unlock.expanded, 0.0, |ui| {
                let win_devs: Vec<_> = snap
                    .devs
                    .iter()
                    .filter(|d| d.listed && !d.phone && d.platform == rc_proto::proto::PLATFORM_WINDOWS)
                    .collect();
                drawer_section(ui, Margin { left: 48, right: 14, top: 8, bottom: 10 }, |ui| {
                        ui.label(
                            RichText::new(tr("已保存的 Windows 设备凭据（默认连入自动解锁）", "Saved Windows Device Credentials (auto-unlock on connect)"))
                                .font(font(12.0))
                                .color(c.text2),
                        );
                        ui.add_space(6.0);
                        if win_devs.is_empty() {
                            ui.label(
                                RichText::new(tr("暂无已配对的 Windows 设备", "No paired Windows devices yet"))
                                    .font(font(12.5))
                                    .color(c.text3),
                            );
                        } else {
                            for dev in win_devs {
                                let dev_id = dev.id.to_string();
                                let meta = self.auto_unlock.meta.get(&dev_id).cloned();
                                let is_editing = self.auto_unlock.editing_id.as_deref() == Some(dev_id.as_str());
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    ui.label(RichText::new(&dev.name).font(font(13.0)).color(c.text));
                                    let (tag_txt, tag_bg, tag_fg) = if let Some(m) = &meta {
                                        let kind = if m.is_pin { "PIN" } else { tr("密码", "Password") };
                                        let mode = if m.auto { tr("自动", "Auto") } else { tr("手动", "Manual") };
                                        (format!("{kind} · {mode}"), c.green_tint, c.green)
                                    } else {
                                        (tr("未设置", "Not set").to_owned(), c.fill, c.text2)
                                    };
                                    Frame::NONE
                                        .fill(tag_bg)
                                        .corner_radius(6.0)
                                        .inner_margin(Margin::symmetric(6, 2))
                                        .show(ui, |ui| {
                                            ui.label(RichText::new(tag_txt).font(font(11.0)).color(tag_fg));
                                        });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        if meta.is_some() {
                                            if Btn::new(tr("清除", "Clear")).look(Look::Danger).height(26.0).show(ui).clicked() {
                                                match crate::unlock_vault::remove(&dev_id) {
                                                    Ok(()) => {
                                                        self.auto_unlock.meta = crate::unlock_vault::list_meta();
                                                        if is_editing {
                                                            crate::unlock_vault::wipe_string(&mut self.auto_unlock.secret);
                                                            self.auto_unlock.editing_id = None;
                                                        }
                                                        toast_msg = Some((Tone::Info, tr("已清除解锁凭据", "Unlock credential cleared").into()));
                                                    }
                                                    Err(e) => toast_msg = Some((Tone::Err, format!("{e:#}"))),
                                                }
                                            }
                                        }
                                        let edit_lbl = if is_editing {
                                            tr("取消", "Cancel")
                                        } else if meta.is_some() {
                                            tr("修改", "Edit")
                                        } else {
                                            tr("设置凭据", "Set Credential")
                                        };
                                        if Btn::new(edit_lbl).height(26.0).show(ui).clicked() {
                                            crate::unlock_vault::wipe_string(&mut self.auto_unlock.secret);
                                            if is_editing {
                                                self.auto_unlock.editing_id = None;
                                            } else {
                                                self.auto_unlock.editing_id = Some(dev_id.clone());
                                                self.auto_unlock.is_pin = meta.as_ref().map_or(true, |m| m.is_pin);
                                                self.auto_unlock.auto = meta.as_ref().map_or(true, |m| m.auto);
                                            }
                                        }
                                        if let Some(m) = &meta {
                                            let mut auto_v = m.auto;
                                            if switch(ui, &mut auto_v, true, tr("连入自动解锁", "Auto-unlock on connect")).changed() {
                                                if let Err(e) = crate::unlock_vault::set_auto(&dev_id, auto_v) {
                                                    toast_msg = Some((Tone::Err, format!("{e:#}")));
                                                } else {
                                                    self.auto_unlock.meta = crate::unlock_vault::list_meta();
                                                }
                                            }
                                            ui.label(RichText::new(tr("连入自动", "Auto")).font(font(12.0)).color(c.text2));
                                        }
                                    });
                                });
                                if is_editing {
                                    ui.add_space(6.0);
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        if Btn::new("PIN")
                                            .look(if self.auto_unlock.is_pin { Look::Primary } else { Look::Normal })
                                            .height(26.0)
                                            .show(ui)
                                            .clicked()
                                        {
                                            self.auto_unlock.is_pin = true;
                                        }
                                        if Btn::new(tr("密码", "Password"))
                                            .look(if !self.auto_unlock.is_pin { Look::Primary } else { Look::Normal })
                                            .height(26.0)
                                            .show(ui)
                                            .clicked()
                                        {
                                            self.auto_unlock.is_pin = false;
                                        }
                                        let edit = TextEdit::singleline(&mut self.auto_unlock.secret)
                                            .password(true)
                                            .hint_text(if self.auto_unlock.is_pin {
                                                tr("输入 Windows Hello PIN", "Enter Windows Hello PIN")
                                            } else {
                                                tr("输入 Windows 登录密码", "Enter Windows password")
                                            })
                                            .desired_width(180.0);
                                        ui.add(edit);
                                        ui.checkbox(&mut self.auto_unlock.auto, tr("连入自动", "Auto"));
                                        let can_save = !self.auto_unlock.secret.is_empty();
                                        if Btn::new(tr("保存", "Save"))
                                            .look(Look::Primary)
                                            .enabled(can_save)
                                            .height(26.0)
                                            .show(ui)
                                            .clicked()
                                        {
                                            let res = crate::unlock_vault::save(
                                                &dev_id,
                                                &self.auto_unlock.secret,
                                                self.auto_unlock.is_pin,
                                                self.auto_unlock.auto,
                                            );
                                            crate::unlock_vault::wipe_string(&mut self.auto_unlock.secret);
                                            match res {
                                                Ok(()) => {
                                                    self.auto_unlock.editing_id = None;
                                                    self.auto_unlock.meta = crate::unlock_vault::list_meta();
                                                    toast_msg = Some((Tone::Ok, tr("已加密保存解锁凭据", "Unlock credential saved securely").into()));
                                                }
                                                Err(e) => toast_msg = Some((Tone::Err, format!("{e:#}"))),
                                            }
                                        }
                                    });
                                }
                                ui.add_space(6.0);
                            }
                        }
                    });
            });
        });

        if let Some((tone, msg)) = toast_msg {
            self.toast(tone, msg);
        }
    }

    /// AI 集成插件卡片：双入口（一键安装到本机目录 + 导出/复制 SKILL.md）。
    fn ai_skill_plugin_card(&mut self, ui: &mut egui::Ui) {
        use crate::term::{SkillState, SkillTarget};
        enum SkillAct {
            InstallAll,
            UpdateInstalled,
            InstallTarget(SkillTarget),
            UninstallTarget(SkillTarget),
            ExportFile,
            CopyText,
        }
        let mut skill_act = None;
        let states = self.skill_states;
        let agg = states.aggregate();
        let skill_desc = match agg {
            SkillState::NotInstalled => tr(
                "为 AI 编程工具安装或导出远程控制 Skill，支持通过终端操作设备",
                "Install or export the remote-control Skill for AI coding agents",
            ),
            SkillState::Installed => match (states.claude, states.agents) {
                (SkillState::Installed, SkillState::Installed) => tr(
                    "已安装至 Claude Code 与 Codex / 通用 Agent",
                    "Installed for Claude Code & Codex / Agents",
                ),
                (SkillState::Installed, _) => tr(
                    "已安装至 Claude Code (~/.claude/skills)",
                    "Installed for Claude Code (~/.claude/skills)",
                ),
                _ => tr(
                    "已安装至 Codex / 通用 Agent (~/.agents/skills)",
                    "Installed for Codex / Agents (~/.agents/skills)",
                ),
            },
            SkillState::Outdated => tr(
                "当前程序路径或版本已变更，建议更新",
                "Executable path or version changed — update recommended",
            ),
        };
        let exporting = self.skill_export_picker.is_some();

        group(ui, |ui| {
            let c = pal();
            let mut item = Item::new(Lead::Icon(ic::BOT), tr("AI 集成", "AI Integration"))
                .desc(skill_desc)
                .first(true)
                .right_width(184.0);
            if let Some((bt, bg, fg)) = skill_badge(agg, &c) {
                item = item.title_badge(bt, bg, fg);
            }
            item.show(ui, |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                // right_to_left: 最右侧放主操作按钮，左侧放展开胶囊。
                match agg {
                    SkillState::NotInstalled => {
                        if Btn::new(tr("安装", "Install")).look(Look::Primary).height(30.0).show(ui).clicked() {
                            skill_act = Some(SkillAct::InstallAll);
                        }
                    }
                    SkillState::Outdated => {
                        if Btn::new(tr("更新", "Update")).look(Look::Primary).height(30.0).show(ui).clicked() {
                            skill_act = Some(SkillAct::UpdateInstalled);
                        }
                    }
                    SkillState::Installed => {}
                }
                if expand_pill_btn(ui, self.ai_skill_expanded).clicked() {
                    self.ai_skill_expanded = !self.ai_skill_expanded;
                }
            });

            reveal(ui, Id::new("ai-skill-drawer"), self.ai_skill_expanded, 0.0, |ui| {
                let targets = [
                    (
                        SkillTarget::Claude,
                        ic::TERM,
                        "Claude Code",
                        "~/.claude/skills/remote-control/SKILL.md",
                    ),
                    (
                        SkillTarget::Agents,
                        ic::BOT,
                        tr("Codex / 通用 Agent", "Codex / General Agents"),
                        "~/.agents/skills/remote-control/SKILL.md",
                    ),
                ];
                for (target, icon, title, path_hint) in targets {
                    let st = states.get(target);
                    let mut row = Item::new(Lead::Icon(icon), title)
                        .sub()
                        .desc(path_hint)
                        .right_width(148.0);
                    if let Some((bt, bg, fg)) = skill_badge(st, &c) {
                        row = row.title_badge(bt, bg, fg);
                    }
                    row.show(ui, |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        match st {
                            SkillState::NotInstalled => {
                                if Btn::new(tr("安装", "Install")).look(Look::Primary).height(28.0).show(ui).clicked() {
                                    skill_act = Some(SkillAct::InstallTarget(target));
                                }
                            }
                            SkillState::Installed => {
                                if Btn::new(tr("卸载", "Uninstall")).look(Look::Ghost).height(28.0).show(ui).clicked() {
                                    skill_act = Some(SkillAct::UninstallTarget(target));
                                }
                            }
                            SkillState::Outdated => {
                                if Btn::new(tr("更新", "Update")).look(Look::Primary).height(28.0).show(ui).clicked() {
                                    skill_act = Some(SkillAct::InstallTarget(target));
                                }
                                if Btn::new(tr("卸载", "Uninstall")).look(Look::Ghost).height(28.0).show(ui).clicked() {
                                    skill_act = Some(SkillAct::UninstallTarget(target));
                                }
                            }
                        }
                    });
                }

                // 底部手动导出栏：导出 SKILL.md 文件 / 复制内容到剪贴板。
                drawer_bar(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if Btn::new(tr("导出 SKILL.md", "Export SKILL.md"))
                        .icon(ic::FILE)
                        .enabled(!exporting)
                        .height(28.0)
                        .show(ui)
                        .clicked()
                    {
                        skill_act = Some(SkillAct::ExportFile);
                    }
                    if Btn::new(tr("复制内容", "Copy"))
                        .look(Look::Ghost)
                        .icon(ic::COPY)
                        .height(28.0)
                        .show(ui)
                        .clicked()
                    {
                        skill_act = Some(SkillAct::CopyText);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(tr("手动导入其他 AI 工具", "Manual import for other AI tools"))
                                .size(11.5)
                                .color(c.text3),
                        );
                    });
                });
            });
        });

        let Some(act) = skill_act else { return };
        let err_toast = |action_zh: &str, action_en: &str, e: anyhow::Error| {
            if is_en() {
                format!("{action_en} failed: {e:#}")
            } else {
                format!("{action_zh}失败：{e:#}")
            }
        };
        if matches!(act, SkillAct::CopyText) {
            match crate::term::render_skill() {
                Ok(text) => {
                    ui.ctx().copy_text(text);
                    self.toast(Tone::Ok, tr("已复制 SKILL.md 内容", "Copied SKILL.md content"));
                }
                Err(e) => self.toast(Tone::Err, err_toast("复制", "Copy", e)),
            }
            return;
        }
        if super::backend::PREVIEW {
            self.b.preview_only();
            return;
        }
        match act {
            SkillAct::InstallAll | SkillAct::InstallTarget(_) => {
                let res = match act {
                    SkillAct::InstallAll => crate::term::install_skill(),
                    SkillAct::InstallTarget(t) => crate::term::install_skill_target(t).map(str::to_owned),
                    _ => unreachable!(),
                };
                match res {
                    Ok(where_) => {
                        let msg = if is_en() {
                            format!("Installed to {where_}; takes effect in new AI chats")
                        } else {
                            format!("已安装至 {where_}，将在新建 AI 对话中生效")
                        };
                        self.toast(Tone::Ok, msg);
                    }
                    Err(e) => self.toast(Tone::Err, err_toast("安装", "Install", e)),
                }
            }
            SkillAct::UpdateInstalled => match crate::term::update_installed_skills() {
                Ok(where_) if where_.is_empty() => {
                    self.toast(Tone::Ok, tr("无需更新，已刷新状态", "Already up to date; status refreshed"));
                }
                Ok(_) => self.toast(Tone::Ok, tr("已更新 AI Skills", "Updated AI Skills")),
                Err(e) => self.toast(Tone::Err, err_toast("更新", "Update", e)),
            },
            SkillAct::UninstallTarget(target) => match crate::term::uninstall_skill_target(target) {
                Ok(()) => {
                    let msg = if is_en() {
                        format!("Removed from {}", target.display_path())
                    } else {
                        format!("已从 {} 卸载", target.display_path())
                    };
                    self.toast(Tone::Ok, msg);
                }
                Err(e) => self.toast(Tone::Err, err_toast("卸载", "Uninstall", e)),
            },
            SkillAct::ExportFile => match crate::term::render_skill() {
                Ok(text) => {
                    self.skill_export_picker = Some(super::card_files::start_save_text(ui, "SKILL.md", text));
                }
                Err(e) => self.toast(Tone::Err, err_toast("导出", "Export", e)),
            },
            SkillAct::CopyText => unreachable!(),
        }
        self.skill_states = crate::term::skill_states();
    }
}
