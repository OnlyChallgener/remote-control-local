use super::*;
use rc_proto::proto::{PLATFORM_LINUX, PLATFORM_MACOS, PLATFORM_WINDOWS};

pub(super) enum RemoteUpdateReply<'a> {
    Updating(&'a str, &'a str),
    UpToDate(&'a str),
    Unknown,
}

pub(super) fn remote_update_reply(body: &str) -> RemoteUpdateReply<'_> {
    let mut fields = body.trim().split('\t');
    let (kind, version, attempt) = (fields.next(), fields.next().unwrap_or("").trim(), fields.next());
    if version.is_empty() || fields.next().is_some() {
        return RemoteUpdateReply::Unknown;
    }
    match (kind, attempt) {
        (Some("updating"), Some(id)) if id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()) => {
            RemoteUpdateReply::Updating(version, id)
        }
        (Some("up_to_date"), None) => RemoteUpdateReply::UpToDate(version),
        _ => RemoteUpdateReply::Unknown,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum RemoteVerifyOutcome {
    Updated,
    LobbyPending,
    Failed { running: Option<String>, reason: String },
    Unconfirmed { running: Option<String> },
}

pub(super) fn parse_config_field<'a>(config: &'a str, key: &str) -> Option<&'a str> {
    config.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim())
    })
}

pub(super) fn inspect_remote_update_config(config: &str, target: &str, attempt: &str) -> RemoteVerifyOutcome {
    let target = target.trim().trim_start_matches('v');
    let running = parse_config_field(config, "version")
        .map(|v| v.trim_start_matches('v').to_string())
        .filter(|v| !v.is_empty());
    let upd_target = parse_config_field(config, "update_target").map(|v| v.trim_start_matches('v'));
    if upd_target == Some(target) && parse_config_field(config, "update_attempt") == Some(attempt) {
        match parse_config_field(config, "update_status") {
            Some("ok") if running.as_deref() == Some(target) => return RemoteVerifyOutcome::Updated,
            Some("lobby_pending") if running.as_deref() == Some(target) && parse_config_field(config, "service") == Some("1") => {
                return RemoteVerifyOutcome::LobbyPending;
            }
            Some("rolled_back" | "failed") => {
                let reason = parse_config_field(config, "update_error").unwrap_or("").to_string();
                return RemoteVerifyOutcome::Failed { running, reason };
            }
            _ => {}
        }
    }
    RemoteVerifyOutcome::Unconfirmed { running }
}

fn verify_remote_version(backend: &Backend, id: EndpointId, version: &str, attempt: &str) -> RemoteVerifyOutcome {
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut last_running = None;
    while Instant::now() < deadline {
        if let Ok(config) = backend.request(&format!("admin-get-config\t{id}")) {
            match inspect_remote_update_config(&config, version, attempt) {
                RemoteVerifyOutcome::Unconfirmed { running } => last_running = running.or(last_running),
                done => return done,
            }
        }
        std::thread::sleep(Duration::from_secs(3).min(deadline.saturating_duration_since(Instant::now())));
    }
    RemoteVerifyOutcome::Unconfirmed { running: last_running }
}

// The lobby only observes the worker's lifetime. One job owns both preflight
// and verification, so a second click cannot start another three workers.
pub(super) struct RemoteUpdateJob {
    pub(super) targets: Vec<EndpointId>,
    ctx: egui::Context,
}

impl RemoteUpdateJob {
    fn try_start(current: &mut std::sync::Weak<Self>, ctx: &egui::Context, targets: Vec<EndpointId>) -> Option<Arc<Self>> {
        if targets.is_empty() || current.upgrade().is_some() { return None; }
        let job = Arc::new(Self { targets, ctx: ctx.clone() });
        *current = Arc::downgrade(&job);
        Some(job)
    }
}

impl Drop for RemoteUpdateJob {
    fn drop(&mut self) {
        self.ctx.request_repaint();
    }
}

#[cfg(test)]
#[test]
fn remote_update_slots_are_shared_until_the_worker_exits() {
    let ctx = egui::Context::default();
    let mut current = std::sync::Weak::new();
    let ids: Vec<_> = (1..=4).map(|n| iroh::SecretKey::from_bytes(&[n; 32]).public()).collect();
    let batch = RemoteUpdateJob::try_start(&mut current, &ctx, ids.clone()).unwrap();
    assert!(RemoteUpdateJob::try_start(&mut current, &ctx, ids.clone()).is_none());
    assert!(RemoteUpdateJob::try_start(&mut current, &ctx, vec![ids[0]]).is_none());
    drop(batch);
    let single = RemoteUpdateJob::try_start(&mut current, &ctx, vec![ids[0]]).unwrap();
    assert!(RemoteUpdateJob::try_start(&mut current, &ctx, ids.clone()).is_none());
    drop(single);
    assert!(RemoteUpdateJob::try_start(&mut current, &ctx, ids).is_some());
}

// A worker owns one entire attempt through receipt verification. Never hold
// the queue across an IPC call or wait for a slow machine before refilling it.
fn run_update_batch(targets: &[EndpointId], update: impl Fn(EndpointId) + Sync) {
    let workers = targets.len().min(3);
    let queue = Mutex::new(targets.iter().copied());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| loop {
                let next = queue.lock().unwrap().next();
                let Some(id) = next else { break };
                update(id);
            });
        }
    });
}

#[cfg(test)]
#[test]
fn batch_visits_every_target_once_on_at_most_three_workers() {
    let mut ids: Vec<_> = (1..=11).map(|n| iroh::SecretKey::from_bytes(&[n; 32]).public()).collect();
    let seen = std::sync::Mutex::new((Vec::new(), std::collections::HashSet::new()));
    run_update_batch(&ids, |id| {
        let mut seen = seen.lock().unwrap();
        seen.0.push(id);
        seen.1.insert(std::thread::current().id());
    });
    let (mut actual, workers) = seen.into_inner().unwrap();
    actual.sort();
    ids.sort();
    assert_eq!(actual, ids);
    assert!(workers.len() <= 3);
}

#[cfg(test)]
#[test]
pub(super) fn remote_update_requires_matching_receipt_and_running_version() {
    let attempt = "ff34ff34ff34ff34ff34ff34ff34ff34";
    assert!(matches!(remote_update_reply("updating\t1.2.9"), RemoteUpdateReply::Unknown));
    assert!(matches!(remote_update_reply(&format!("updating\t1.2.9\t{attempt}")), RemoteUpdateReply::Updating("1.2.9", id) if id == attempt));
    assert!(matches!(remote_update_reply("up_to_date\t1.2.9"), RemoteUpdateReply::UpToDate("1.2.9")));
    assert!(matches!(remote_update_reply("unknown\tclosed"), RemoteUpdateReply::Unknown));
    let cfg = |running: &str, id: &str, status: &str| {
        format!("version={running}\nupdate_target=1.2.9\nupdate_attempt={id}\nupdate_status={status}\n")
    };
    for response in ["version=1.2.9\n".into(), cfg("1.2.9", "prior", "ok"), cfg("1.2.8", "prior", "rolled_back"), cfg("1.2.8", attempt, "ok")] {
        assert!(matches!(inspect_remote_update_config(&response, "v1.2.9", attempt), RemoteVerifyOutcome::Unconfirmed { .. }));
    }
    assert_eq!(inspect_remote_update_config(&cfg("1.2.9", attempt, "ok"), "1.2.9", attempt), RemoteVerifyOutcome::Updated);
    let pending = format!("service=1\n{}", cfg("1.2.9", attempt, "lobby_pending"));
    assert_eq!(inspect_remote_update_config(&pending, "1.2.9", attempt), RemoteVerifyOutcome::LobbyPending);
    for invalid in [pending.replace("service=1", "service=0"), pending.replace(attempt, "old"), pending.replace("version=1.2.9", "version=1.2.8")] {
        assert!(matches!(inspect_remote_update_config(&invalid, "1.2.9", attempt), RemoteVerifyOutcome::Unconfirmed { .. }));
    }
    assert!(matches!(inspect_remote_update_config(&cfg("1.2.8", attempt, "rolled_back"), "1.2.9", attempt), RemoteVerifyOutcome::Failed { .. }));
}


pub(super) struct RemoteConfigModal {
    pub(super) id: EndpointId,
    pub(super) name: String,
    pub(super) loading: bool,
    pub(super) saving: bool,
    pub(super) error: Option<String>,
    platform: u8,
    version: String,
    service: Option<bool>,
    relay_count: usize,
    // None means the target doesn't advertise this switch; it must not be displayed or saved.
    public_relays: Option<bool>,
    lan_visible: Option<bool>,
    boot_online: Option<bool>,
    lock_control: Option<bool>,
    stay_awake: Option<bool>,
    host_only: Option<bool>,
    sync_local_relays: Option<bool>,
}

impl RemoteConfigModal {
    fn new(id: EndpointId, name: String, platform: u8) -> Self {
        Self {
            id, name, platform, loading: true, saving: false, error: None,
            version: String::new(), service: None, relay_count: 0,
            public_relays: None, lan_visible: None, boot_online: None, lock_control: None,
            stay_awake: None, host_only: None, sync_local_relays: None,
        }
    }

    pub(super) fn load_config(&mut self, text: &str) {
        self.platform = parse_config_field(text, "platform").and_then(|v| v.parse().ok()).unwrap_or(self.platform);
        self.version = parse_config_field(text, "version").unwrap_or_default().to_owned();
        self.relay_count = text.lines().filter(|line| {
            line.split_once('=').is_some_and(|(k, v)| k.trim() == "relay" && !v.trim().is_empty())
        }).count();
        let flag = |key| match parse_config_field(text, key) {
            Some("1") => Some(true),
            Some("0") => Some(false),
            _ => None,
        };
        let win_mac = matches!(self.platform, PLATFORM_WINDOWS | PLATFORM_MACOS);
        self.service = if self.platform == PLATFORM_WINDOWS { flag("service") } else { None };
        self.public_relays = flag("public_relays");
        self.lan_visible = flag("lan_visible");
        self.boot_online = if win_mac { flag("boot_online") } else { None };
        self.lock_control = if win_mac { flag("lock_control") } else { None };
        self.stay_awake = if win_mac { flag("stay_awake") } else { None };
        self.host_only = flag("host_only");
        self.sync_local_relays = flag("relay_primary").map(|_| false);
    }

    fn platform_label(&self) -> &'static str {
        match self.platform {
            PLATFORM_WINDOWS => match self.service {
                Some(true) => tr("Windows · 后台服务运行中", "Windows · Service running"),
                Some(false) => tr("Windows · 普通模式", "Windows · User mode"),
                None => "Windows",
            },
            PLATFORM_MACOS => "macOS",
            PLATFORM_LINUX => "Linux",
            _ => "PC",
        }
    }

    fn save_payload(&self, snap: &Snap) -> String {
        let mut lines = Vec::new();
        for (key, value) in [
            ("public_relays", self.public_relays), ("lan_visible", self.lan_visible),
            ("boot_online", self.boot_online), ("lock_control", self.lock_control),
            ("stay_awake", self.stay_awake), ("host_only", self.host_only),
        ] {
            if let Some(value) = value {
                lines.push(format!("{key}={}", value as u8));
            }
        }
        if self.sync_local_relays == Some(true) {
            append_relay_config(&mut lines, snap);
        }
        lines.join("\\n")
    }
}

fn append_relay_config(lines: &mut Vec<String>, snap: &Snap) {
    lines.push("clear_relays=1".into());
    lines.push(format!("relay_primary={}", snap.relay_primary as u8));
    for r in &snap.relays {
        if !r.url.is_empty() {
            lines.push(format!("relay={}", r.url));
        }
    }
}

#[cfg(test)]
mod config_tests {
    use super::*;

    fn modal(platform: u8, text: &str) -> RemoteConfigModal {
        let mut m = RemoteConfigModal::new(iroh::SecretKey::generate().public(), "PC".into(), platform);
        m.load_config(text);
        m
    }

    #[test]
    fn desktop_and_headless_only_save_advertised_switches() {
        let common = "public_relays=1\nlan_visible=0";
        let desktop = "boot_online=0\nlock_control=1\nstay_awake=0\nhost_only=1";
        let snap = Snap::default();
        for platform in [PLATFORM_WINDOWS, PLATFORM_MACOS, PLATFORM_LINUX] {
            let base = format!("platform={platform}\n{common}\nservice=1\nrelay_primary=0");
            let m = modal(PLATFORM_WINDOWS, &format!("{base}\n{desktop}"));
            assert_eq!(m.platform, platform);
            assert_eq!(m.service, (platform == PLATFORM_WINDOWS).then_some(true));
            assert_eq!(m.sync_local_relays, Some(false));
            let expected = if platform == PLATFORM_LINUX {
                assert_eq!(m.platform_label(), "Linux");
                format!("{common}\nhost_only=1")
            } else {
                if platform == PLATFORM_MACOS { assert_eq!(m.platform_label(), "macOS"); }
                format!("{common}\n{desktop}")
            };
            assert_eq!(m.save_payload(&snap), expected.replace('\n', "\\n"));
            let headless = modal(platform, &base);
            assert_eq!(headless.save_payload(&snap), common.replace('\n', "\\n"));
        }
    }

    #[test]
    fn missing_switches_are_not_enabled_by_the_platform_hint() {
        let m = modal(PLATFORM_MACOS, "boot_online=1\nstay_awake=bad\nservice=0");
        assert_eq!(m.platform_label(), "macOS");
        assert_eq!(m.save_payload(&Snap::default()), "boot_online=1");
        assert_eq!(m.sync_local_relays, None);
    }

    #[test]
    fn deploy_and_sync_preserve_configured_primary_during_probe_or_failure() {
        let mut m = modal(PLATFORM_WINDOWS, "service=0\nrelay_primary=0");
        assert_eq!(m.service, Some(false));
        m.sync_local_relays = Some(true);
        for (state, primary) in [("wait", true), ("fail", true), ("home", false)] {
            let mut snap = Snap { relay_primary: primary, ..Snap::default() };
            snap.relays.push(backend::Relay {
                url: "https://a.test/".into(), state: state.into(), via: String::new(), rtt_ms: None,
            });
            let cfg = DeployExportOpts::default().build_deploy_config(&snap, String::new());
            assert_eq!(cfg.relay_primary, Some(primary));
            assert_eq!(m.save_payload(&snap), format!("clear_relays=1\\nrelay_primary={}\\nrelay=https://a.test/", primary as u8));
        }
    }
}

pub(super) enum RemoteAdminEvent {
    ConfigLoaded { id: EndpointId, generation: u64, result: Result<String, String> },
    ConfigSaved { id: EndpointId, generation: u64, result: Result<String, String> },
    Toast { tone: Tone, text: String },
}

impl RemoteAdminEvent {
    pub(super) fn is_current(&self, open_generation: u64) -> bool {
        match self {
            Self::ConfigLoaded { generation, .. } | Self::ConfigSaved { generation, .. } => *generation == open_generation,
            Self::Toast { .. } => true,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct DeployExportOpts {
    pub(super) host_only: bool,
    pub(super) install_service: bool,
    pub(super) open_lobby: bool,
}

impl Default for DeployExportOpts {
    fn default() -> Self {
        Self { host_only: false, install_service: true, open_lobby: false }
    }
}


impl DeployExportOpts {
    pub(super) fn build_deploy_config(&self, snap: &Snap, allow_entry: String) -> crate::deploy::DeployConfig {
        let mut relays = Vec::new();
        for r in &snap.relays {
            if !r.url.is_empty() {
                relays.push(r.url.clone());
            }
        }
        crate::deploy::DeployConfig {
            name: None,
            allow: if allow_entry.is_empty() { Vec::new() } else { vec![allow_entry] },
            relays,
            relay_primary: (!snap.relays.is_empty()).then_some(snap.relay_primary),
            public_relays: Some(snap.public),
            lan_visible: Some(snap.lan),
            boot_online: Some(true),
            lock_control: Some(snap.lock),
            stay_awake: Some(snap.awake),
            host_only: Some(self.host_only),
            ai_admin: None,
            install_service: self.install_service,
            open_lobby: self.open_lobby,
        }
    }
}

impl App {

    pub(super) fn push_admin_event(events: &Arc<Mutex<Vec<RemoteAdminEvent>>>, ctx: &egui::Context, ev: RemoteAdminEvent) {
        if let Ok(mut q) = events.lock() {
            q.push(ev);
        }
        ctx.request_repaint();
    }

    pub(super) fn trigger_remote_update(&mut self, ctx: &egui::Context, id: EndpointId, name: String) {
        if super::backend::PREVIEW {
            self.b.preview_only();
            return;
        }
        let Some(job) = RemoteUpdateJob::try_start(&mut self.remote_update, ctx, vec![id]) else { return };
        let msg = if is_en() {
            format!("Requesting update on \"{name}\"…")
        } else {
            format!("正在通知「{name}」检查并更新…")
        };
        self.toast(Tone::Info, msg);
        let b = self.b.clone();
        let events = self.admin_events.clone();
        let worker = std::thread::Builder::new().name("remote-update".into()).spawn(move || {
            let ctx = &job.ctx;
            let res = b.ensure_controller_current().and_then(|_| b.request(&format!("admin-trigger-update\t{id}")));
            let (tone, text) = match res {
                Ok(body) => match remote_update_reply(&body) {
                    RemoteUpdateReply::Updating(ver, attempt) => {
                        let t = if is_en() {
                            format!("\"{name}\" is updating to v{ver}; checking the running version…")
                        } else {
                            format!("「{name}」正在更新至 v{ver}，等待确认运行版本…")
                        };
                        Self::push_admin_event(&events, ctx, RemoteAdminEvent::Toast { tone: Tone::Info, text: t });
                        match verify_remote_version(&b, id, ver, attempt) {
                            RemoteVerifyOutcome::Updated => (Tone::Ok, if is_en() {
                                format!("\"{name}\" is now running v{ver}")
                            } else {
                                format!("「{name}」已升级至 v{ver}")
                            }),
                            RemoteVerifyOutcome::LobbyPending => (Tone::Warn, if is_en() {
                                format!("\"{name}\" service updated to v{ver}; lobby restart not confirmed")
                            } else {
                                format!("「{name}」后台服务已升级至 v{ver}，大厅重启未确认")
                            }),
                            RemoteVerifyOutcome::Failed { running, reason } => {
                                let detail = if reason.is_empty() {
                                    running.map(|r| format!("v{r}")).unwrap_or_default()
                                } else {
                                    reason
                                };
                                (Tone::Warn, if is_en() {
                                    format!("\"{name}\" update to v{ver} failed ({detail})")
                                } else {
                                    format!("「{name}」升级至 v{ver} 失败（{detail}）")
                                })
                            }
                            RemoteVerifyOutcome::Unconfirmed { running: Some(cur) } => (Tone::Info, if is_en() {
                                format!("Update result for \"{name}\" is unconfirmed (still running v{cur}, target v{ver})")
                            } else {
                                format!("「{name}」升级结果待确认（当前仍运行 v{cur}，目标 v{ver}）")
                            }),
                            _ => (Tone::Info, if is_en() {
                                format!("Update result for \"{name}\" is not confirmed yet (target v{ver})")
                            } else {
                                format!("「{name}」升级结果待确认（目标 v{ver}）")
                            }),
                        }
                    }
                    RemoteUpdateReply::UpToDate(ver) => (Tone::Info, if is_en() {
                        format!("\"{name}\" is already up to date (v{ver})")
                    } else {
                        format!("「{name}」已是最新版本（v{ver}）")
                    }),
                    RemoteUpdateReply::Unknown => (Tone::Info, if is_en() {
                        format!("Update result for \"{name}\" is unknown; check its version when it is online")
                    } else {
                        format!("「{name}」升级结果未确认，请在设备上线后查看版本")
                    }),
                },
                Err(e) => (Tone::Warn, if is_en() {
                    format!("Remote update for \"{name}\" failed: {e:#}")
                } else {
                    format!("「{name}」远程升级失败：{e:#}")
                }),
            };
            Self::push_admin_event(&events, ctx, RemoteAdminEvent::Toast { tone, text });
        });
        if let Err(e) = worker { self.toast(Tone::Warn, e.to_string()); }
    }

    pub(super) fn trigger_batch_remote_update(&mut self, ctx: &egui::Context, targets: Vec<EndpointId>) {
        if super::backend::PREVIEW {
            self.b.preview_only();
            return;
        }
        let Some(job) = RemoteUpdateJob::try_start(&mut self.remote_update, ctx, targets) else { return };
        let count = job.targets.len();
        let msg = if is_en() {
            format!("Triggering remote update on {count} online device(s)…")
        } else {
            format!("正在向 {count} 台在线设备下发更新指令…")
        };
        self.toast(Tone::Info, msg);
        let b = self.b.clone();
        let events = self.admin_events.clone();
        let worker = std::thread::Builder::new().name("remote-update".into()).spawn(move || {
            let ctx = &job.ctx;
            if let Err(e) = b.ensure_controller_current() {
                Self::push_admin_event(&events, ctx, RemoteAdminEvent::Toast { tone: Tone::Warn, text: format!("{e:#}") });
                return;
            }
            let counts = Mutex::new((0usize, 0usize, 0usize, 0usize, 0usize));
            run_update_batch(&job.targets, |id| {
                let outcome = match b.request(&format!("admin-trigger-update\t{id}")) {
                    Ok(body) => match remote_update_reply(&body) {
                        RemoteUpdateReply::Updating(ver, attempt) => Some(verify_remote_version(&b, id, ver, attempt)),
                        RemoteUpdateReply::UpToDate(_) => None,
                        RemoteUpdateReply::Unknown => Some(RemoteVerifyOutcome::Unconfirmed { running: None }),
                    },
                    Err(e) => Some(RemoteVerifyOutcome::Failed { running: None, reason: format!("{e:#}") }),
                };
                if let Some(RemoteVerifyOutcome::Failed { reason, running }) = &outcome {
                    crate::log!("batch update {} failed (running={running:?}): {reason:?}", id.fmt_short());
                }
                let mut totals = counts.lock().unwrap();
                let (updated, up_to_date, pending, unknown, failed) = &mut *totals;
                match outcome {
                    None => *up_to_date += 1,
                    Some(RemoteVerifyOutcome::Updated) => *updated += 1,
                    Some(RemoteVerifyOutcome::Failed { .. }) => *failed += 1,
                    Some(RemoteVerifyOutcome::LobbyPending) => *pending += 1,
                    Some(RemoteVerifyOutcome::Unconfirmed { .. }) => *unknown += 1,
                }
            });
            let (updated, up_to_date, pending, unknown, failed) = counts.into_inner().unwrap();
            let tone = if failed > 0 || pending > 0 { Tone::Warn } else if unknown > 0 { Tone::Info } else { Tone::Ok };
            let text = if is_en() {
                format!("Batch update: {updated} updated, {up_to_date} up to date, {pending} lobby restarts pending, {unknown} unconfirmed, {failed} failed")
            } else {
                format!("批量升级：{updated} 台已升级，{up_to_date} 台已是最新，{pending} 台大厅重启待确认，{unknown} 台未确认，{failed} 台失败")
            };
            Self::push_admin_event(&events, ctx, RemoteAdminEvent::Toast { tone, text });
        });
        if let Err(e) = worker { self.toast(Tone::Warn, e.to_string()); }
    }

    pub(super) fn sync_relays_to_all(&mut self, ctx: &egui::Context, snap: &Snap, targets: Vec<(EndpointId, String)>) {
        if super::backend::PREVIEW {
            self.b.preview_only();
            return;
        }
        let mut lines = vec![format!("public_relays={}", snap.public as u8)];
        append_relay_config(&mut lines, snap);
        let encoded_payload = lines.join("\\n");
        let count = targets.len();
        let msg = if is_en() {
            format!("Syncing relay config to {count} online device(s)…")
        } else {
            format!("正在同步中转配置到 {count} 台在线设备…")
        };
        self.toast(Tone::Info, msg);
        let b = self.b.clone();
        let events = self.admin_events.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut ok = 0usize;
            let mut failed = 0usize;
            for (id, _) in targets {
                match b.request(&format!("admin-set-config\t{id}\t{encoded_payload}")) {
                    Ok(_) => ok += 1,
                    Err(_) => failed += 1,
                }
            }
            let tone = if failed > 0 && ok == 0 { Tone::Warn } else { Tone::Ok };
            let text = if is_en() {
                format!("Relay sync finished: {ok} succeeded, {failed} failed")
            } else {
                format!("中转配置同步完成：{ok} 台成功，{failed} 台失败")
            };
            Self::push_admin_event(&events, &ctx, RemoteAdminEvent::Toast { tone, text });
        });
    }

    pub(super) fn open_remote_config(&mut self, ctx: &egui::Context, id: EndpointId, name: String, platform: u8) {
        if super::backend::PREVIEW {
            self.b.preview_only();
            return;
        }
        self.remote_cfg_generation = self.remote_cfg_generation.wrapping_add(1);
        let generation = self.remote_cfg_generation;
        self.remote_cfg = Some(RemoteConfigModal::new(id, name, platform));
        let b = self.b.clone();
        let events = self.admin_events.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = b.request(&format!("admin-get-config\t{id}")).map_err(|e| format!("{e:#}"));
            Self::push_admin_event(&events, &ctx, RemoteAdminEvent::ConfigLoaded { id, generation, result });
        });
    }

    pub(super) fn remote_config_dialog(&mut self, ctx: &egui::Context, snap: &Snap) {
        if self.remote_cfg.is_none() {
            return;
        }
        let screen = ctx.content_rect();
        let scrim = if theme::light() { rgba(0xe4e5e9, 0.38) } else { rgba(0x020308, 0.48) };
        egui::Area::new(Id::new("remote-cfg-veil"))
            .order(Order::Foreground)
            .fixed_pos(screen.min)
            .fade_in(false)
            .show(ctx, |ui| {
                let (r, _) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(r, 0.0, scrim);
            });

        let width = 440.0f32.min(screen.width() * 0.92);
        let mut close_modal = false;
        let mut do_save = false;
        let mut save_payload: Option<(EndpointId, String)> = None;

        egui::Area::new(Id::new("remote-cfg-dlg"))
            .order(Order::Tooltip)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .fade_in(false)
            .show(ctx, |ui| {
                let bg = ui.painter().add(egui::Shape::Noop);
                let frame = Frame::new().inner_margin(22).show(ui, |ui| {
                    ui.set_width(width - 44.0);
                    let m = self.remote_cfg.as_mut().unwrap();
                    let title = if is_en() {
                        format!("Remote Config · {}", m.name)
                    } else {
                        format!("远程配置 · {}", m.name)
                    };
                    ui.add(egui::Label::new(RichText::new(title).font(bold(16.0)).color(pal().text)).wrap());
                    let meta = if m.loading {
                        tr("正在读取对方配置…", "Loading remote config…").to_string()
                    } else {
                        let ver = if m.version.is_empty() { "?" } else { m.version.as_str() };
                        format!("v{ver} · {} · {} {}", m.platform_label(), m.relay_count, tr("个自建中转", "private relay(s)"))
                    };
                    ui.add(egui::Label::new(RichText::new(meta).size(12.5).color(pal().text2)).wrap());
                    ui.add_space(12.0);

                    if let Some(err) = &m.error {
                        ui.add(egui::Label::new(RichText::new(err).size(12.5).color(pal().danger)).wrap());
                        ui.add_space(10.0);
                    }

                    if !m.loading && m.error.is_none() {
                        let boot_label = if m.platform == PLATFORM_MACOS {
                            tr("登录后自动上线", "Start at Login")
                        } else {
                            tr("开机自启", "Start with Windows")
                        };
                        let rows = [
                            ("rc-pub", tr("公网中转辅助", "Public relay assist"), &mut m.public_relays),
                            ("rc-lan", tr("局域网发现", "LAN discovery"), &mut m.lan_visible),
                            ("rc-boot", boot_label, &mut m.boot_online),
                            ("rc-lock", tr("锁屏状态允许控制", "Control on lock screen"), &mut m.lock_control),
                            ("rc-awake", tr("插电时保持唤醒", "Keep awake on AC power"), &mut m.stay_awake),
                            ("rc-host", tr("仅被控模式（隐藏主控入口）", "Host-only mode"), &mut m.host_only),
                            ("rc-sync", tr("同时把本机中转列表同步过去", "Also sync this PC's relay list"), &mut m.sync_local_relays),
                        ];
                        for (id_tag, label, val) in rows {
                            let Some(val) = val else { continue };
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(label).size(13.0).color(pal().text));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    switch(ui, val, !m.saving, id_tag);
                                });
                            });
                            ui.add_space(6.0);
                        }
                    }

                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.add_space(ui.available_width() - 2.0 * 96.0 - 8.0);
                        if Btn::new(tr("取消", "Cancel")).height(36.0).min_width(96.0).show(ui).clicked() {
                            close_modal = true;
                        }
                        let save_lbl = if m.saving { tr("保存中…", "Saving…") } else { tr("保存配置", "Save") };
                        if Btn::new(save_lbl)
                            .look(Look::Primary)
                            .enabled(!m.loading && !m.saving && m.error.is_none())
                            .height(36.0)
                            .min_width(96.0)
                            .show(ui)
                            .clicked()
                        {
                            do_save = true;
                        }
                    });

                    if do_save {
                        m.saving = true;
                        save_payload = Some((m.id, m.save_payload(snap)));
                    }
                });
                let rect = frame.response.rect;
                let (far, near) = if theme::light() {
                    (
                        chrome_shadow(rect.shrink(24.0).translate(vec2(0.0, 40.0)), 22.0, 200.0, rgba(0x282c36, 0.32)),
                        chrome_shadow(rect.translate(vec2(0.0, 10.0)), 22.0, 60.0, rgba(0x282c36, 0.1)),
                    )
                } else {
                    (
                        chrome_shadow(rect.shrink(20.0).translate(vec2(0.0, 40.0)), 22.0, 200.0, rgba(0x000000, 0.7)),
                        chrome_shadow(rect.translate(vec2(0.0, 12.0)), 22.0, 64.0, rgba(0x000000, 0.35)),
                    )
                };
                let fill = egui::Shape::Rect(egui::epaint::RectShape::new(
                    rect,
                    22.0,
                    pal().pop,
                    Stroke::new(1.0, pal().stroke),
                    StrokeKind::Inside,
                ));
                ui.painter().set(bg, egui::Shape::Vec(vec![far, near, fill, chrome_top_light(rect, 22.0, pal().btn_rim)]));
            });

        if close_modal {
            self.remote_cfg = None;
        } else if let Some((id, payload)) = save_payload {
            let generation = self.remote_cfg_generation;
            let b = self.b.clone();
            let events = self.admin_events.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let result = b.request(&format!("admin-set-config\t{id}\t{payload}")).map_err(|e| format!("{e:#}"));
                Self::push_admin_event(&events, &ctx, RemoteAdminEvent::ConfigSaved { id, generation, result });
            });
        }
    }

}
