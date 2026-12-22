use super::*;
use super::hosting::{self, Access, term_proxy_loop};
use super::pairing::{LOCAL_PLATFORM, fresh_wan_hints};
use super::relay::relays_of;
use super::state::process_alive;

// A tray poll can receive text without making the window "open" for codes.
// A replacement node must receive a fresh poll, even in the same process.
#[cfg(win_mac_desktop)]
struct TextLobby {
    node: std::sync::Weak<Shared>,
    window: String,
    seen: Instant,
}

#[cfg(win_mac_desktop)]
impl TextLobby {
    fn alive(&self) -> bool {
        self.seen.elapsed() < super::state::LOBBY_GONE && process_alive(&self.window)
    }
}

#[cfg(all(test, win_mac_desktop))]
#[test]
fn text_lobby_requires_live_process_and_recent_poll_even_in_tray() {
    let mut poll = TextLobby {
        node: std::sync::Weak::new(), window: format!("{}-0", std::process::id()), seen: Instant::now(),
    };
    assert!(poll.alive());
    poll.seen -= super::state::LOBBY_GONE;
    assert!(!poll.alive());
    poll.seen = Instant::now();
    poll.window = "0-1".into();
    assert!(!poll.alive());
}

#[cfg(win_mac_desktop)]
static TEXT_LOBBY: Mutex<Option<TextLobby>> = Mutex::new(None);

#[cfg(win_mac_desktop)]
pub(super) fn text_lobby_active(sh: &Shared) -> bool {
    TEXT_LOBBY.lock().unwrap().as_ref().is_some_and(|poll| {
        poll.node.upgrade().is_some_and(|n| n.generation.same_channel(&sh.generation)) && poll.alive()
    })
}

#[cfg(test)]
#[test]
fn generation_snapshot_and_combined_proof_use_the_live_node() -> Result<()> {
    let dir = super::handoff_tests::temp_dir("snapshot-generation");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n")?;
    let mut options = super::test_options();
    options.key = dir.join("device.key");
    options.lan = false;
    #[cfg(win_mac_desktop)]
    { options.manage_vdisplays = false; }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let node = rt.block_on(Node::start(options))?;
    rt.block_on(async {
        let wait = node.wait_generation(node.state_generation(), Duration::from_secs(2));
        tokio::pin!(wait);
        tokio::select! {
            biased;
            _ = &mut wait => panic!("unchanged generation returned early"),
            _ = std::future::ready(()) => {}
        }
        node.sh.changed();
        tokio::time::timeout(Duration::from_millis(500), wait).await.unwrap();
    });
    let before = node.state_generation();
    Node::check_local_ipc_version(|req| Ok(node.request(req)))?;
    assert_eq!(node.state_generation(), before, "version queries must not wake lobby polling");
    assert!(node.request("ipc-version\textra").starts_with("err\t"));
    node.sh.changed();
    let snapshot = node.request(&format!("wait-snapshot\t{before}\t{}-1\tfile-text\ttray", std::process::id()));
    assert!(snapshot.lines().any(|s| s == format!("gen\t{}", node.state_generation())));
    assert!(node.sh.st.lock().unwrap().lobby_seen.is_none());
    assert!(node.request("wait-snapshot\tbad").starts_with("err\t"));
    let session = SecretKey::generate().public();
    let before_dial = node.state_generation();
    let reply = node.request(&format!("dial-proof\t{}\t{session}", node.sh.me));
    let (signed, plan) = reply.strip_prefix("ok\t").unwrap().split_once('\t').unwrap();
    assert_eq!(ident::identify(session, signed)?, node.sh.me);
    assert_eq!(plan, node.dial(node.sh.me));
    assert!(node.request("dial-proof\tbad").starts_with("err\t"));
    for q in [
        format!("dial\t{}", node.sh.me),
        format!("dial-live-wan\t{}", node.sh.me),
        format!("dial-live-lan\t{}", node.sh.me),
    ] {
        assert!(node.request(&q).starts_with("ok\t"), "{q} should succeed");
    }
    assert_eq!(node.state_generation(), before_dial, "read-only dial queries must not wake lobby polling");
    assert!(node.request("set-name\ttest-host").starts_with("ok\t"));
    assert_ne!(node.state_generation(), before_dial, "mutating requests must still bump generation");
    {
        let mut st = node.sh.st.lock().unwrap();
        for (input, expected) in [("1.3.5", "1.3.5"), ("a\tb", ""), ("a\rb", ""), ("a\nb", "")] {
            st.peers.entry(session).or_insert_with(Peer::new).version = input.into();
            let mut r = String::new();
            write_row(&mut r, &session, st.store.get(&session), st.peers.get(&session), false, false, input);
            let fields: Vec<_> = r.strip_suffix('\n').unwrap().split('\t').collect();
            assert_eq!(fields.len(), 16);
            assert_eq!((fields[9], fields[13]), (expected, expected));
        }
    }
    rt.block_on(node.stop());
    drop((node, rt));
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

impl Node {
    /// Version of the local node command protocol, independent of the release version.
    pub(crate) const LOCAL_IPC_VERSION: u32 = 1;

    #[cfg(any(test, win_mac_desktop))]
    pub(crate) fn check_local_ipc_version(request: impl FnOnce(&str) -> Result<String>) -> Result<()> {
        let reply = request("ipc-version").context("could not check the running node's local IPC version")?;
        if reply != format!("ok\t{}", Self::LOCAL_IPC_VERSION) {
            // A malformed reply may contain a credential. Do not print it.
            bail!("local IPC version mismatch (expected {}); update and restart the running Remote Control service, lobby, or host", Self::LOCAL_IPC_VERSION);
        }
        Ok(())
    }

    /// One request from the lobby (see the module comment and `lobby`).
    pub fn request(&self, line: &str) -> String {
        let mut f: Vec<&str> = line.split('\t').collect();
        if f[0] == "wait-snapshot" {
            let Some(last) = f.get(1).and_then(|n| n.parse::<u64>().ok()) else {
                return "err\tbad snapshot generation".into();
            };
            let tray = match &f[2..] {
                [] | [_] | [_, "file-text"] => false,
                [_, "file-text", "tray"] => true,
                _ => return "err\tbad wait-snapshot arguments".into(),
            };
            // Record the requesting window now. A long poll returning after a hide/show
            // must not revive an older window or overwrite a newer tray heartbeat.
            #[cfg(win_mac_desktop)]
            if f.get(3) == Some(&"file-text") { self.text_heartbeat(f[2]); }
            if !tray && self.lobby_heartbeat(&mut self.sh.st.lock().unwrap(), f.get(2).copied()) {
                self.sh.changed();
            }
            if self.state_generation() == last {
                let wait_ms = 2500;
                #[cfg(windows)]
                let wait_ms = if !tray && self.sh.files.transfer_sampling() { 500 } else { wait_ms };
                self.sh.rt.block_on(self.wait_generation(last, Duration::from_millis(wait_ms)));
            }
            // Refresh the heartbeat on return without reviving a closed or superseded
            // window so an idle 2.5 s long poll does not consume the LOBBY_GONE budget.
            let window = f.get(2).copied();
            #[cfg(win_mac_desktop)]
            if f.get(3) == Some(&"file-text") {
                if let Some(poll) = TEXT_LOBBY.lock().unwrap().as_mut()
                    && poll.node.upgrade().is_some_and(|n| n.generation.same_channel(&self.sh.generation))
                    && poll.window == f[2]
                {
                    poll.seen = Instant::now();
                }
            }
            if !tray {
                let mut st = self.sh.st.lock().unwrap();
                if st.lobby_seen.is_some()
                    && st.lobby_window.as_deref() == window
                    && !(window.is_some() && window == st.closed_window.as_deref())
                {
                    st.lobby_seen = Some(Instant::now());
                }
            }
            f.truncate(1);
            f[0] = "peek";
        }
        let parse_id = |i: usize| f.get(i).and_then(|s| s.trim().parse::<EndpointId>().ok());
        match f[0] {
            #[cfg(feature = "desktop")]
            "file-action" => {
                let result = (|| -> Result<String> {
                    let cmd = serde_json::from_str(f.get(1).context("missing file action")?)?;
                    Ok(serde_json::to_string(&self.file_action(&cmd)?)?)
                })();
                return match result {
                    Ok(payload) => format!("ok\t{payload}"),
                    Err(e) => format!("err\t{e:#}"),
                };
            }
            #[cfg(all(windows, feature = "desktop"))]
            "easytier-install" | "easytier-remove" | "easytier-save" => {
                let r = match f[0] {
                    "easytier-save" => f.get(1).filter(|p| p.len() <= 8192)
                        .and_then(|p| serde_json::from_str::<crate::plugin_easytier::Room>(p).ok())
                        .ok_or_else(|| anyhow!("房间设置无效")).and_then(|room| self.sh.easytier.configure(room)),
                    cmd => self.sh.easytier.manage(cmd == "easytier-install"),
                };
                return match r { Ok(()) => "ok\t".into(), Err(e) => format!("err\t{e}") };
            }
            "version" => return format!("ok\n{}\n", crate::release::APP_VERSION),
            "ipc-version" if f.len() == 1 => return format!("ok\t{}", Self::LOCAL_IPC_VERSION),
            #[cfg(not(win_mac_desktop))]
            "prepare-update" | "admin-check-update" | "admin-trigger-update" => {
                return "err\tself-update is not supported on Linux\n".into();
            }
            #[cfg(win_mac_desktop)]
            "prepare-update" => {
                self.sh.rt.block_on(self.stop_for_handoff());
                return "ok\n".into();
            }
            "admin-get-config" => {
                return match parse_id(1) {
                    Some(id) => self.format_admin_res(self.admin_call(id, proto::ADMIN_GET_CONFIG, String::new(), Duration::from_secs(10))),
                    None => "err\tbad id\n".into(),
                };
            }
            "admin-set-config" => {
                let payload = f.get(2).copied().unwrap_or("").replace("\\n", "\n");
                return match parse_id(1) {
                    Some(id) => self.format_admin_res(self.admin_call(id, proto::ADMIN_SET_CONFIG, payload, Duration::from_secs(15))),
                    None => "err\tbad id\n".into(),
                };
            }
            #[cfg(win_mac_desktop)]
            "admin-check-update" => {
                return match parse_id(1) {
                    Some(id) => self.format_admin_res(self.admin_call(id, proto::ADMIN_CHECK_UPDATE, String::new(), Duration::from_secs(20))),
                    None => "err\tbad id\n".into(),
                };
            }
            #[cfg(win_mac_desktop)]
            "admin-trigger-update" => {
                if let Err(e) = crate::update::require_installable_channel() {
                    return format!("err\t{e}\n");
                }
                return match parse_id(1) {
                    Some(id) => {
                        let result = self.admin_call(
                            id, proto::ADMIN_TRIGGER_UPDATE, crate::release::APP_VERSION.into(), Duration::from_secs(190),
                        );
                        match result {
                            Err(e) if e.is::<meet::AdminAnswerUnknown>() => {
                                format!("ok\nunknown\t{}", format!("{e:#}").replace(['\t', '\r', '\n'], " "))
                            }
                            other => self.format_admin_res(other),
                        }
                    }
                    None => "err\tbad id\n".into(),
                };
            }
            _ => {}
        }
        let _rt = self.sh.rt.enter();
        #[cfg(win_mac_desktop)]
        if let ["snapshot" | "peek", window, "file-text"] = f.as_slice() {
            self.text_heartbeat(window);
        }
        let id = |i: usize| f.get(i).and_then(|s| s.trim().parse::<EndpointId>().ok());
        let mut notify = true;
        let r = match f[0] {
            "snapshot" => {
                let (snap, changed) = self.snapshot(true, f.get(1).copied());
                notify = changed;
                Ok(snap)
            }
            "peek" => {
                notify = false;
                Ok(self.snapshot(false, None).0)
            }
            #[cfg(win_mac_desktop)]
            "file-text" => {
                let item = if super::hosting::text_access(&self.sh).is_ok() {
                    self.sh.files.inbox.lock().unwrap().pop_front()
                } else { None };
                serde_json::to_string(&item).map_err(Into::into)
            }
            #[cfg(all(windows, feature = "desktop"))]
            "file-received" => {
                notify = false;
                let incoming = if super::hosting::text_access(&self.sh).is_ok() {
                    crate::term_proc::as_file_user(self.sh.opts.service, |home| {
                        Ok(self.sh.files.take_received(home))
                    }).unwrap_or_default()
                } else { crate::files::IncomingFiles::default() };
                serde_json::to_string(&incoming).map_err(Into::into)
            }
            "relay-probe" => {
                let failed: Vec<Vec<RelayUrl>> = {
                    let st = self.sh.st.lock().unwrap();
                    st.settings
                        .relays
                        .iter()
                        .filter(|g| st.relay_ok.get(&g[0].to_string()) == Some(&false))
                        .cloned()
                        .collect()
                };
                if !failed.is_empty() {
                    let mut resync = self.sh.resync.lock().unwrap();
                    for g in failed {
                        resync.insert(g);
                    }
                    drop(resync);
                    self.sh.guests_wake.notify_one();
                }
                self.sh.fallback_wake.notify_one();
                Ok(String::new())
            }
            "lobby-closed" => Ok(self.lobby_closing(f.get(1).copied().unwrap_or(""))),
            "log" => {
                notify = false;
                self.log_tail(f.get(1).and_then(|n| n.parse().ok()).unwrap_or(200))
            }
            "code" => self.issue_code(),
            "batch-code" => (|| -> Result<String> {
                let ttl_hours: u64 = f
                    .get(1)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.parse().context("bad ttl_hours"))
                    .transpose()?
                    .unwrap_or(crate::batch::DEFAULT_TTL_HOURS);
                let max_devices: usize = f
                    .get(2)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.parse().context("bad max_devices"))
                    .transpose()?
                    .unwrap_or(crate::batch::DEFAULT_MAX_DEVICES);
                self.issue_batch_code(ttl_hours, max_devices, false)
            })(),
            "batch-code-reuse" => self.issue_batch_code(crate::batch::DEFAULT_TTL_HOURS, crate::batch::DEFAULT_MAX_DEVICES, true),
            "batch-revoke" => self.revoke_batch_code(),
            "revoke" => self.revoke(f.get(1).copied().unwrap_or("")),
            "paste" => self.paste(f.get(1).copied().unwrap_or("")),
            "rename" => id(1).ok_or_else(|| anyhow!("bad id")).map(|i| self.rename(i, f.get(2).copied().unwrap_or(""))),
            "set-group" => id(1).ok_or_else(|| anyhow!("bad id")).map(|i| self.set_group(i, f.get(2).copied().unwrap_or(""))),
            "rename-group" => Ok(self.rename_group(f.get(1).copied().unwrap_or(""), f.get(2).copied().unwrap_or(""))),
            "reorder-groups" => Ok(self.reorder_groups(&f[1..])),
            "remove" => id(1).ok_or_else(|| anyhow!("bad id")).and_then(|i| self.remove(i)),
            "allow-batch" if f.len() == 2 => self.allow_batch(f[1]),
            "allow-device" if f.len() <= 4 => id(1).ok_or_else(|| anyhow!("bad id")).and_then(|i|
                self.allow_device(i, f.get(2).copied().unwrap_or(""), f.get(3).copied().unwrap_or(""))
            ),
            "revoke-device" => id(1).ok_or_else(|| anyhow!("bad id")).and_then(|i| self.revoke_device(i)),
            "auto" => id(1).ok_or_else(|| anyhow!("bad id")).and_then(|i| self.set_auto(i, f.get(2) == Some(&"1"))),
            "remember" => id(1).ok_or_else(|| anyhow!("bad id")).and_then(|i| self.remember(i)),
            "agree" => id(1).ok_or_else(|| anyhow!("bad id")).and_then(|i| self.agree(i)),
            "refuse" => id(1).ok_or_else(|| anyhow!("bad id")).map(|i| self.refuse(i)),
            "cancel-remember" => id(1).ok_or_else(|| anyhow!("bad id")).map(|i| self.cancel_remember(i)),
            "retry" => id(1).ok_or_else(|| anyhow!("bad id")).map(|i| self.retry(i)),
            "dial-proof" => {
                notify = false;
                match (id(1), id(2), f.len()) {
                    (Some(peer), Some(session), 3) => Ok(format!("{}\t{}", ident::issue(&self.sh.secret, session), self.dial(peer))),
                    _ => Err(anyhow!("expected peer and session public keys")),
                }
            }
            "proof" => id(1).ok_or_else(|| anyhow!("bad id")).map(|i| ident::issue(&self.sh.secret, i)),
            "dial" => {
                notify = false;
                id(1).ok_or_else(|| anyhow!("bad id")).map(|i| self.dial(i))
            }
            "dial-live-wan" => {
                notify = false;
                id(1).ok_or_else(|| anyhow!("bad id")).map(|i| {
                    let st = self.sh.st.lock().unwrap();
                    fresh_wan_hints(&st, &i).iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
                })
            }
            "dial-live-lan" => {
                notify = false;
                id(1).ok_or_else(|| anyhow!("bad id")).map(|i| {
                    let candidate = {
                        let st = self.sh.st.lock().unwrap();
                        st.peers
                            .get(&i)
                            .and_then(|p| p.lan.filter(|_| p.on_lan()).map(|(a, _)| a))
                    };
                    candidate
                        .filter(|a| rc_net::select::is_physical_on_link(*a))
                        .map(|a| a.to_string())
                        .unwrap_or_default()
                })
            }
            "direct-seen" => match (id(1), f.get(2).and_then(|s| s.parse::<SocketAddr>().ok())) {
                (Some(i), Some(addr)) => self.direct_seen(i, addr),
                (None, _) => Err(anyhow!("bad id")),
                (_, None) => Err(anyhow!("bad addr")),
            },
            "term-proxy" => self.ensure_term_proxy(),
            "clear-addrs" => id(1).ok_or_else(|| anyhow!("bad id")).map(|i| self.clear_addrs(i)),
            "set" => {
                let key = f.get(1).copied().unwrap_or("");
                let on = f.get(2) == Some(&"1");
                match key {
                    "public" => Ok(self.settings(|s| s.public_relays = on)),
                    "lan" => Ok(self.settings(|s| s.lan_visible = on)),
                    "boot" => Ok(self.settings(|s| s.boot_online = on)),
                    "lock" => Ok(self.settings(|s| s.lock_control = on)),
                    "awake" => Ok(self.settings(|s| s.stay_awake = on)),
                    #[cfg(win_mac_desktop)]
                    "wake-display" => match &f[2..] {
                        ["0" | "1"] => self.sh.set_wake_display_on_connect(on).map(|()| String::new()),
                        _ => Err(anyhow!("wake-display expects 0 or 1")),
                    },
                    "host-only" => Ok(self.settings(|s| s.host_only = on)),
                    "hide-trans-tip" => Ok(self.settings(|s| s.hide_trans_tip = on)),
                    "fleet" => Ok(self.settings(|s| s.fleet_mode = on)),
                    "ai-admin" => Ok(self.settings(|s| s.ai_admin = on)),
                    _ => Err(anyhow!("unknown settings key {key}")),
                }
            }
            #[cfg(win_mac_desktop)]
            "hotkeys" if f.len() == 1 => Ok(self.sh.st.lock().unwrap().settings.hotkeys.ipc_fields()),
            #[cfg(win_mac_desktop)]
            "set-hotkeys" => crate::hotkeys::Hotkeys::parse_fields(&f[1..])
                .map_err(|err| anyhow!(err))
                .and_then(|keys| self.sh.set_hotkeys(keys)),
            "set-file-save-dir" => {
                let path = f.get(1).copied().unwrap_or("");
                if f.len() > 2 || path.contains(['\r', '\n', '\0'])
                    || (!path.is_empty() && !std::path::Path::new(path).is_absolute())
                {
                    Err(anyhow!("invalid file save directory"))
                } else {
                    Ok(self.settings(|s| s.file_save_dir = (!path.is_empty()).then(|| path.to_owned())))
                }
            }
            "set-name" => Ok(self.settings(|s| s.name = clean(f.get(1).copied().unwrap_or("")))),
            "set-language" => Ok(self.settings(|s| s.language = crate::i18n::LangPref::parse(f.get(1).copied().unwrap_or("")))),
            "set-theme" => Ok(self.settings(|s| s.theme = crate::theme::ThemePref::parse(f.get(1).copied().unwrap_or("")))),
            "set-theme-axes" => Ok(self.settings(|s| {
                if let Some(a) = crate::theme::ThemeAxes::parse(f.get(1).copied().unwrap_or("")) {
                    s.theme_axes = a;
                }
            })),
            "relay-claim" => self.claim_relay(f.get(1).copied().unwrap_or("")),
            "relay-use" => self.use_relay(f.get(1).copied().unwrap_or("")),
            "relay-no-primary" => Ok(self.no_primary()),
            "relay-remove" => self.remove_relay(f.get(1).copied().unwrap_or("")),
            "disconnect-files" => {
                self.disconnect_files();
                Ok(String::new())
            }
            "disconnect" => {
                self.sh.disconnect_hosting(self.sh.st.lock().unwrap(), None);
                Ok(String::new())
            }
            "dismiss" => {
                let mut st = self.sh.st.lock().unwrap();
                if st.notice.as_ref().is_some_and(|(n, _)| f.get(1) == Some(&n.to_string().as_str())) {
                    st.notice = None;
                }
                Ok(String::new())
            }
            "unsuggest" => {
                let mut st = self.sh.st.lock().unwrap();
                if !st.settings.hide_service_tip {
                    st.settings.hide_service_tip = true;
                    if let Err(e) = st.settings.save_node(&store::settings_path(&self.sh.opts.key)) {
                        st.settings.hide_service_tip = false;
                        let prefix = crate::i18n::tr("设置保存失败：", "Failed to save settings: ");
                        self.sh.notice(&mut st, format!("{prefix}{e:#}"));
                        Err(e)
                    } else {
                        st.suggest = None;
                        Ok(String::new())
                    }
                } else {
                    st.suggest = None;
                    Ok(String::new())
                }
            }
            #[cfg(win_mac_desktop)]
            "vdisplay-status" => self.vdisplay_status(),
            #[cfg(win_mac_desktop)]
            "vdisplay-list" => self.vdisplay_list(),
            #[cfg(win_mac_desktop)]
            "vdisplay-add" => match (
                f.get(1).and_then(|s| s.parse::<u16>().ok()),
                f.get(2).and_then(|s| s.parse::<u16>().ok()),
            ) {
                (Some(w), Some(h)) => {
                    let hz: u16 = f.get(3).and_then(|s| s.parse().ok()).unwrap_or(crate::vdisplay::DEFAULT_HZ);
                    self.vdisplay_add(w, h, hz)
                }
                _ => Err(anyhow!("bad dimensions")),
            },
            #[cfg(win_mac_desktop)]
            "vdisplay-close" => self.vdisplay_close(f.get(1).copied().unwrap_or("")),
            #[cfg(win_mac_desktop)]
            "vdisplay-install" => self.vdisplay_install(),
            #[cfg(win_mac_desktop)]
            "vdisplay-uninstall" => self.vdisplay_uninstall(),
            #[cfg(windows)]
            "gamepad-install" => self.gamepad_install(),
            #[cfg(windows)]
            "gamepad-uninstall" => self.gamepad_uninstall(),
            other => Err(anyhow!("unknown request {other}")),
        };
        if notify {
            self.sh.changed();
        }
        match r {
            Ok(s) => format!("ok\t{s}"),
            Err(e) => format!("err\t{e:#}"),
        }
    }

    /// The last `lines` lines of the service's log, which only admins can
    /// open directly. It holds no keys or tokens.
    fn log_tail(&self, lines: usize) -> Result<String> {
        if !self.sh.opts.service {
            return Err(anyhow!("only the service keeps its log out of reach"));
        }
        let text = std::fs::read(crate::service::data_dir().join("helper.log"))?;
        let text = String::from_utf8_lossy(&text);
        let all: Vec<&str> = text.lines().collect();
        Ok(all[all.len().saturating_sub(lines.min(5000))..].join("\n"))
    }

    /// The lobby window `window` closes or goes to the tray: that takes
    /// effect now, not `LOBBY_GONE` after its last snapshot.
    fn lobby_closing(&self, window: &str) -> String {
        let sh = &self.sh;
        let mut st = sh.st.lock().unwrap();
        if st.lobby_window.as_deref() == Some(window) {
            st.closed_window = Some(window.to_string());
            st.lobby_seen = None;
            sh.lobby_check(&mut st);
        }
        String::new()
    }

    #[cfg(win_mac_desktop)]
    fn text_heartbeat(&self, window: &str) {
        *TEXT_LOBBY.lock().unwrap() = Some(TextLobby {
            node: Arc::downgrade(&self.sh), window: window.to_string(), seen: Instant::now(),
        });
    }

    fn lobby_heartbeat(&self, st: &mut St, window: Option<&str>) -> bool {
        let sh = &self.sh;
        if window.is_some() && window == st.closed_window.as_deref() { return false; }
        let mut changed = false;
        if let Some(w) = window {
            if st.lobby_window.as_deref().is_some_and(|old| old != w && !process_alive(old)) && sh.lobby_open(st) {
                log!("the lobby window was opened again: connection codes void, temporary devices forgotten");
                sh.forget_strangers(st);
                changed = true;
            }
            st.lobby_window = Some(w.to_string());
        }
        st.lobby_seen = Some(Instant::now());
        sh.lobby_check(st) || changed
    }

    /// Everything the lobby shows. `seen`: from the lobby window, which is
    /// open then; `window` names that window (its process and showing,
    /// `pid-n`), so a window closed and opened again within `LOBBY_GONE`
    /// still counts as closed.
    fn snapshot(&self, seen: bool, window: Option<&str>) -> (String, bool) {
        let sh = &self.sh;
        let mut st = sh.st.lock().unwrap();
        let generation = self.state_generation();
        let changed = seen && self.lobby_heartbeat(&mut st, window);
        let mut out = String::new();
        out += &format!(
            "me\t{}\t{}\t{}\n",
            sh.me,
            sh.opts.service as u8,
            crate::discovery::local_device_form()
        );
        #[cfg(all(windows, feature = "desktop"))]
        { out += &format!("easytier\t{}\t{}\n", sh.easytier.status(), sh.easytier.available() as u8); }
        out += "files-supported\n";
        #[cfg(win_mac_desktop)]
        if !sh.files.inbox.lock().unwrap().is_empty() { out += "file-text\n"; }
        if self.file_sessions_active() {
            out += "files-active\n";
        }
        let s = &st.settings;
        out += &format!(
            "settings\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            s.shown_name(),
            s.name,
            s.public_relays as u8,
            s.lan_visible as u8,
            s.boot_online as u8,
            s.lock_control as u8,
            s.stay_awake as u8,
            s.language.as_str(),
            s.host_only as u8,
            s.theme.as_str(),
            s.hide_trans_tip as u8,
            s.theme_axes.as_str(),
            s.fleet_mode as u8,
            s.file_save_dir.as_deref().unwrap_or(""),
            s.primary as u8,
            s.wake_display_on_connect as u8,
        );
        for g in &s.group_order {
            out += &format!("group\t{g}\n");
        }
        // In the order of the list. home: the primary, answering; pdown: the
        // primary, not answering (the 4th field: the relay with the shortest
        // round trip that answers, carrying the data meanwhile); on / down:
        // another relay answering or not; wait: not probed yet; fail: the
        // last guest list did not go through.
        let up = |g: &Vec<RelayUrl>| st.relay_up.get(&g[0].to_string()).copied();
        let stand_in = s.relays.iter().skip(1).filter_map(|g| up(g).flatten().map(|ms| (ms, g))).min_by_key(|(ms, _)| *ms).map(|(_, g)| g[0].to_string());
        for (i, g) in s.relays.iter().enumerate() {
            let ok = st.relay_ok.get(&g[0].to_string()).copied();
            let primary = i == 0 && s.primary;
            let (state, via) = match (ok, up(g)) {
                (Some(false), _) => ("fail", None),
                (_, None) => ("wait", None),
                (_, Some(Some(_))) => (if primary { "home" } else { "on" }, None),
                (_, Some(None)) if primary => ("pdown", stand_in.clone()),
                (_, Some(None)) => ("down", None),
            };
            let ms = up(g).flatten().map_or_else(String::new, |m| m.to_string());
            out += &format!("relay\t{}\t{state}\t{}\t{ms}\n", url_list(g), via.unwrap_or_default());
        }
        if let Some(h) = &st.hosting {
            out += &format!("hosting\t{}\t{}\n", h.id, h.name);
        }
        if let Some(a) = &st.asking {
            out += &format!("asking\t{a}\n");
        }
        if let Some((n, t)) = &st.notice {
            out += &format!("notice\t{n}\t{}\n", t.replace(['\t', '\r', '\n'], " "));
        }
        if let Some(n) = &st.suggest {
            out += &format!("suggest\t{n}\n");
        }
        for c in st.codes.iter().filter(|c| c.by.is_none() && !c.expired()) {
            out += &format!("code\t{}\t{}\t{}\n", hex(&c.token), c.made.elapsed().as_secs(), c.text);
        }
        if let Some(b) = &st.batch {
            let now = rc_ident::proof::unix_now();
            out += &format!(
                "batch\t{}\t{}\t{}\t{}\n",
                b.enrolled.len(),
                b.max_devices,
                b.remaining_secs(now),
                b.is_usable(now) as u8,
            );
        }
        let open = sh.lobby_open(&st);
        for d in st.store.listed() {
            let p = st.peers.get(&d.id);
            let fallback;
            let name = if !d.name.is_empty() {
                d.name.as_str()
            } else if let Some(p) = p
                && !p.name.is_empty()
            {
                p.name.as_str()
            } else {
                fallback = format!("{} {}", crate::i18n::tr("设备", "Device"), &d.id.to_string()[..6]);
                fallback.as_str()
            };
            write_row(&mut out, &d.id, Some(d), p, true, d.auto_accept, name);
        }
        if open {
            let saved_ids: std::collections::HashSet<EndpointId> = st.store.devices.iter().map(|d| d.id).collect();
            for (id, p) in &st.peers {
                if saved_ids.contains(id) || st.store.is_forgotten(id) {
                    continue;
                }
                let shown = match p.met {
                    Some(Met::Code) => !matches!(p.status, Status::Refused(_)),
                    Some(Met::Lan) => sh.lan_open(&st) && p.lan_active(),
                    Some(Met::Room) => sh.easytier_has_peer(*id),
                    None => false,
                };
                if shown {
                    let fallback;
                    let name = if !p.name.is_empty() {
                        p.name.as_str()
                    } else {
                        fallback = format!("{} {}", crate::i18n::tr("设备", "Device"), &id.to_string()[..6]);
                        fallback.as_str()
                    };
                    write_row(&mut out, id, None, Some(p), false, false, name);
                }
            }
        }
        #[cfg(win_mac_desktop)]
        if let Some(vd) = &sh.vdisplay {
            let (state, err) = format_driver_state(&vd.driver_state(false));
            let (lw, lh, lhz) = vd.last_local_spec();
            out += &format!("vdriver\t{state}\t{lw}\t{lh}\t{lhz}\t{err}\n");
            for d in vd.list() {
                out += &format_vdisp_row(&d);
            }
        }
        #[cfg(windows)]
        {
            let (state, err) = if crate::gamepad::is_driver_installing() {
                ("installing", String::new())
            } else if crate::gamepad::driver_installed() {
                ("installed", String::new())
            } else if let Some(e) = crate::gamepad::last_driver_error() {
                ("failed", e.replace(['\t', '\n'], " "))
            } else {
                ("not_installed", String::new())
            };
            out += &format!("gdriver\t{state}\t{err}\n");
        }
        out += &format!("gen\t{generation}\n");
        (out, changed)
    }

}

#[cfg(win_mac_desktop)]
impl Node {
    fn vdisplay_mgr(&self) -> Result<&crate::vdisplay::VirtualDisplayManager> {
        self.sh
            .vdisplay
            .as_ref()
            .ok_or_else(|| anyhow!("virtual display manager is disabled on this node"))
    }

    fn vdisplay_status(&self) -> Result<String> {
        let vd = self.vdisplay_mgr()?;
        let (state, err) = format_driver_state(&vd.driver_state(true));
        let count = vd.list().iter().filter(|d| d.slot != 0).count();
        let (lw, lh, lhz) = vd.last_local_spec();
        Ok(format!("{state}\t{count}\t{lw}\t{lh}\t{lhz}\t{err}"))
    }

    fn vdisplay_list(&self) -> Result<String> {
        let vd = self.vdisplay_mgr()?;
        let mut out = String::new();
        for d in vd.list() {
            out += &format_vdisp_row(&d);
        }
        Ok(out)
    }

    fn vdisplay_add(&self, w: u16, h: u16, hz: u16) -> Result<String> {
        let vd = self.vdisplay_mgr()?;
        #[cfg(windows)]
        let info = vd.add_persistent(w, h, hz)?;
        #[cfg(target_os = "macos")]
        let info = self.sh.privacy.create_local_display(vd, w, h, hz)?;
        Ok(format!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            info.slot, info.id, info.device_name, info.width, info.height, info.hz
        ))
    }

    fn vdisplay_close(&self, target: &str) -> Result<String> {
        let vd = self.vdisplay_mgr()?;
        let target = target.trim();
        if target.is_empty() {
            return Err(anyhow!("missing virtual display slot or id"));
        }
        #[cfg(windows)]
        let removed = if let Ok(slot) = target.parse::<u8>() {
            vd.close_by_slot(slot)?
        } else {
            vd.close_by_id_if_present(target)?
                .ok_or_else(|| anyhow!("virtual display not found: {target}"))?
        };
        #[cfg(target_os = "macos")]
        let removed = if let Ok(slot) = target.parse::<u8>() {
            self.sh.privacy.close_display_by_slot(vd, slot)?
        } else {
            self.sh.privacy.close_local_display(vd, target)?
        };
        Ok(format!("{}\t{}", removed.slot, removed.id))
    }

    fn vdisplay_install(&self) -> Result<String> {
        let vd = self.vdisplay_mgr()?;
        vd.install_driver()?;
        Ok(String::new())
    }

    fn vdisplay_uninstall(&self) -> Result<String> {
        let vd = self.vdisplay_mgr()?;
        vd.uninstall_driver()?;
        Ok(String::new())
    }

    #[cfg(windows)]
    fn gamepad_install(&self) -> Result<String> {
        self.sh.rt.block_on(crate::gamepad::install_driver())?;
        Ok(String::new())
    }

    #[cfg(windows)]
    fn gamepad_uninstall(&self) -> Result<String> {
        self.sh.rt.block_on(crate::gamepad::uninstall_driver())?;
        Ok(String::new())
    }

}

impl Node {
    fn format_admin_res(&self, r: Result<String>) -> String {
        match r {
            Ok(body) => format!("ok\n{body}"),
            Err(e) => format!("err\t{}\n", format!("{e:#}").replace(['\t', '\n'], " ")),
        }
    }

    fn ensure_term_proxy(&self) -> Result<String> {
        let mut guard = self.sh.term_proxy.lock().unwrap();
        if let Some((addr, token)) = *guard {
            return Ok(format!("{addr}\t{}", term::encode_hex_32(&token)));
        }
        let mut token = [0u8; 32];
        getrandom::fill(&mut token).map_err(|e| anyhow!("getrandom: {e}"))?;
        let listener = self
            .sh
            .rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .context("bind term-proxy")?;
        let addr = listener.local_addr()?;
        *guard = Some((addr, token));
        let sh = self.sh.clone();
        self.sh.rt.spawn(async move {
            term_proxy_loop(sh, listener, token).await;
        });
        // Periodic idle evictor for pooled term connections (3 min idle TTL).
        let sh_reap = self.sh.clone();
        self.sh.rt.spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            loop {
                tick.tick().await;
                if sh_reap.is_stopped() {
                    return;
                }
                sh_reap.reap_idle_terms(Instant::now());
            }
        });
        Ok(format!("{addr}\t{}", term::encode_hex_32(&token)))
    }

    fn admin_call(&self, id: EndpointId, kind: u8, payload: String, wait: Duration) -> Result<String> {
        let conn = {
            let st = self.sh.st.lock().unwrap();
            let peer = st.peers.get(&id);
            if matches!(kind, proto::ADMIN_CHECK_UPDATE | proto::ADMIN_TRIGGER_UPDATE)
                && !peer.is_some_and(|p| p.platform == proto::PLATFORM_WINDOWS && !p.phone)
            {
                return Err(anyhow!("{}", crate::i18n::tr("仅支持远程升级 Windows 设备", "Only Windows targets support remote update")));
            }
            peer.and_then(|p| p.conn.as_ref().filter(|c| c.close_reason().is_none()).cloned())
        }
        .ok_or_else(|| anyhow!("{}", crate::i18n::tr("目标设备当前不在线", "Target device is offline")))?;
        let (ok, resp) = self.sh.rt.block_on(meet::ask_admin(&conn, kind, payload, wait))?;
        if ok {
            Ok(resp)
        } else {
            Err(anyhow!("{resp}"))
        }
    }
}

fn admin_settings_text(s: &Settings, _service: bool) -> String {
    let mut out = format!("version={}\nplatform={LOCAL_PLATFORM}\n", crate::release::APP_VERSION);
    #[cfg(windows)]
    out.push_str(&format!("service={}\n", _service as u8));
    out += &format!("name={}\n", clean(&s.name));
    out += &format!("shown_name={}\n", s.shown_name());
    for r in &s.relays {
        out += &format!("relay={}\n", url_list(r));
    }
    out += &format!("relay_primary={}\n", s.primary as u8);
    out += &format!("public_relays={}\n", s.public_relays as u8);
    out += &format!("lan_visible={}\n", s.lan_visible as u8);
    #[cfg(win_mac_desktop)]
    {
        out += &format!("boot_online={}\n", s.boot_online as u8);
        out += &format!("lock_control={}\n", s.lock_control as u8);
        out += &format!("stay_awake={}\n", s.stay_awake as u8);
    }
    #[cfg(feature = "desktop")]
    out.push_str(&format!("host_only={}\n", s.host_only as u8));
    out
}

#[derive(Default)]
struct AdminConfig<'a> {
    fields: Vec<(&'a str, &'a str)>,
    relays: Vec<Vec<RelayUrl>>,
    clear_relays: bool,
    relay_primary: Option<bool>,
}

impl<'a> AdminConfig<'a> {
    // Validate all URLs/codes before any mutation; defer TLS pin learning until authorized.
    fn parse(payload: &'a str) -> Result<Self> {
        let mut config = Self::default();
        for line in payload.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "clear_relays" if matches!(v, "1" | "true") => config.clear_relays = true,
                "relay_primary" => config.relay_primary = Some(matches!(v, "1" | "true")),
                "relay" if !v.is_empty() => {
                    let mut urls = Vec::new();
                    for raw in v.split([',', ' ']).filter(|s| !s.is_empty()) {
                        let url = raw.parse::<RelayUrl>().context("invalid relay URL")?;
                        if !urls.contains(&url) {
                            urls.push(url);
                        }
                    }
                    if !urls.is_empty() {
                        config.relays.push(urls);
                    }
                }
                "relay" => {}
                "relay_code" if !v.is_empty() => {
                    let urls = RelayCode::decode(v).context("invalid relay code")?.urls;
                    if urls.is_empty() {
                        bail!("relay code has no valid URLs");
                    }
                    config.relays.push(urls);
                }
                _ => config.fields.push((k, v)),
            }
        }
        Ok(config)
    }

    fn apply(self, s: &mut Settings) {
        for (k, v) in self.fields {
            let enabled = !matches!(v, "0" | "false");
            match k {
                "name" => s.name = clean(v),
                "public_relays" => s.public_relays = enabled,
                "lan_visible" => s.lan_visible = enabled,
                #[cfg(win_mac_desktop)]
                "boot_online" => s.boot_online = enabled,
                #[cfg(win_mac_desktop)]
                "lock_control" => s.lock_control = enabled,
                #[cfg(win_mac_desktop)]
                "stay_awake" => s.stay_awake = enabled,
                #[cfg(feature = "desktop")]
                "host_only" => s.host_only = matches!(v, "1" | "true"),
                _ => {}
            }
        }
        if self.clear_relays {
            s.relays.clear();
            s.primary = false;
        }
        for urls in self.relays {
            if !urls.is_empty() && !s.relays.iter().flatten().any(|u| urls.contains(u)) {
                s.relays.push(urls);
            }
        }
        s.primary = self.relay_primary.unwrap_or(s.primary) && !s.relays.is_empty();
    }
}

#[cfg(test)]
mod admin_tests {
    use super::*;

    fn configured() -> Settings {
        Settings { relays: vec![relay_urls("https://old.test/")], primary: true, ..Settings::default() }
    }

    #[test]
    fn clear_replaces_relays_before_applying_primary_in_any_order() {
        for payload in [
            "clear_relays=1\nrelay_primary=1\nrelay=https://new.test/",
            "relay=https://new.test/\nclear_relays=true\nrelay_primary=true",
        ] {
            let mut s = configured();
            AdminConfig::parse(payload).unwrap().apply(&mut s);
            assert_eq!(s.relays, [relay_urls("https://new.test/")]);
            assert!(s.primary);
        }
    }

    #[test]
    fn clearing_never_leaves_an_empty_primary() {
        for payload in ["clear_relays=1", "clear_relays=1\nrelay_primary=1\nrelay="] {
            let mut s = configured();
            AdminConfig::parse(payload).unwrap().apply(&mut s);
            assert!(s.relays.is_empty());
            assert!(!s.primary);
        }
    }

    #[test]
    fn clear_then_relay_code_preserves_order_and_deduplicates_groups() {
        let mut s = configured();
        let urls = relay_urls("https://a.test/,https://b.test/");
        let code = RelayCode { urls: urls.clone(), claim_key: [0; 16] }.encode();
        let payload = format!("clear_relays=1\nrelay_code={code}\nrelay=https://c.test/\nrelay=https://b.test/\nrelay_primary=1");
        AdminConfig::parse(&payload).unwrap().apply(&mut s);
        assert_eq!(s.relays, [urls, relay_urls("https://c.test/")]);
        assert!(s.primary);
        assert!(AdminConfig::parse("clear_relays=1\nrelay=https://d.test/\nrelay_code=invalid").is_err());
    }

    #[test]
    fn appending_preserves_primary_but_replacing_without_primary_resets_it() {
        let mut s = configured();
        AdminConfig::parse("relay=https://a.test/").unwrap().apply(&mut s);
        assert!(s.primary);
        assert_eq!(s.relays.len(), 2);
        AdminConfig::parse("clear_relays=1\nrelay=https://a.test/").unwrap().apply(&mut s);
        assert!(!s.primary);
        assert_eq!(s.relays.len(), 1);
    }

    #[test]
    fn admin_config_text_and_apply_share_platform_guards() {
        let mut s = Settings::default();
        let text = admin_settings_text(&s, true);
        assert!(text.lines().any(|line| line == format!("platform={LOCAL_PLATFORM}")));
        for (key, supported) in [
            ("service=1", cfg!(windows)), ("boot_online=1", cfg!(win_mac_desktop)),
            ("lock_control=1", cfg!(win_mac_desktop)), ("stay_awake=1", cfg!(win_mac_desktop)),
            ("host_only=0", cfg!(feature = "desktop")), ("public_relays=1", true), ("lan_visible=1", true),
        ] {
            assert_eq!(text.lines().any(|line| line == key), supported, "{key}");
        }
        AdminConfig::parse("boot_online=0\nlock_control=0\nstay_awake=0\nhost_only=1\nlan_visible=0").unwrap().apply(&mut s);
        assert_eq!((s.boot_online, s.lock_control, s.stay_awake), (!cfg!(win_mac_desktop), !cfg!(win_mac_desktop), !cfg!(win_mac_desktop)));
        assert_eq!(s.host_only, cfg!(feature = "desktop"));
        assert!(!s.lan_visible);
    }
}

impl Shared {
    fn admin_config_text(&self) -> String {
        let out = admin_settings_text(&self.st.lock().unwrap().settings, self.opts.service);
        #[cfg(win_mac_desktop)]
        let mut out = out;
        #[cfg(win_mac_desktop)]
        if let Some(dir) = self.opts.key.parent()
            && let Some(res) = crate::update::read_update_result(dir)
        {
            out += &format!("update_target={}\n", res.target_version);
            out += &format!("update_status={}\n", res.status);
            if let Some(attempt) = res.attempt_id {
                out += &format!("update_attempt={attempt}\n");
            }
            if !res.error.is_empty() {
                out += &format!("update_error={}\n", res.error);
            }
        }
        out
    }

    async fn apply_admin_config(self: &Arc<Self>, from: EndpointId, payload: &str) -> Result<String> {
        let config = AdminConfig::parse(payload)?;
        let unlocked = hosting::unlock_check(self, Access::AdminWrite).await;
        {
            let mut st = self.st.lock().unwrap();
            ensure_admin_write(&st, from, unlocked)?;
            let before = relays_of(&st.settings, &st.relay_active);
            #[cfg(win_mac_desktop)]
            let before_boot = st.settings.boot_online;
            // Do not publish policy, TLS pins or relay changes until the profile is durable.
            let mut next = st.settings.clone();
            config.apply(&mut next);
            if let Err(e) = next.save_node(&store::settings_path(&self.opts.key)) {
                let prefix = crate::i18n::tr("设置保存失败：", "Failed to save settings: ");
                self.notice(&mut st, format!("{prefix}{e:#}"));
                bail!("{}", crate::i18n::tr("远程设置保存失败", "Failed to save remote settings"));
            }
            rc_relay::tls::learn_all(next.relays.iter().flatten());
            #[cfg(all(windows, feature = "desktop"))]
            self.sync_easytier(&next, false);
            st.settings = next;
            #[cfg(win_mac_desktop)]
            crate::power::STAY_AWAKE.store(st.settings.stay_awake, std::sync::atomic::Ordering::SeqCst);
            #[cfg(win_mac_desktop)]
            if self.opts.service
                && before_boot != st.settings.boot_online
                && let Err(e) = crate::install::set_auto_start(st.settings.boot_online)
            {
                log!("remote admin set_auto_start: {e:#}");
            }
            self.publish_settings(&mut st, before);
        }
        Ok(self.admin_config_text())
    }

    #[cfg(windows)]
    fn ensure_update_idle(&self, st: &St, from: EndpointId) -> Result<()> {
        ensure_admin_write(st, from, hosting::desktop_unlocked)?;
        let controller = st.hosting.as_ref().filter(|h| h.uses != 0).map(|h| h.id);
        let owner = controller.filter(|id| *id == from).map(|id| id.to_string());
        let files = self.files.connections.lock().unwrap().len();
        check_update_idle(st.active_terms, files, controller, from, self.privacy.blocks_remote_update(owner.as_deref()))
    }

    #[cfg(windows)]
    async fn trigger_update(self: &Arc<Self>, from: EndpointId, controller_version: &str) -> Result<String> {
        let _permit = self.pending_update.try_acquire()
            .map_err(|_| anyhow!("{}", crate::i18n::tr("更新正在进行", "An update is already in progress")))?;
        self.ensure_update_idle(&self.st.lock().unwrap(), from)?;
        let svc = self.opts.service;
        crate::update::can_apply_unattended(svc)?;
        let manifest = match crate::update::check().await? {
            crate::update::CheckResult::UpToDate { current } => return Ok(format!("up_to_date\t{current}")),
            crate::update::CheckResult::Upstream { .. } => bail!("Local build: upstream updates are read-only"),
            crate::update::CheckResult::Available(m) => m,
        };
        // A newer release may have appeared after the controller's preflight.
        crate::update::check_controller_version(controller_version, &manifest.version)?;
        self.ensure_update_idle(&self.st.lock().unwrap(), from)?;
        let stage = crate::update::download_and_stage(&manifest, |_, _| {}).await?;
        let next_ver = manifest.version.trim().trim_start_matches('v');
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(|e| anyhow!("update receipt: {e}"))?;
        let attempt = hex(&nonce);
        {
            // Downloads do not block sessions. Serialize only the final busy
            // check and successful handoff with admission, including pooled streams.
            let st = self.st.lock().unwrap();
            self.ensure_update_idle(&st, from)?;
            crate::update::spawn_apply_for_attempt(
                &stage,
                svc,
                !svc || self.lobby_open(&st),
                Some(next_ver),
                Some(&manifest.sha256),
                self.opts.key.parent(),
                Some(&attempt),
            )?;
            // Admission sees CLOSE_HANDOFF immediately, before the reply grace period.
            self.pending_update.close();
        }
        let node = Node { sh: self.clone() };
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            node.stop_for_handoff().await;
            crate::goaway::done();
            std::process::exit(0);
        });
        Ok(format!("updating\t{next_ver}\t{attempt}"))
    }

    pub(super) async fn handle_admin(self: &Arc<Self>, from: EndpointId, kind: u8, payload: String) -> Msg {
        let authorized = {
            let st = self.st.lock().unwrap();
            st.store.get(&from).is_some_and(|d| d.auto_accept)
        };
        if !authorized {
            return Msg::AdminResp {
                ok: false,
                payload: crate::i18n::tr(
                    "无权限：仅允许「我的电脑」（免确认）设备执行远程管理",
                    "Unauthorized: only auto-accept (My PC) controllers may run remote management",
                )
                .into(),
            };
        }
        match kind {
            proto::ADMIN_GET_CONFIG => Msg::AdminResp { ok: true, payload: self.admin_config_text() },
            proto::ADMIN_SET_CONFIG => match self.apply_admin_config(from, &payload).await {
                Ok(cfg) => Msg::AdminResp { ok: true, payload: cfg },
                Err(e) => Msg::AdminResp { ok: false, payload: format!("{e:#}") },
            },
            #[cfg(not(windows))]
            proto::ADMIN_CHECK_UPDATE | proto::ADMIN_TRIGGER_UPDATE => {
                Msg::AdminResp { ok: false, payload: "Remote self-update is available only on Windows".into() }
            }
            #[cfg(windows)]
            proto::ADMIN_CHECK_UPDATE => match crate::update::check().await {
                Ok(crate::update::CheckResult::UpToDate { current }) => {
                    Msg::AdminResp { ok: true, payload: format!("up_to_date\t{current}") }
                }
                Ok(crate::update::CheckResult::Upstream { version, .. }) => {
                    // Existing controllers understand refused operations; do not advertise "available".
                    Msg::AdminResp { ok: false, payload: format!("Local build: upstream v{version} (read-only)") }
                }
                Ok(crate::update::CheckResult::Available(m)) => {
                    let note = m.notes.lines().next().unwrap_or("").trim();
                    Msg::AdminResp { ok: true, payload: format!("available\t{}\t{note}", m.version) }
                }
                Err(e) => Msg::AdminResp { ok: false, payload: format!("{e:#}") },
            },
            #[cfg(windows)]
            proto::ADMIN_TRIGGER_UPDATE => match self.trigger_update(from, &payload).await {
                Ok(reply) => Msg::AdminResp { ok: true, payload: reply },
                Err(e) => Msg::AdminResp { ok: false, payload: format!("{e:#}") },
            },
            _ => Msg::AdminResp { ok: false, payload: format!("unknown admin kind {kind}") },
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn relay_sync_replaces_groups_and_primary_regardless_of_line_order() {
    let dir = super::handoff_tests::temp_dir("admin-relay-sync");
    std::fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n").unwrap();
    let mut opts = test_options();
    opts.key = dir.join("device.key");
    opts.lan = false;
    let node = Node::start(opts).await.unwrap();
    let sh = &node.sh;
    let from = SecretKey::generate().public();
    let group = "https://127.0.0.1:17400/,https://127.0.0.1:17401/";
    let replace = format!("clear_relays=1\nrelay_primary=1\nrelay={group}");
    assert!(sh.apply_admin_config(from, &replace).await.is_err());
    {
        let mut st = sh.st.lock().unwrap();
        st.store.add(from).auto_accept = true;
        st.settings.lock_control = true;
    }
    for payload in [replace, format!("relay={group}\nrelay_primary=1\nclear_relays=1")] {
        sh.apply_admin_config(from, "relay=https://127.0.0.1:17402/").await.unwrap();
        let reply = sh.apply_admin_config(from, &payload).await.unwrap();
        assert!(reply.contains("relay_primary=1\n"));
        assert_eq!(reply.lines().filter_map(|s| s.strip_prefix("relay=")).collect::<Vec<_>>(), [group]);
        assert!(sh.apply_admin_config(from, "clear_relays=1\nrelay=bad").await.is_err());
        assert_eq!(sh.admin_config_text(), reply);
    }
    sh.sync_relays().await;
    assert_eq!(*sh.applied_relays.lock().await, relay_urls("https://127.0.0.1:17400/"));
    sh.apply_admin_config(from, "clear_relays=1\npublic_relays=0").await.unwrap();
    sh.sync_relays().await;
    assert!(sh.applied_relays.lock().await.is_empty());
    assert!(!sh.st.lock().unwrap().settings.primary);

    // An unreadable profile cannot be merged. Reject the remote write without
    // changing the live name, LAN visibility, relay routing or the file itself.
    let profile = dir.join("settings.txt");
    std::fs::write(&profile, [0xff]).unwrap();
    let before = sh.st.lock().unwrap().settings.clone();
    let request = format!("name=rejected\nlan_visible=1\nrelay={group}\nrelay_primary=1");
    let reply = sh.handle_admin(from, proto::ADMIN_SET_CONFIG, request).await;
    let Msg::AdminResp { ok: false, payload } = reply else { panic!("failed settings save must reject the request"); };
    assert_eq!(payload, crate::i18n::tr("远程设置保存失败", "Failed to save remote settings"));
    assert_eq!(sh.st.lock().unwrap().settings, before);
    assert!(!*sh.lan_visibility.borrow());
    assert!(sh.applied_relays.lock().await.is_empty());
    assert_eq!(std::fs::read(&profile).unwrap(), [0xff]);
    node.stop().await;
    std::fs::remove_dir_all(dir).unwrap();
}

fn ensure_admin_write(st: &St, from: EndpointId, unlocked: impl FnOnce() -> bool) -> Result<()> {
    hosting::check_access(st, &from, Access::AdminWrite, unlocked).map_err(|_| anyhow!("{}", crate::i18n::tr(
        "无权限：设备授权已撤销或锁屏策略禁止远程管理",
        "Remote management denied: device permission revoked or screen lock policy",
    )))
}

#[cfg(windows)]
fn check_update_idle(terms: usize, files: usize, controller: Option<EndpointId>, from: EndpointId, privacy_busy: bool) -> Result<()> {
    use crate::i18n::tr;
    if terms != 0 || files != 0 {
        return Err(anyhow!("{}", tr("设备正忙：终端或文件会话仍在使用", "Device busy: terminal or file session active")));
    }
    if privacy_busy {
        return Err(anyhow!("{}", tr("设备正忙：隐私屏正在使用或恢复", "Device busy: privacy screen in use or restoring")));
    }
    if controller.is_some_and(|id| id != from) {
        return Err(anyhow!("{}", tr("设备正忙：其他设备正在控制", "Device busy: another controller is connected")));
    }
    Ok(())
}

#[cfg(all(test, windows))]
#[test]
fn update_only_interrupts_requesters_own_desktop() {
    let me = iroh::SecretKey::from_bytes(&[11; 32]).public();
    let other = iroh::SecretKey::from_bytes(&[12; 32]).public();
    assert!(check_update_idle(0, 0, None, me, false).is_ok());
    assert!(check_update_idle(0, 0, Some(me), me, false).is_ok());
    assert!(check_update_idle(1, 0, Some(me), me, false).is_err());
    assert!(check_update_idle(1, 0, None, me, false).is_err());
    assert!(check_update_idle(0, 1, None, me, false).is_err());
    assert!(check_update_idle(0, 1, Some(me), me, false).is_err());
    assert!(check_update_idle(0, 0, Some(other), me, false).is_err());
    assert!(check_update_idle(0, 0, None, me, true).is_err());
    assert!(check_update_idle(0, 0, Some(me), me, true).is_err());
}

#[cfg(win_mac_desktop)]
fn format_driver_state(s: &crate::vdisplay::DriverState) -> (&'static str, String) {
    match s {
        crate::vdisplay::DriverState::Installed => ("installed", String::new()),
        crate::vdisplay::DriverState::NotInstalled => ("not_installed", String::new()),
        crate::vdisplay::DriverState::Installing => ("installing", String::new()),
        crate::vdisplay::DriverState::Failed(msg) => ("failed", msg.replace(['\t', '\r', '\n'], " ")),
    }
}

#[cfg(win_mac_desktop)]
fn format_vdisp_row(d: &crate::vdisplay::VirtualDisplayInfo) -> String {
    let (src_kind, src_name) = match &d.source {
        crate::vdisplay::DisplaySource::Local => ("local", String::new()),
        crate::vdisplay::DisplaySource::Remote { peer_name, .. } => {
            ("remote", peer_name.replace(['\t', '\r', '\n'], " "))
        }
    };
    let expires = d.expires_in_secs().map(|s| s.to_string()).unwrap_or_default();
    format!(
        "vdisp\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
        d.slot,
        d.id,
        d.device_name,
        d.width,
        d.height,
        d.hz,
        d.dpi_percent,
        d.kind.as_str(),
        src_kind,
        src_name,
        expires,
    )
}

/// Writes one `dev` line of the snapshot directly into `out`.
fn write_row(
    out: &mut String,
    id: &EndpointId,
    saved: Option<&store::Device>,
    p: Option<&Peer>,
    listed: bool,
    auto: bool,
    name: &str,
) {
    use std::fmt::Write;
    let (status_tag, refused, rtt, path) = match p.map_or(Status::Checking, |p| p.status) {
        Status::Checking => ("checking", None, 0.0, 0),
        Status::Online { rtt_ms, path } => ("online", None, rtt_ms, path.code()),
        Status::Offline => ("offline", None, 0.0, 0),
        Status::Unreachable => ("unreachable", None, 0.0, 0),
        Status::Refused(r) => ("refused:", Some(r), 0.0, 0),
    };
    let met = match p.and_then(|p| p.met) {
        Some(Met::Lan) => "lan",
        Some(Met::Code) => "code",
        Some(Met::Room) => "room",
        None => "-",
    };
    let lan = p.is_some_and(|p| p.on_lan()) as u8;
    let ask = match p.map_or(Ask::None, |p| p.ask) {
        Ask::Out => "out",
        Ask::In => "in",
        Ask::None => "-",
    };
    let phone = (saved.is_some_and(|d| d.phone) || p.is_some_and(|p| p.phone)) as u8;
    let form = p
        .map(|p| p.form)
        .filter(|&f| f != proto::FORM_UNKNOWN)
        .or_else(|| saved.map(|d| d.form))
        .unwrap_or(proto::FORM_UNKNOWN);
    fn field(s: &str) -> &str { if s.contains(['\t', '\r', '\n']) { "" } else { s } }
    let name = field(name);
    let version = field(p.map_or("", |p| p.version.as_str()));
    let platform = p
        .map(|p| p.platform)
        .filter(|&platform| platform != proto::PLATFORM_PC)
        .or_else(|| saved.map(|d| d.platform))
        .unwrap_or(proto::PLATFORM_PC);
    let _ = write!(out, "dev\t{id}\t{}\t{}\t{met}\t{status_tag}", listed as u8, auto as u8);
    if let Some(r) = refused {
        let _ = write!(out, "{r}");
    }
    let group = field(saved.map_or("", |d| d.group.as_str()));
    let _ = writeln!(out, "\t{rtt:.1}\t{path}\t{lan}\t{name}\t{ask}\t{phone}\t{form}\t{version}\t{platform}\t{group}");
}

/// The pipe the lobby uses to reach the node in the service's helper.
pub const PIPE: &str = r"\\.\pipe\remote-control-node";

/// The pipe of a node without the service (in the lobby or `host`) in
/// Windows session `session`, for `remote-control ctl`.
fn user_pipe(session: u32) -> String {
    format!(r"\\.\pipe\remote-control-node-s{session}")
}

#[cfg(win_mac_desktop)]
impl Node {
    /// The local IPC pipe/socket name for a non-service node in the current session.
    pub(crate) fn current_user_pipe() -> String {
        user_pipe(my_session())
    }
}

/// `RC_NODE_PIPE` (tests): a second node with its own device key next to
/// the usual one serves, and `ctl` calls, only this pipe.
fn test_pipe() -> Option<String> {
    std::env::var("RC_NODE_PIPE").ok().filter(|p| !p.is_empty())
}

#[cfg(windows)]
pub(super) fn my_session() -> u32 {
    let mut s = 0u32;
    unsafe {
        let _ = windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(
            windows::Win32::System::Threading::GetCurrentProcessId(),
            &mut s,
        );
    }
    s
}

/// Unix: one node per user; the user id names its socket.
#[cfg(unix)]
fn my_session() -> u32 {
    unsafe { libc::getuid() }
}

#[cfg(target_os = "linux")]
pub(super) fn listen() -> Result<crate::pipe::Listener> {
    let name = test_pipe().unwrap_or_else(|| user_pipe(my_session()));
    crate::pipe::listen(&name)
}

#[cfg(win_mac_desktop)]
/// Serves `node.request` on its pipe: the service's to the user signed in
/// on the helper's session, else this session's to this user only.
pub fn serve_pipe(node: &Node) {
    let n = node.clone();
    let (name, access) = if let Some(p) = test_pipe() {
        (p, crate::pipe::Access::Owner)
    } else if node.sh.opts.service {
        (PIPE.to_string(), crate::pipe::Access::SessionUser)
    } else {
        (user_pipe(my_session()), crate::pipe::Access::Owner)
    };
    let r = std::thread::Builder::new().name("node-pipe".into()).spawn(move || {
        let r = crate::pipe::serve(&name, access, move |req| n.request(req));
        log!("node pipe {name}: {r:?}");
    });
    if let Err(e) = r {
        log!("node pipe thread: {e}");
    }
}

// Allow the node's bounded network/driver operations to deliver their authoritative
// response rather than reporting an IPC timeout on an operation still running.
pub(crate) fn request_timeout(req: &str, default: Duration) -> Duration {
    let seconds = match req.split('\t').next().unwrap() {
        "wait-snapshot" => 4,
        "admin-trigger-update" => 200,
        "admin-check-update" | "admin-get-config" | "admin-set-config" | "prepare-update" => 30,
        "code" | "batch-code" | "batch-code-reuse" | "batch-revoke" | "revoke" |
        "paste" | "allow-batch" | "relay-claim" | "relay-use" | "vdisplay-install" | "vdisplay-uninstall" |
        "vdisplay-add" | "vdisplay-close" => 60,
        _ => 0,
    };
    default.max(Duration::from_secs(seconds))
}

/// One request to the running node: the service's, else the one in this
/// session (or, from a session without a desktop such as ssh, the console's).
pub fn call(req: &str) -> Result<String> {
    let wait = request_timeout(req, Duration::from_secs(2));
    if let Some(p) = test_pipe() {
        return crate::pipe::call(&p, req, wait);
    }
    match crate::pipe::call(PIPE, req, wait) {
        Ok(a) => return Ok(a),
        #[cfg(windows)]
        Err(e) if e.is::<crate::pipe::Connected>() => return Err(e),
        Err(_) => {}
    }
    #[allow(unused_mut)]
    let mut sessions = vec![my_session()];
    #[cfg(windows)]
    {
        let console = unsafe { windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId() };
        if !sessions.contains(&console) {
            sessions.push(console);
        }
    }
    let mut last = anyhow!("no remote-control is running");
    for s in sessions {
        match crate::pipe::call(&user_pipe(s), req, wait) {
            Ok(a) => return Ok(a),
            #[cfg(windows)]
            Err(e) if e.is::<crate::pipe::Connected>() => return Err(e),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// One request to the node whose settings are this user's: the service's,
/// else the one in this Windows session, never another session's.
#[cfg(win_mac_desktop)]
pub fn call_here(req: &str) -> Result<String> {
    call_here_with_wait(req, request_timeout(req, Duration::from_secs(2)))
}

/// Like [`call_here`], with a custom pipe connect/reply timeout.
#[cfg(win_mac_desktop)]
pub fn call_here_with_wait(req: &str, wait: Duration) -> Result<String> {
    if let Some(p) = test_pipe() {
        return crate::pipe::call(&p, req, wait);
    }
    match crate::pipe::call(PIPE, req, wait) {
        Ok(a) => Ok(a),
        #[cfg(windows)]
        Err(e) if e.is::<crate::pipe::Connected>() => Err(e),
        Err(_) => crate::pipe::call(&user_pipe(my_session()), req, wait),
    }
}
