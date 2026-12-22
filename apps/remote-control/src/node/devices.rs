use super::*;
use super::relay::{relay_error, relays_of, same_relay};

/// Up to three addresses for a connection code (`target-plan` 4.3): public
/// IPv6 first, then the IPv4 of a network with a default gateway, then
/// other IPv4 (virtual LANs); never loopback, link-local, temporary IPv6 or
/// networks that only reach virtual machines on this computer.
fn code_addrs(ep: &Endpoint) -> Vec<SocketAddr> {
    let socks = ep.bound_sockets();
    let port4 = socks.iter().find(|a| a.is_ipv4()).map(|a| a.port());
    let port6 = socks.iter().find(|a| a.is_ipv6()).map(|a| a.port());
    let (mut phys_v6, mut overlay_v6, mut gw4, mut phys_other4, mut overlay4) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for i in netdev::get_interfaces() {
        if !i.is_up() || i.is_loopback() {
            continue;
        }
        let label = discovery::interface_label(&i);
        let [gw_v4, gw_v6] = discovery::gateway_families(&i);
        let is_overlay = discovery::is_overlay_or_tun_adapter(&label, i.if_type);
        if let Some(p) = port6 && !discovery::local_only_bridge(&label, gw_v6) {
            let global = i.ipv6.iter().zip(i.ipv6_addr_flags.iter().map(Some).chain(std::iter::repeat(None))).find(|(n, f)| {
                let a = n.addr();
                (a.segments()[0] & 0xe000) == 0x2000 && f.is_none_or(|f| !f.temporary && !f.deprecated && !f.tentative)
            });
            if let Some((n, _)) = global {
                let a = SocketAddr::new(IpAddr::V6(n.addr()), p);
                if is_overlay { overlay_v6.push(a) } else { phys_v6.push(a) }
            }
        }
        if let Some(p) = port4
            && !discovery::local_only_bridge(&label, gw_v4)
            && let Some(n) = i.ipv4.iter().find(|n| discovery::usable_ipv4(n.addr()))
        {
            let a = SocketAddr::new(IpAddr::V4(n.addr()), p);
            if is_overlay {
                overlay4.push(a);
            } else if gw_v4 {
                gw4.push(a);
            } else {
                phys_other4.push(a);
            }
        }
    }
    phys_v6
        .into_iter()
        .chain(gw4)
        .chain(phys_other4)
        .chain(overlay_v6)
        .chain(overlay4)
        .filter(|a| !a.ip().to_canonical().is_loopback())
        .take(rc_ident::conn_code::MAX_ADDRS)
        .collect()
}

fn code_find(mut home: Vec<RelayUrl>) -> Find {
    if let Some(n) = home.first().and_then(net::public_index) {
        return Find::Public(n);
    }
    home.retain(|u| net::public_index(u).is_none() && u.as_str().len() <= 255);
    if home.is_empty() { Find::Nowhere } else { Find::Relay(home) }
}

impl Node {
    pub(super) fn issue_code(&self) -> Result<String> {
        let (text, own) = {
            let mut st = self.sh.st.lock().unwrap();
            // A code issued while the lobby is closed cannot admit a guest.
            if !self.sh.lobby_open(&st) {
                return Err(anyhow!("{}", crate::i18n::tr(
                    "请先打开 Remote Control 大厅，再生成连接码",
                    "Open the Remote Control lobby before generating a connection code",
                )));
            }
            let mut token = [0u8; 8];
            getrandom::fill(&mut token).map_err(|e| anyhow!("random: {e}"))?;
            let find = code_find(self.sh.home_list(&st));
            let code = ConnCode { device: self.sh.me, token, find, addrs: code_addrs(&self.sh.ep()) };
            let text = code.encode();
            log!("issued a connection code ({} addresses, {:?})", code.addrs.len(), code.find);
            let expires = rc_ident::proof::unix_now() + CODE_LIFETIME.as_secs();
            st.codes.push(Issued { token, text: text.clone(), made: Instant::now(), expires, by: None });
            (text, !st.settings.relays.is_empty())
        };
        if own {
            self.sh.send_invites_now();
        }
        Ok(text)
    }

    pub(super) fn issue_batch_code(&self, ttl_hours: u64, max_devices: usize, reuse: bool) -> Result<String> {
        if !(1..=crate::batch::MAX_TTL_HOURS).contains(&ttl_hours) {
            bail!("ttl must be between 1 and {} hours", crate::batch::MAX_TTL_HOURS);
        }
        if !(1..=crate::batch::MAX_DEVICES_CAP).contains(&max_devices) {
            bail!("max-devices must be between 1 and {}", crate::batch::MAX_DEVICES_CAP);
        }
        let mut st = self.sh.st.lock().unwrap();
        let now = rc_ident::proof::unix_now();
        let recover_listed = st.batch.as_ref().and_then(|b| b.in_flight).is_some_and(|id| st.store.get(&id).is_some());
        if let Some(batch) = st.batch.as_mut() { batch.reconcile(&crate::batch::batch_path(&self.sh.opts.key), recover_listed)?; }
        let existing = st.batch.as_ref().filter(|b| reuse && b.is_usable(now));
        let token = if let Some(b) = existing { b.token } else {
            let mut fresh = [0u8; 16];
            getrandom::fill(&mut fresh).map_err(|e| anyhow!("random: {e}"))?;
            fresh
        };
        let find = code_find(self.sh.home_list(&st));
        let code = BatchCode {
            controller: self.sh.me,
            token,
            find,
            addrs: code_addrs(&self.sh.ep()),
        };
        let text = code.encode();
        if let Some(b) = existing {
            if b.code_text != text {
                let mut refreshed = b.clone();
                refreshed.code_text.clone_from(&text);
                refreshed.save(&crate::batch::batch_path(&self.sh.opts.key))?;
                st.batch = Some(refreshed);
            }
            return Ok(text);
        }
        let batch = crate::batch::ActiveBatch {
            token,
            created_at: now,
            expires_at: now + ttl_hours * 3600,
            max_devices,
            enrolled: Vec::new(),
            in_flight: None,
            code_text: text.clone(),
        };
        batch.save(&crate::batch::batch_path(&self.sh.opts.key))?;
        st.batch = Some(batch);
        log!("issued a batch enrollment code (ttl={ttl_hours}h, max_devices={max_devices}, {} addresses)", code.addrs.len());
        Ok(text)
    }

    pub(super) fn revoke_batch_code(&self) -> Result<String> {
        let mut st = self.sh.st.lock().unwrap();
        crate::batch::ActiveBatch::clear(&crate::batch::batch_path(&self.sh.opts.key))?;
        st.batch = None;
        log!("revoked active batch enrollment code");
        Ok(String::new())
    }

    pub(super) fn revoke(&self, token: &str) -> Result<String> {
        let t = unhex8(token).ok_or_else(|| anyhow!("bad token"))?;
        let own = {
            let mut st = self.sh.st.lock().unwrap();
            st.codes.retain(|c| c.token != t);
            !st.settings.relays.is_empty()
        };
        self.sh.guests_wake.notify_one();
        if own {
            self.sh.send_invites_now();
        }
        Ok(String::new())
    }

    /// A connection code someone sent: meet its sender.
    pub(super) fn paste(&self, text: &str) -> Result<String> {
        let Some((code, _)) = ConnCode::find(text) else {
            if BatchCode::find(text).is_some() || text.contains("rcb1") {
                #[cfg(win_mac_desktop)]
                return Err(anyhow!("{}", crate::i18n::tr(
                    "这是批量注册码，请通过 `remote-control set allow <注册码>` 或 deploy.toml 使用",
                    "This is a batch enrollment code; use `remote-control set allow <code>` or deploy.toml",
                )));
                #[cfg(not(win_mac_desktop))]
                return Err(anyhow!("{}", crate::i18n::tr(
                    "此处仅支持 rc1 连接码，当前版本大厅不支持此类型",
                    "Paste an rc1 connection code here; this code type isn't supported in this lobby",
                )));
            }
            if RelayCode::find(text).is_some() {
                #[cfg(win_mac_desktop)]
                return Err(anyhow!("{}", crate::i18n::tr(
                    "这是中转码，请贴到「设置 → 自建中转」里",
                    "This is a relay code; paste it under Settings → Private Relays",
                )));
                #[cfg(not(win_mac_desktop))]
                return Err(anyhow!("{}", crate::i18n::tr(
                    "此处仅支持 rc1 连接码，当前版本大厅不支持此类型",
                    "Paste an rc1 connection code here; this code type isn't supported in this lobby",
                )));
            }
            return Err(anyhow!("{}", if text.contains("rc1") {
                crate::i18n::tr(
                    "连接码不完整或者有错字，请对方重新复制一次",
                    "Connection code is incomplete or has a typo; ask them to copy it again",
                )
            } else {
                crate::i18n::tr("这不是连接码", "This is not a connection code")
            }));
        };
        if code.device == self.sh.me {
            return Err(anyhow!("{}", crate::i18n::tr(
                "这是本机发出的连接码，要发给对方用",
                "This connection code is from this computer; send it to the other device",
            )));
        }
        let mut st = self.sh.st.lock().unwrap();
        // A fresh code cancels any undelivered delete of this device; otherwise
        // our next hello would send EVENT_FORGET instead of redeeming the token.
        if st.store.is_forgotten(&code.device) {
            st.store.remove(&code.device);
            self.sh.save(&mut st);
        }
        let p = st.peers.entry(code.device).or_insert_with(Peer::new);
        p.token = Some(code.token);
        p.code_addrs = code.addrs.iter().copied().filter(|a| !a.ip().to_canonical().is_loopback()).collect();
        p.home = match &code.find {
            Find::Relay(u) => u.clone(),
            Find::Public(n) => net::public_relay(*n).into_iter().collect(),
            Find::Nowhere => p.home.clone(),
        };
        p.invite = match &code.find {
            Find::Relay(u) if u.iter().all(|u| net::public_index(u).is_none()) => Some(u.clone()),
            _ => None,
        };
        rc_relay::tls::learn_all(&p.home);
        // Found on the LAN before: its code makes it a device met with a code
        // (it stays when the LAN no longer shows it).
        p.met = Some(Met::Code);
        p.redial = p.redial.wrapping_add(1);
        // Drop any stale connection so peer_loop dials the new code's addresses
        // and relay right away instead of waiting for `hello` to time out.
        if let Some(old) = p.conn.take() {
            p.since = None;
            old.close(0u32.into(), b"redial");
        }
        p.status = Status::Checking;
        log!("pasted a connection code of {}", code.device.fmt_short());
        self.sh.ensure(&mut st, code.device);
        Ok(code.device.to_string())
    }

    pub(super) fn rename(&self, id: EndpointId, name: &str) -> String {
        let mut st = self.sh.st.lock().unwrap();
        if let Some(d) = st.store.get_mut(&id) {
            d.name = clean(name);
            self.sh.save(&mut st);
        }
        String::new()
    }

    pub(super) fn set_group(&self, id: EndpointId, group: &str) -> String {
        let mut st = self.sh.st.lock().unwrap();
        if let Some(d) = st.store.get_mut(&id) {
            d.group = crate::store::clean_group(group);
            self.sh.save(&mut st);
        }
        String::new()
    }

    pub(super) fn rename_group(&self, old: &str, new: &str) -> String {
        let old = crate::store::clean_group(old);
        if old.is_empty() {
            return String::new();
        }
        let next = crate::store::clean_group(new);
        let mut st = self.sh.st.lock().unwrap();
        let mut dev_changed = false;
        for d in &mut st.store.devices {
            if !d.forgotten && d.group == old {
                d.group = next.clone();
                dev_changed = true;
            }
        }
        if dev_changed {
            self.sh.save(&mut st);
        }
        let mut order_changed = false;
        if let Some(pos) = st.settings.group_order.iter().position(|g| g == &old) {
            if next.is_empty() || st.settings.group_order.iter().any(|g| g != &old && g.eq_ignore_ascii_case(&next)) {
                st.settings.group_order.remove(pos);
            } else {
                st.settings.group_order[pos] = next;
            }
            order_changed = true;
        }
        if order_changed {
            let _ = st.settings.save_node(&crate::store::settings_path(&self.sh.opts.key));
        }
        String::new()
    }

    pub(super) fn reorder_groups(&self, names: &[&str]) -> String {
        let mut order: Vec<String> = Vec::new();
        for raw in names {
            let g = crate::store::clean_group(raw);
            if !g.is_empty() && !order.iter().any(|x| x.eq_ignore_ascii_case(&g)) {
                order.push(g);
            }
        }
        let mut st = self.sh.st.lock().unwrap();
        if st.settings.group_order != order {
            st.settings.group_order = order;
            let _ = st.settings.save_node(&crate::store::settings_path(&self.sh.opts.key));
        }
        String::new()
    }

    /// Deletes a device from the list, or a device met with a code; it is
    /// told (now, or when next reached) and forgets this computer too.
    pub(super) fn remove(&self, id: EndpointId) -> Result<String> {
        self.sh.drop_guest(id, "deleted")?;
        Ok(String::new())
    }

    /// Authorizes `id` to control this computer without confirmation ("My PC"),
    /// optionally seeding relay URLs / direct addresses parsed from an `rc1…` code.
    pub(super) fn allow_device(&self, id: EndpointId, relays_csv: &str, addrs_csv: &str) -> Result<String> {
        if id == self.sh.me {
            return Err(anyhow!("cannot allow this device itself"));
        }
        let mut st = self.sh.st.lock().unwrap();
        self.sh.clear_pending(&mut st, &id)?;
        let d = st.store.add(id);
        d.auto_accept = true;
        d.tell = true;
        for u in relay_urls(relays_csv) {
            if !d.relays.contains(&u) {
                d.relays.push(u);
            }
        }
        for a in addrs_csv.split(',').filter_map(|s| s.trim().parse::<SocketAddr>().ok()) {
            if !d.addrs.contains(&a) {
                d.addrs.push(a);
            }
        }
        if let Some(p) = st.peers.get_mut(&id) {
            p.ask = Ask::None;
            p.say_no = false;
        }
        self.sh.save(&mut st);
        log!("CLI allow: authorized {} as auto-accept (My PC)", id.fmt_short());
        self.sh.ensure(&mut st, id);
        Ok(id.fmt_short().to_string())
    }


    pub(super) fn allow_batch(&self, text: &str) -> Result<String> {
        let code = BatchCode::decode(text).map_err(|_| anyhow!("invalid batch enrollment code"))?;
        let id = code.controller;
        if id == self.sh.me { bail!("cannot allow this device itself"); }
        let mut st = self.sh.st.lock().unwrap();
        let mut next = st.pending_enrolls.clone();
        next.insert_code(code);
        next.save(&crate::batch::pending_path(&self.sh.opts.key))?;
        st.pending_enrolls = next;
        if let Some(p) = st.peers.get_mut(&id) {
            p.redial = p.redial.wrapping_add(1);
            if let Some(old) = p.conn.take() {
                p.since = None;
                old.close(0u32.into(), b"redial");
            }
        }
        self.sh.ensure(&mut st, id);
        Ok(id.fmt_short().to_string())
    }

    /// Revokes `id` from the device list, disconnecting any active session from it.
    pub(super) fn revoke_device(&self, id: EndpointId) -> Result<String> {
        let removed = self.sh.drop_guest(id, "revoked")?;
        Ok(if removed { id.fmt_short().to_string() } else { format!("{} (not listed)", id.fmt_short()) })
    }

    /// A relay code (`rcr1…`) pasted in the settings: this computer becomes
    /// an owner of that relay and uses it from now on. Waits for the relay.
    pub(super) fn claim_relay(&self, text: &str) -> Result<String> {
        let Some(code) = RelayCode::find(text) else {
            return Err(anyhow!(
                "{}",
                if text.contains(rc_ident::relay_code::PREFIX) {
                    crate::i18n::tr(
                        "中转码不完整或者有错字，请重新复制一次",
                        "Relay code is incomplete or has a typo; please copy it again",
                    )
                } else {
                    crate::i18n::tr(
                        "这不是中转码（中转码以 rcr1 开头）",
                        "This is not a relay code (relay codes start with rcr1)",
                    )
                }
            ));
        };
        let ca = rc_relay::tls::ca();
        let name = self.sh.st.lock().unwrap().settings.shown_name();
        let claim = rc_relay::client::claim(&code, &self.sh.secret, &name, &ca);
        let urls = self.sh.rt.block_on(claim).map_err(relay_error)?;
        log!("joined the relay {}", url_list(&urls));
        self.put_relay(urls.clone(), false);
        Ok(url_list(&urls))
    }

    /// The own relay one of `urls` belongs to (all its addresses).
    fn own_relay(&self, urls: &str) -> Result<Vec<RelayUrl>> {
        let urls = relay_urls(urls);
        let st = self.sh.st.lock().unwrap();
        urls.iter().find_map(|u| rc_node::peer_book::group_of(&st.settings.relays, u).cloned()).ok_or_else(|| {
            anyhow!("{}", crate::i18n::tr("还没有这个自建中转", "This private relay has not been added"))
        })
    }

    pub(super) fn remove_relay(&self, urls: &str) -> Result<String> {
        let relay = self.own_relay(urls)?;
        self.settings(|s| {
            // The next one does not become the primary by moving up.
            s.primary &= s.relays.first() != Some(&relay);
            s.relays.retain(|g| *g != relay);
        });
        Ok(String::new())
    }

    /// 「设为首选」 on a relay of the list: the primary one from now on.
    pub(super) fn use_relay(&self, urls: &str) -> Result<String> {
        let relay = self.own_relay(urls)?;
        log!("the relay {} is the primary one from now on", url_list(&relay));
        self.put_relay(relay, true);
        Ok(String::new())
    }

    /// 「取消首选」: no primary relay; every connection takes the best one.
    pub(super) fn no_primary(&self) -> String {
        log!("no primary relay from now on: each connection takes the best one");
        self.settings(|s| s.primary = false)
    }

    /// Puts `relay` in the list: first and the primary one with `primary`,
    /// else last (where it is when already listed). The same relay at other
    /// addresses gives way to it.
    fn put_relay(&self, relay: Vec<RelayUrl>, primary: bool) {
        let mut st = self.sh.st.lock().unwrap();
        let before = relays_of(&st.settings, &st.relay_active);
        let at = st.settings.relays.iter().position(|g| *g == relay || g.iter().any(|u| relay.contains(u) || same_relay(u, &relay)));
        st.settings.relays.retain(|g| *g != relay && !g.iter().any(|u| relay.contains(u) || same_relay(u, &relay)));
        if primary {
            st.settings.relays.insert(0, relay);
            st.settings.primary = true;
        } else {
            let at = at.unwrap_or(st.settings.relays.len()).min(st.settings.relays.len());
            st.settings.relays.insert(at, relay);
        }
        #[cfg(all(windows, feature = "desktop"))]
        self.sh.sync_easytier(&st.settings, false);
        self.sh.settings_changed(&mut st, before);
    }

    /// 我的电脑 (`on`) or 信任设备: only what this computer lets it do.
    pub(super) fn set_auto(&self, id: EndpointId, on: bool) -> Result<String> {
        let mut st = self.sh.st.lock().unwrap();
        // The user's later "ask me" wins even if the controller's batch ACK is in flight.
        if !on { self.sh.clear_pending(&mut st, &id)?; }
        let mut downgraded = false;
        if let Some(d) = st.store.get_mut(&id) {
            downgraded = d.auto_accept && !on;
            d.auto_accept = on;
            self.sh.save(&mut st);
            #[cfg(windows)]
            if on
                && !self.sh.opts.service
                && !st.settings.hide_service_tip
                && crate::install::service_running() != Some(true)
            {
                st.suggest = Some(self.sh.shown_name(&st, &id));
            }
            self.sh.ensure(&mut st, id);
        }
        if !on { self.sh.revoke_file_offers(&mut st, id); }
        if downgraded { self.sh.disconnect_hosted_device(st, id); }
        Ok(String::new())
    }

    /// 「记住」 on a temporary device: asks it; the two remember each other
    /// once it agrees (or asked too). "both" when that is now.
    pub(super) fn remember(&self, id: EndpointId) -> Result<String> {
        let mut st = self.sh.st.lock().unwrap();
        if st.store.get(&id).is_some() {
            return Ok("both".into());
        }
        let available = self.sh.lan_open(&st) || self.sh.knows(&st, &id);
        let Some(p) = st.peers.get_mut(&id).filter(|_| available) else {
            return Err(anyhow!("{}", crate::i18n::tr("对方已经不在了", "The other device is no longer available")));
        };
        if p.ask == Ask::In {
            self.sh.befriend(&mut st, id, true);
            return Ok("both".into());
        }
        p.ask = Ask::Out;
        p.say_no = false;
        log!("asked {} to remember each other", id.fmt_short());
        self.sh.ensure(&mut st, id);
        Ok(String::new())
    }

    pub(super) fn agree(&self, id: EndpointId) -> Result<String> {
        let mut st = self.sh.st.lock().unwrap();
        if st.peers.get(&id).is_none_or(|p| p.ask != Ask::In) {
            return Err(anyhow!("{}", crate::i18n::tr("对方的请求已经没了", "The request is no longer active")));
        }
        self.sh.befriend(&mut st, id, true);
        Ok(String::new())
    }

    pub(super) fn refuse(&self, id: EndpointId) -> String {
        let mut st = self.sh.st.lock().unwrap();
        if let Some(p) = st.peers.get_mut(&id).filter(|p| p.ask == Ask::In) {
            p.ask = Ask::None;
            p.say_no = true;
            log!("did not agree to remember {}", id.fmt_short());
            self.sh.ensure(&mut st, id);
        }
        String::new()
    }

    pub(super) fn cancel_remember(&self, id: EndpointId) -> String {
        let mut st = self.sh.st.lock().unwrap();
        if let Some(p) = st.peers.get_mut(&id).filter(|p| p.ask == Ask::Out) {
            p.ask = Ask::None;
            p.say_no = true;
            log!("cancelled remember request to {}", id.fmt_short());
            self.sh.ensure(&mut st, id);
        }
        String::new()
    }

    pub(super) fn retry(&self, id: EndpointId) -> String {
        let mut st = self.sh.st.lock().unwrap();
        if let Some(p) = st.peers.get_mut(&id) {
            // Wake alone is intentionally ignored during a dial unless its
            // generation changed. A user's Retry must abandon that attempt.
            p.redial = p.redial.wrapping_add(1);
            if let Some(c) = p.conn.take() {
                c.close(0u32.into(), b"retry");
            }
            p.status = Status::Checking;
            p.since = None;
        }
        self.sh.ensure(&mut st, id);
        String::new()
    }

    /// Explicit local clear. Failed dials must only invalidate the attempted addresses.
    pub(super) fn clear_addrs(&self, id: EndpointId) -> String {
        let purged = {
            let mut st = self.sh.st.lock().unwrap();
            self.sh.purge_cached_addrs(&mut st, &id, None)
        };
        let ep = self.sh.ep();
        self.sh.rt.spawn(async move {
            ep.clear_ip_addrs(id).await;
        });
        if purged {
            log!("{}: purged stale cached direct addresses on session request", id.fmt_short());
        }
        String::new()
    }

    /// How a session window reaches `id`: addresses, relays to try, this
    /// computer's own relay, whether public relays are on.
    pub(super) fn dial(&self, id: EndpointId) -> String {
        let st = self.sh.st.lock().unwrap();
        let (mut addrs, relays) = self.sh.session_base_plan(&st, &id);
        // Only seed an otherwise cold viewer. Never displace or mix a socket-specific
        // NAT mapping with addresses that the node itself has reached.
        if addrs.is_empty() && st.store.get(&id).is_some_and(|d| !d.tell)
            && let Some(peer) = st.peers.get(&id)
        {
            addrs.extend(peer.view_hints.iter().filter(|(_, t)| t.elapsed() < VIEW_HINT_TTL).map(|(a, _)| *a));
        }
        let list = |v: Vec<String>| v.join(",");
        let lan_only = super::peer::is_lan_temp(&st, &id);
        let local_only = lan_only || super::peer::is_room_temp(&st, &id);
        let own_relays = if local_only {
            Vec::new()
        } else {
            own_map(&st.settings.relays, &st.relay_active).unwrap_or_default().iter().map(|r| r.to_string()).collect()
        };
        let public=!local_only && st.settings.public_relays;
        let name=self.sh.shown_name(&st,&id);
        drop(st);
        #[cfg(all(windows, feature = "desktop"))]
        if !lan_only && let Some(a)=self.sh.easytier.viewer_candidate(id) { addrs.push(a); }
        format!(
            "{}\t{}\t{}\t{}\t{}",
            list(addrs.iter().map(|a| a.to_string()).collect()),
            list(relays.iter().map(|r| r.to_string()).collect()),
            list(own_relays),
            public as u8,
            name,
        )
    }

    /// A viewer's selected direct path is a hint for a different local socket.
    /// Only path_status on this node's own connection may promote it to Store.
    pub(super) fn direct_seen(&self, id: EndpointId, addr: SocketAddr) -> Result<String> {
        let ip = addr.ip().to_canonical();
        let usable = addr.port() != 0
            && !ip.is_unspecified()
            && !ip.is_loopback()
            && !ip.is_multicast()
            && match ip {
                std::net::IpAddr::V4(v4) => !v4.is_link_local() && !v4.is_broadcast(),
                std::net::IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) != 0xfe80,
            };
        if !usable {
            return Err(anyhow!("unusable direct addr"));
        }
        let probe = {
            let mut st = self.sh.st.lock().unwrap();
            if st.store.get(&id).is_none_or(|d| d.tell) {
                return Ok(String::new());
            }
            let p = st.peers.entry(id).or_insert_with(Peer::new);
            let recent = p.view_hints.iter().any(|(a, t)| *a == addr && t.elapsed() < Duration::from_secs(5));
            p.view_hints.retain(|(a, t)| *a != addr && t.elapsed() < VIEW_HINT_TTL);
            p.view_hints.insert(0, (addr, Instant::now()));
            p.view_hints.truncate(2);
            !recent && p.conn.as_ref().is_some_and(|conn| {
                conn.close_reason().is_none() && net::selected_path_kind_rtt(conn).0 == PathKind::Public
                    && !net::has_direct_path(conn)
            })
        };
        if probe {
            self.sh.ep().try_direct_addr(id, addr);
        }
        Ok(String::new())
    }

    pub(super) fn settings(&self, f: impl FnOnce(&mut Settings)) -> String {
        let mut st = self.sh.st.lock().unwrap();
        let before = relays_of(&st.settings, &st.relay_active);
        #[cfg(win_mac_desktop)]
        let before_boot = st.settings.boot_online;
        f(&mut st.settings);
        #[cfg(all(windows, feature = "desktop"))]
        self.sh.sync_easytier(&st.settings, false);
        #[cfg(win_mac_desktop)]
        crate::power::STAY_AWAKE.store(st.settings.stay_awake, std::sync::atomic::Ordering::SeqCst);
        crate::i18n::set_pref(st.settings.language);
        #[cfg(win_mac_desktop)]
        crate::theme::set_pref(st.settings.theme);
        #[cfg(win_mac_desktop)]
        crate::theme::set_axes(st.settings.theme_axes);
        #[cfg(win_mac_desktop)]
        if self.sh.opts.service
            && before_boot != st.settings.boot_online
            && let Err(e) = crate::install::set_auto_start(st.settings.boot_online)
        {
            log!("set auto start: {e:#}");
        }
        self.sh.settings_changed(&mut st, before);
        String::new()
    }
}
