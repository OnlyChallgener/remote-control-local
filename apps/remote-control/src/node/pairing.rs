use super::*;

#[cfg(windows)]
pub(super) const LOCAL_PLATFORM: u8 = proto::PLATFORM_WINDOWS;
#[cfg(target_os = "macos")]
pub(super) const LOCAL_PLATFORM: u8 = proto::PLATFORM_MACOS;
#[cfg(target_os = "linux")]
pub(super) const LOCAL_PLATFORM: u8 = proto::PLATFORM_LINUX;
#[cfg(win_mac_desktop)]
use super::hosting::{lan_consent_expired, lan_visibility_changed, should_prompt_remember_popup};
#[cfg(win_mac_desktop)]
use super::state::LOBBY_GONE;

/// Connected only through a public relay for this long: "cannot get through".
const UNREACHABLE_AFTER: Duration = Duration::from_secs(10);

pub(super) fn public_wan_socket(a: SocketAddr) -> bool {
    a.port() != 0 && match a {
        SocketAddr::V4(sa) => {
            let ip = sa.ip();
            !ip.is_private() && !ip.is_loopback() && !ip.is_link_local() && !ip.is_documentation()
                && !matches!(ip.octets(), [0 | 224..=255, ..] | [100, 64..=127, ..] | [192, 0, 0, _]
                    | [192, 88, 99, _] | [198, 18..=19, ..])
        }
        SocketAddr::V6(sa) => {
            let s = sa.ip().segments();
            sa.scope_id() == 0 && net::is_public_v6(sa.ip())
                && !matches!((s[0], s[1]), (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0xfff))
        }
    }
}

pub(super) fn bounded_wan_candidates(addrs: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    for a in addrs {
        if public_wan_socket(a) && !out.contains(&a) {
            out.push(a);
            if out.len() == proto::MAX_MEET_WAN_CANDIDATES { break; }
        }
    }
    out
}

/// Only for dial-live-wan. The current selected path is independent of the
/// last hello's lifetime, but neither source may introduce a new WAN IP.
pub(super) fn fresh_wan_hints(st: &St, id: &EndpointId) -> Vec<SocketAddr> {
    let Some(d) = st.store.get(id).filter(|d| !d.tell) else { return Vec::new() };
    let Some(p) = st.peers.get(id) else { return Vec::new() };
    let Some(active) = p.conn.as_ref() else { return Vec::new() };
    if active.remote_id() != *id || active.close_reason().is_some() { return Vec::new(); }

    let hints = p.wan_hints.as_ref().filter(|h|
        h.received.elapsed() < MEET_WAN_HINT_TTL
            && h.source.upgrade().is_some_and(|source| source.stable_id() == active.stable_id())
    ).map_or(&[][..], |h| h.addrs.as_slice());
    live_wan_candidates(&d.addrs, net::direct_addr(active), hints)
}

pub(super) fn live_wan_candidates(
    saved: &[SocketAddr], selected: Option<SocketAddr>, hints: &[SocketAddr],
) -> Vec<SocketAddr> {
    bounded_wan_candidates(selected.into_iter().chain(hints.iter().copied())
        .filter(|a| saved.iter().any(|s| s.ip() == a.ip())))
}

impl Shared {
    /// Where `id` stands in this computer's device list, for its hello or
    /// welcome (`meet::EVENT_*`).
    pub(super) fn wish(&self, st: &St, id: &EndpointId) -> u8 {
        let p = st.peers.get(id);
        let saved = st.store.get(id);
        p.map_or(Ask::None, |p| p.ask).wish(
            st.store.is_forgotten(id),
            saved.is_some(),
            saved.is_some_and(|d| d.tell),
            p.is_some_and(|p| p.say_no),
        )
    }

    /// `id` and this computer remember each other now: in the device list as
    /// a trusted device. `tell`: it does not list this computer yet.
    pub(super) fn befriend(self: &Arc<Self>, st: &mut St, id: EndpointId, tell: bool) {
        let name = st.peers.get(&id).map(|p| p.name.clone()).unwrap_or_default();
        let phone = st.peers.get(&id).map(|p| p.phone);
        let platform = st.peers.get(&id).map_or(proto::PLATFORM_PC, |p| p.platform);
        let form = st.peers.get(&id).map(|p| p.form).unwrap_or(proto::FORM_UNKNOWN);
        let d = st.store.add(id);
        if d.name.is_empty() {
            d.name = name;
        }
        if let Some(phone) = phone {
            d.phone = phone;
        }
        if platform != proto::PLATFORM_PC { d.platform = platform; }
        if form != proto::FORM_UNKNOWN {
            d.form = form;
        }
        d.tell = tell;
        if let Some(p) = st.peers.get_mut(&id) {
            p.ask = Ask::None;
            p.say_no = false;
        }
        self.save(st);
        log!("{} and this computer remember each other now (trusted)", id.fmt_short());
        self.ensure(st, id);
    }

    /// What `id` said it is in its hello or welcome (`proto::PLATFORM_*` and optional `proto::FORM_*`),
    /// on every meet connection: kept with it and in the device list, so the
    /// guest list for this computer's relay tells desktops/laptops/phones/tablets apart.
    pub(super) fn said_platform(&self, st: &mut St, id: &EndpointId, platform: u8, raw_form: u8) {
        let form = proto::normalize_form(platform, raw_form);
        let phone = proto::is_mobile(platform, form);
        if let Some(p) = st.peers.get_mut(id) {
            p.phone = phone;
            p.platform = platform;
            if form != proto::FORM_UNKNOWN {
                p.form = form;
            }
        }
        let dirty = match st.store.get_mut(id) {
            Some(d) => {
                let mut changed = false;
                if platform != proto::PLATFORM_PC && d.platform != platform {
                    d.platform = platform;
                    changed = true;
                }
                if d.phone != phone {
                    d.phone = phone;
                    changed = true;
                }
                if form != proto::FORM_UNKNOWN && d.form != form {
                    d.form = form;
                    changed = true;
                }
                changed
            }
            None => false,
        };
        if dirty {
            self.save(st);
        }
    }

    /// What `from` said of this computer's place in its list, in a hello or
    /// a welcome: remembering takes both sides (`devices-and-relay.md` 3.3).
    pub(super) fn heard(self: &Arc<Self>, st: &mut St, from: EndpointId, event: u8) {
        let listed = st.store.get(&from).is_some();
        let ask = st.peers.get(&from).map_or(Ask::None, |p| p.ask);
        let refusing = st.peers.get(&from).is_some_and(|p| p.say_no);
        let name = self.shown_name(st, &from);
        match ask.heard(event, listed, refusing) {
            Remember::Tell => {
                if let Some(d) = st.store.get_mut(&from)
                    && !d.tell
                {
                    d.tell = true;
                    self.save(st);
                    self.ensure(st, from);
                }
            }
            Remember::Accept => {
                self.befriend(st, from, event == meet::EVENT_ASK);
                let text = if crate::i18n::is_en() {
                    if event == meet::EVENT_ASK {
                        format!("You and \"{name}\" remembered each other")
                    } else {
                        format!("\"{name}\" agreed; you remembered each other")
                    }
                } else if event == meet::EVENT_ASK {
                    format!("已和「{name}」互相记住")
                } else {
                    format!("「{name}」同意了，已互相记住")
                };
                self.notice(st, text);
            }
            Remember::Prompt => {
                if let Some(p) = st.peers.get_mut(&from) {
                    p.ask = Ask::In;
                    log!("{} ({name}) asks to remember each other", from.fmt_short());
                }
                #[cfg(win_mac_desktop)]
                let lobby_ui_visible = st.lobby_seen.is_some_and(|t| t.elapsed() < LOBBY_GONE);
                #[cfg(win_mac_desktop)]
                if !cfg!(test)
                    && should_prompt_remember_popup(lobby_ui_visible, st.asking.is_some(), desktop::user_desktop_shown())
                {
                    st.asking = Some(name.clone());
                    let sh = Arc::clone(self);
                    let req_name = name.clone();
                    let mut visibility = st.peers.get(&from).filter(|p| p.met == Some(Met::Lan))
                        .map(|_| self.lan_visibility.subscribe());
                    self.rt.spawn(async move {
                        let mut asking = consent::ask(&req_name, Kind::Remember, ASK_WAIT);
                        let answer = tokio::select! {
                            a = &mut asking.rx => a.unwrap_or(Answer::Cancelled),
                            _ = lan_visibility_changed(&mut visibility) => {
                                asking.cancel();
                                Answer::Cancelled
                            }
                            _ = tokio::time::sleep(ASK_WAIT + Duration::from_secs(2)) => {
                                asking.cancel();
                                Answer::NoAnswer
                            }
                        };
                        log!("headless remember answer for {req_name}: {answer:?}");
                        {
                            let mut st = sh.st.lock().unwrap();
                            if st.asking.as_deref() == Some(req_name.as_str()) {
                                st.asking = None;
                            }
                            let still_pending = !lan_consent_expired(st.settings.lan_visible, visibility.as_ref())
                                && st.store.get(&from).is_none() && st.peers.get(&from).is_some_and(|p| p.ask == Ask::In);
                            if still_pending {
                                match answer {
                                    Answer::Allow | Answer::AllowAlways => sh.befriend(&mut st, from, true),
                                    Answer::Deny => {
                                        if let Some(p) = st.peers.get_mut(&from) {
                                            p.ask = Ask::None;
                                            p.say_no = true;
                                        }
                                        sh.ensure(&mut st, from);
                                    }
                                    // Timeout / missed popup: keep `Ask::In` pending for the lobby
                                    // UI without sending EVENT_NO, so batch-deployed hosts are not
                                    // rejected when nobody is at the controller screen.
                                    Answer::NoAnswer | Answer::Cancelled => {}
                                }
                            }
                        }
                        sh.changed();
                    });
                }
            }
            Remember::Declined => {
                if let Some(p) = st.peers.get_mut(&from) {
                    p.ask = Ask::None;
                }
                if let Some(p) = st.peers.get_mut(&from) { p.wan_hints = None; }
                let auto_allowed = st.store.get(&from).is_some_and(|d| d.auto_accept);
                if auto_allowed {
                    // Preserve pre-authorized ("My PC" / deploy.toml `allow`) entries
                    // even if the peer declined a remember prompt; only stop pushing
                    // EVENT_REMEMBER. Explicit removal still goes through revoke/forget.
                    if let Some(d) = st.store.get_mut(&from)
                        && d.tell
                    {
                        d.tell = false;
                        self.save(st);
                    }
                    log!(
                        "{} ({name}) declined remember prompt; keeping local auto-accept authorization",
                        from.fmt_short()
                    );
                } else if ask == Ask::Out || listed {
                    log!("{} ({name}) did not agree to remember each other", from.fmt_short());
                    if listed && st.store.remove(&from) {
                        self.save(st);
                    }
                    let msg = if crate::i18n::is_en() {
                        format!("\"{name}\" declined")
                    } else {
                        format!("「{name}」没有同意")
                    };
                    self.notice(st, msg);
                }
            }
            Remember::Forget => {
                let mut had = st.store.get(&from).is_some();
                if st.store.devices.iter().any(|d| d.id == from) {
                    st.store.remove(&from);
                    self.save(st);
                }
                if let Some(p) = st.peers.get_mut(&from) {
                    had |= p.met.is_some();
                    p.lan = None;
                    p.met = None;
                    p.wan_hints = None;
                    p.ask = Ask::None;
                    p.say_no = false;
                    p.wake.notify_one();
                }
                if had {
                    let msg = if crate::i18n::is_en() {
                        format!("\"{name}\" removed this computer")
                    } else {
                        format!("「{name}」把这台电脑删除了")
                    };
                    self.notice(st, msg);
                }
                self.revoke_file_offers(st, from);
            }
            Remember::Ignore => {}
        }
    }

    fn local_meet_wan(&self, st: &St, id: &EndpointId, regular: bool) -> Vec<SocketAddr> {
        if !regular || st.store.get(id).is_none_or(|d| d.tell) { return Vec::new(); }
        let ep = self.ep();
        let addr = ep.addr();
        let report = ep.net_report().get();
        // Prefer current QAD mappings, not a stale report after a network change.
        let observed = report.as_ref().into_iter().flat_map(|r| {
            [r.global_v4.map(SocketAddr::V4), r.global_v6.map(SocketAddr::V6)].into_iter().flatten()
        }).filter(|sa| addr.ip_addrs().any(|current| current == sa));
        bounded_wan_candidates(observed.chain(addr.ip_addrs().copied()))
    }

    /// Only a port refresh, never a license to try a new WAN IP. A listed
    /// entry can include a user-supplied address, not only validated paths.
    pub(super) fn receive_meet_wan(&self, st: &mut St, conn: &Connection, advertised: Vec<SocketAddr>) {
        let id = conn.remote_id();
        let Some(device) = st.store.get(&id).filter(|d| !d.tell) else { return };
        let Some(p) = st.peers.get_mut(&id) else { return };
        if conn.close_reason().is_some() || p.conn.as_ref().is_some_and(|other|
            other.stable_id() != conn.stable_id() && other.close_reason().is_none()) {
            return;
        }
        let addrs = bounded_wan_candidates(advertised.into_iter()
            .filter(|a| device.addrs.iter().any(|old| old.ip() == a.ip())));
        let old = p.wan_hints.as_ref().filter(|h|
            h.source.upgrade().is_some_and(|c| c.stable_id() == conn.stable_id()));
        if old.is_none() && addrs.is_empty() { return; }
        // Track the actual probe, not just the last hello: if a new mapping arrived
        // during cooldown or before Public was selected, the next hello can still try it.
        let mut last_probe = old.and_then(|h| h.last_probe.clone());
        if !addrs.is_empty() && conn.side().is_client()
            && last_probe.as_ref().is_none_or(|(t, tried)| t.elapsed() >= Duration::from_secs(3) && *tried != addrs)
            && net::selected_path_kind_rtt(conn).0 == PathKind::Public && !net::has_direct_path(conn)
        {
            let ep = self.ep();
            for &a in &addrs { ep.try_direct_addr(id, a); }
            last_probe = Some((Instant::now(), addrs.clone()));
        }
        p.wan_hints = Some(MeetWanHints { source: conn.weak_handle(), received: Instant::now(), last_probe, addrs });
    }

    pub(super) fn clear_pending(&self, st: &mut St, id: &EndpointId) -> Result<bool> {
        if !st.pending_enrolls.entries.contains_key(id) { return Ok(false); }
        let mut next = st.pending_enrolls.clone();
        next.remove(id);
        next.save(&crate::batch::pending_path(&self.opts.key))?;
        st.pending_enrolls = next;
        Ok(true)
    }

    // Only called for the authenticated reply to the exact BatchEnroll request.
    pub(super) fn confirm_pending(&self, st: &mut St, id: EndpointId) -> Result<()> {
        let code = st.pending_enrolls.code(&id).context("no pending enrollment")?;
        let addrs = code.addrs.clone();
        let relays: Vec<RelayUrl> = match &code.find {
            Find::Relay(urls) => urls.iter().filter(|u| st.settings.public_relays || net::public_index(u).is_none()).cloned().collect(),
            Find::Public(n) if st.settings.public_relays => net::public_relay(*n).into_iter().collect(),
            _ => vec![],
        };
        let previous = st.store.devices.iter().find(|d| d.id == id).cloned();
        let d = st.store.add(id);
        d.auto_accept = true;
        d.tell = false;
        for a in addrs { if !d.addrs.contains(&a) { d.addrs.push(a); } }
        for u in relays { if !d.relays.contains(&u) { d.relays.push(u); } }
        if let Err(e) = st.store.save() {
            st.store.remove(&id);
            if let Some(d) = previous { st.store.devices.push(d); }
            return Err(e);
        }
        self.clear_pending(st, &id)?;
        Ok(())
    }

    pub(super) fn hello(&self, st: &St, id: &EndpointId) -> (Msg, u8) {
        if let Some(token) = st.pending_enrolls.get(id) {
            return (
                Msg::BatchEnroll {
                    name: st.settings.shown_name(),
                    home: url_list(&self.home_list(st)),
                    token,
                    platform: LOCAL_PLATFORM,
                    form: discovery::local_device_form(),
                    version: crate::release::APP_VERSION.to_string(),
                },
                meet::EVENT_NONE,
            );
        }
        let event = self.wish(st, id);
        let home = url_list(&self.home_list(st));
        let token = st.peers.get(id).and_then(|p| p.token);
        (
            Msg::MeetHi {
                name: st.settings.shown_name(),
                home,
                token,
                event: if event == meet::EVENT_NONE && token.is_none() && super::hosting::has_file_offers(self, st, *id) {
                    meet::EVENT_FILES_PENDING
                } else { event },
                platform: LOCAL_PLATFORM,
                form: discovery::local_device_form(),
                version: crate::release::APP_VERSION.to_string(),
                direct_wan_candidates: self.local_meet_wan(st, id, event == meet::EVENT_NONE && token.is_none()),
            },
            event,
        )
    }

    fn save_peer_details(&self, st: &mut St, id: &EndpointId, name: String, home: Vec<RelayUrl>) {
        let Some(d) = st.store.get_mut(id) else { return };
        // A non-empty local name may be a user-assigned alias.
        let set_name = d.name.is_empty() && !name.is_empty();
        let set_home = !home.is_empty() && d.relays != home;
        if set_name { d.name = name; }
        if set_home { d.relays = home; }
        if set_name || set_home { self.save(st); }
    }

    /// Status of a connected device from its connection's selected path.
    pub(super) fn path_status(&self, st: &mut St, id: &EndpointId) {
        let Some(p) = st.peers.get_mut(id) else { return };
        let Some(conn) = &p.conn else { return };
        let (kind, shown_rtt) = p.rtt_filter.sample(net::selected_path_sample(conn));
        let stuck = if kind == PathKind::Public && !net::has_direct_path(conn) {
            p.public_since.get_or_insert_with(Instant::now).elapsed() > UNREACHABLE_AFTER
        } else {
            p.public_since = None;
            false
        };
        p.status = if stuck { Status::Unreachable } else { Status::Online { rtt_ms: shown_rtt, path: kind } };
        let direct = net::direct_addr(conn).filter(|a| !a.ip().to_canonical().is_loopback());
        if direct.is_some() {
            p.reached_at = direct;
        }
        // A listed device: remember where it was reached directly (at most one
        // latest entry per bucket: LAN IPv4, WAN IPv4, IPv6).
        if let Some(a) = direct
            && let Some(d) = st.store.get_mut(id)
            && net::remember_direct_addr(&mut d.addrs, a)
        {
            self.save(st);
        }
    }

    /// Drops stale cached direct addresses for `id` after an active QUIC
    /// handshake abort (e.g. `CRYPTO_ERROR 120` from an unrelated QUIC service
    /// on an expired IP) while preserving any fresh live LAN discovery address.
    pub(super) fn purge_cached_addrs(&self, st: &mut St, id: &EndpointId, tried: Option<&[SocketAddr]>) -> bool {
        let live = st.peers.get(id).and_then(|p| p.conn.as_ref()).and_then(net::direct_addr);
        let keep = |a: &SocketAddr| tried.is_some_and(|old| Some(*a) == live || !old.contains(a));
        let mut dirty = false;
        if let Some(d) = st.store.get_mut(id) {
            let count = d.addrs.len();
            d.addrs.retain(keep);
            dirty = count != d.addrs.len();
        }
        let mut changed = dirty;
        if let Some(p) = st.peers.get_mut(id) {
            let count = p.view_hints.len() + p.code_addrs.len();
            p.view_hints.retain(|(a, _)| keep(a));
            p.code_addrs.retain(keep);
            changed |= count != p.view_hints.len() + p.code_addrs.len();
            changed |= p.reached_at.take_if(|a| !keep(a)).is_some();
        }
        if dirty { self.save(st); }
        changed
    }

    /// `event`: where this computer stands in its list (see `heard`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn welcomed(self: &Arc<Self>, st: &mut St, id: &EndpointId, conn: &Connection, name: String, home: String, sent: u8, event: u8, platform: u8, form: u8, version: String) {
        if sent == meet::EVENT_FORGET {
            // Re-added (e.g. a freshly pasted connection code) while this delete
            // was in flight: keep the new peer state intact.
            if !st.store.is_forgotten(id) {
                return;
            }
            log!("{} knows it was deleted here", id.fmt_short());
            st.store.remove(id);
            self.save(st);
            if let Some(p) = st.peers.get_mut(id) {
                p.lan = None;
                p.met = None;
                p.conn = None;
                p.since = None;
                p.status = Status::Offline;
            }
            return;
        }
        let name = clean(&name);
        let home = relay_urls(&home);
        self.said_platform(st, id, platform, form);
        if let Some(p) = st.peers.get_mut(id) {
            // Met: the code has done its work. Shown again after the other side
            // forgot this computer, it would only read as a void code.
            p.token = None;
            p.invite = None;
            if !name.is_empty() {
                p.name = name.clone();
            }
            if !home.is_empty() {
                p.home = home.clone();
            }
            if !version.is_empty() {
                p.version = version;
            }
            if p.conn.as_ref().is_none_or(|c| c.stable_id() != conn.stable_id()) {
                p.conn = Some(conn.clone());
                p.rtt_filter.reset();
                p.public_since = None;
                p.since = Some(Instant::now());
            }
        }
        match sent {
            meet::EVENT_REMEMBER => {
                if let Some(d) = st.store.get_mut(id) {
                    d.tell = false;
                }
                self.save(st);
            }
            meet::EVENT_NO => {
                if let Some(p) = st.peers.get_mut(id) {
                    p.say_no = false;
                }
            }
            _ => {}
        }
        self.heard(st, *id, event);
        self.save_peer_details(st, id, name, home);
        self.path_status(st, id);
    }

    pub(super) fn refused(&self, st: &mut St, id: &EndpointId, reason: u8, sent: u8) {
        log!("{} refused: {}", id.fmt_short(), meet::refusal_text(reason));
        let name = self.shown_name(st, id);
        if sent == meet::EVENT_FORGET {
            if !st.store.is_forgotten(id) { return; }
            st.store.remove(id);
            self.save(st);
        }
        match reason {
            meet::REFUSE_FORGOTTEN => {
                if st.store.remove(id) {
                    self.save(st);
                    let msg = if crate::i18n::is_en() {
                        format!("\"{name}\" removed this PC")
                    } else {
                        format!("「{name}」已将本机从设备列表移除")
                    };
                    self.notice(st, msg);
                }
                if let Some(p) = st.peers.get_mut(id) {
                    p.met = None;
                }
                self.revoke_file_offers(st, *id);
            }
            meet::REFUSE_CODE_EXPIRED | meet::REFUSE_CODE_USED | meet::REFUSE_CODE_UNKNOWN => {
                let prefix = crate::i18n::tr("连接失败：", "Connection failed: ");
                self.notice(st, format!("{prefix}{}", meet::refusal_text(reason)));
                if let Some(p) = st.peers.get_mut(id) {
                    p.token = None;
                    if p.met == Some(Met::Code) {
                        p.met = None;
                    }
                }
            }
            meet::REFUSE_BATCH_EXPIRED | meet::REFUSE_BATCH_FULL | meet::REFUSE_BATCH_INVALID => {
                let prefix = crate::i18n::tr("批量注册失败：", "Batch enrollment failed: ");
                self.notice(st, format!("{prefix}{}", meet::refusal_text(reason)));
            }
            _ => {
                if st.store.get(id).is_none()
                    && let Some(p) = st.peers.get_mut(id)
                {
                    // A LAN device that does not take strangers now (its window is closed).
                    p.met = None;
                }
            }
        }
        if let Some(p) = st.peers.get_mut(id) {
            p.status = Status::Refused(reason);
            p.conn = None;
            p.since = None;
        }
    }

    /// Whether a hello from `id` is welcome without a code: it is in the
    /// device list, or it was met while the lobby is open.
    pub(super) fn knows(&self, st: &St, id: &EndpointId) -> bool {
        st.store.get(id).is_some()
            || st.peers.get(id).is_some_and(|p| match p.met {
                Some(Met::Code) => self.lobby_open(st),
                Some(Met::Lan) => self.lan_open(st) && p.lan_active(),
                Some(Met::Room) => self.easytier_has_peer(*id),
                None => false,
            })
    }

    /// The answer to a hello from `from` (see `meet`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn on_hi(self: &Arc<Self>, from: EndpointId, conn: &Connection, name: String, home: String, token: Option<[u8; 8]>, event: u8, platform: u8, form: u8, version: String, direct_wan_candidates: Vec<SocketAddr>) -> Msg {
        let mut st = self.st.lock().unwrap();
        // Capture the trust state before heard() can add a device. No disclosure on pairing,
        // forgetting or refusal, even if the response itself says EVENT_NONE.
        let regular = matches!(event, meet::EVENT_NONE | meet::EVENT_FILES_PENDING) && token.is_none() && conn.remote_id() == from
            && st.store.get(&from).is_some_and(|d| !d.tell);
        let welcome = |st: &St, event: u8| Msg::MeetWelcome {
            name: st.settings.shown_name(),
            home: url_list(&self.home_list(st)),
            event: if event == meet::EVENT_NONE && token.is_none() && super::hosting::has_file_offers(self, st, from) {
                meet::EVENT_FILES_PENDING
            } else { event },
            platform: LOCAL_PLATFORM,
            form: discovery::local_device_form(),
            version: crate::release::APP_VERSION.to_string(),
            direct_wan_candidates: self.local_meet_wan(st, &from, regular && event == meet::EVENT_NONE),
        };
        let name = clean(&name);
        if event == meet::EVENT_FORGET && token.is_none() {
            if !self.lan_open(&st) && !self.knows(&st, &from) && !st.store.is_forgotten(&from) {
                return Msg::MeetRefuse { reason: meet::REFUSE_UNKNOWN };
            }
            log!("{} deleted this computer: deleting it too", from.fmt_short());
            let shown = self.shown_name(&st, &from);
            let mut had = st.store.get(&from).is_some();
            if st.store.devices.iter().any(|d| d.id == from) {
                st.store.remove(&from);
                self.save(&mut st);
                self.revoke_file_offers(&mut st, from);
            }
            if let Some(p) = st.peers.get_mut(&from) {
                had |= p.met.is_some();
                p.lan = None;
                p.met = None;
                p.wan_hints = None;
                p.ask = Ask::None;
                p.say_no = false;
                // Its own connection ends now, not at its next status round.
                p.wake.notify_one();
            }
            if had {
                let msg = if crate::i18n::is_en() {
                    format!("\"{shown}\" removed this computer")
                } else {
                    format!("「{shown}」把这台电脑删除了")
                };
                self.notice(&mut st, msg);
            }
            let w = welcome(&st, meet::EVENT_NONE);
            drop(st);
            self.changed();
            return w;
        }
        let open = self.lobby_open(&st);
        let known = |st: &St| self.knows(st, &from);
        // A device met on the LAN or EasyTier room takes its code too: then it stays
        // when the LAN or room no longer shows it.
        let lan_met = st.peers.get(&from).is_some_and(|p| matches!(p.met, Some(Met::Lan | Met::Room)));
        if let Some(t) = token
            && st.store.get(&from).is_none()
            && (lan_met || !known(&st))
        {
            let refuse = match st.codes.iter().find(|c| c.token == t) {
                _ if !open => Some(meet::REFUSE_CODE_UNKNOWN),
                None => Some(meet::REFUSE_CODE_UNKNOWN),
                Some(c) if c.by.is_some_and(|b| b != from) => Some(meet::REFUSE_CODE_USED),
                Some(c) if c.expired() => Some(meet::REFUSE_CODE_EXPIRED),
                Some(_) => None,
            };
            if let Some(r) = refuse {
                // Welcome without it all the same when known on the LAN.
                if !known(&st) {
                    log!("{} ({name}) brought a code: refused ({})", from.fmt_short(), meet::refusal_text(r));
                    return Msg::MeetRefuse { reason: r };
                }
            } else {
                if let Some(c) = st.codes.iter_mut().find(|c| c.token == t) {
                    c.by = Some(from);
                }
                log!("{} ({name}) used a connection code", from.fmt_short());
                if st.store.is_forgotten(&from) {
                    st.store.remove(&from);
                    self.save(&mut st);
                }
                st.peers.entry(from).or_insert_with(Peer::new).met = Some(Met::Code);
            }
        }
        if st.store.is_forgotten(&from) {
            return Msg::MeetRefuse { reason: meet::REFUSE_FORGOTTEN };
        }
        if !known(&st) {
            if self.easytier_has_peer(from) {
                let p = st.peers.entry(from).or_insert_with(Peer::new);
                p.met = Some(Met::Room);
            } else {
                let lan_direct = net::lan_addr(conn);
                let lan = st.peers.get(&from).is_some_and(|p| p.on_lan()) || lan_direct.is_some();
                if !(lan && st.settings.lan_visible) {
                    return Msg::MeetRefuse { reason: meet::REFUSE_UNKNOWN };
                }
                let p = st.peers.entry(from).or_insert_with(Peer::new);
                p.met = Some(Met::Lan);
                if let Some(a) = lan_direct {
                    p.reached_at = Some(a);
                    // Or its peer task, started below, finds it off the LAN and drops it.
                    p.lan = Some((a, Instant::now()));
                }
            }
        }
        let home = relay_urls(&home);
        {
            let p = st.peers.entry(from).or_insert_with(Peer::new);
            if !name.is_empty() {
                p.name.clone_from(&name);
            }
            if !home.is_empty() {
                p.home.clone_from(&home);
            }
            if !version.is_empty() {
                p.version = version;
            }
        }
        self.said_platform(&mut st, &from, platform, form);
        self.heard(&mut st, from, event);
        self.save_peer_details(&mut st, &from, name, home);
        // Waking a connected peer task here would make the two sides' hellos wake
        // each other forever; only an idle one (not connected) needs it.
        if st.peers.get(&from).is_none_or(|p| !p.running || p.conn.is_none()) {
            self.ensure(&mut st, from);
        }
        let mine = self.wish(&st, &from);
        if mine == meet::EVENT_NO
            && let Some(p) = st.peers.get_mut(&from)
        {
            p.say_no = false;
        }
        if regular && mine == meet::EVENT_NONE {
            self.receive_meet_wan(&mut st, conn, direct_wan_candidates);
        }
        let w = welcome(&st, mine);
        drop(st);
        self.changed();
        w
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn on_batch_enroll(
        self: &Arc<Self>,
        from: EndpointId,
        name: String,
        home: String,
        token: [u8; 16],
        platform: u8,
        form: u8,
        version: String,
    ) -> Result<Msg> {
        let mut st = self.st.lock().unwrap();
        let clean_name = clean(&name);
        let refuse = |reason| Ok(Msg::MeetRefuse { reason });
        if from == self.me || st.store.is_forgotten(&from) {
            return refuse(meet::REFUSE_BATCH_INVALID);
        }
        let path = crate::batch::batch_path(&self.opts.key);
        let recover_listed = st.batch.as_ref().and_then(|b| b.in_flight).is_some_and(|id| st.store.get(&id).is_some());
        let known = st.store.get(&from).is_some();
        let Some(batch) = st.batch.as_mut() else { return refuse(meet::REFUSE_BATCH_INVALID) };
        batch.reconcile(&path, recover_listed)?;
        let newly_enrolled = match batch.try_redeem(from, &token, rc_ident::proof::unix_now()) {
            Ok(false) if !known => return refuse(meet::REFUSE_BATCH_INVALID), // deleted after successful enrollment
            Ok(newly) => newly,
            Err(reason) => return refuse(reason),
        };
        if newly_enrolled {
            batch.in_flight = Some(from);
            if let Err(e) = batch.save(&path) {
                batch.enrolled.pop();
                batch.in_flight = None;
                return Err(e);
            }
        }
        let home_urls = relay_urls(&home);
        let previous = st.store.get(&from).cloned();
        let d = st.store.add(from); // new devices require consent; do not overwrite existing manual grants or nicknames
        if d.name.is_empty() { d.name.clone_from(&clean_name); }
        if !home_urls.is_empty() { d.relays.clone_from(&home_urls); }
        if previous.as_ref() != Some(d)
            && let Err(e) = st.store.save()
        {
            st.store.remove(&from);
            if let Some(d) = previous { st.store.devices.push(d); }
            return Err(e); // no ACK: the journal repairs the incomplete reservation on the next attempt
        }
        if let Some(batch) = st.batch.as_mut() { batch.reconcile(&path, true)?; }
        {
            let p = st.peers.entry(from).or_insert_with(Peer::new);
            if !clean_name.is_empty() {
                p.name = clean_name.clone();
            }
            if !home_urls.is_empty() {
                p.home = home_urls;
            }
            if !version.is_empty() {
                p.version = version;
            }
            p.ask = Ask::None;
            p.say_no = false;
        }
        self.said_platform(&mut st, &from, platform, form);
        if st.peers.get(&from).is_none_or(|p| !p.running || p.conn.is_none()) {
            self.ensure(&mut st, from);
        }
        log!("{} ({clean_name}) batch-enrolled (newly={newly_enrolled})", from.fmt_short());
        let w = Msg::MeetWelcome {
            name: st.settings.shown_name(),
            home: url_list(&self.home_list(&st)),
            event: meet::EVENT_NONE,
            platform: LOCAL_PLATFORM,
            form: discovery::local_device_form(),
            version: crate::release::APP_VERSION.to_string(),
            direct_wan_candidates: Vec::new(),
        };
        drop(st);
        self.changed();
        Ok(w)
    }
}
