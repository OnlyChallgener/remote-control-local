//! Read-only relay probes shared by desktop and mobile. Callers supply the
//! trusted relay CA and decide which targets, transports and follow-ups to use.

use std::{
    collections::HashSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use iroh::{
    Endpoint, RelayConfig, RelayMap, RelayMode, RelayUrl, Watcher,
    endpoint::presets,
    unstable_net_report::{NetReport, Probe},
};
use iroh_relay::tls::CaTlsConfig;
use rc_proto::i18n::tr_for;

pub const CAPTIVE_PORTAL_URL: &str = "http://captive.apple.com/hotspot-detect.html";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DnsAnomaly {
    FakeIp { host: String, ip: Ipv4Addr },
    Sinkhole { host: String, ip: IpAddr },
}

pub fn probe_urls(own: &[Vec<RelayUrl>], public: &[RelayUrl]) -> Vec<RelayUrl> {
    let mut urls = Vec::new();
    for url in own.iter().flatten().chain(public) {
        if !urls.contains(url) {
            urls.push(url.clone());
        }
    }
    urls
}

pub async fn net_report(urls: &[RelayUrl], ca: CaTlsConfig, disable_v6: bool) -> Option<NetReport> {
    if urls.is_empty() {
        return None;
    }
    let map = RelayMap::from_iter(urls.iter().cloned().map(RelayConfig::from));
    let mut builder = Endpoint::builder(presets::Minimal)
        .ca_tls_config(ca)
        .relay_mode(RelayMode::Custom(map));
    if disable_v6 {
        builder = builder
            .clear_ip_transports()
            .bind_addr("0.0.0.0:0".parse::<SocketAddr>().expect("valid"))
            .expect("valid bind address");
    }
    let ep = tokio::time::timeout(Duration::from_secs(3), builder.bind())
        .await
        .ok()?
        .ok()?;
    let report = tokio::time::timeout(Duration::from_secs(7), ep.net_report().initialized())
        .await
        .ok();
    let _ = tokio::time::timeout(Duration::from_secs(1), ep.close()).await;
    report
}

#[derive(Default)]
pub struct RelayTimings {
    pub https_ms: Option<u64>,
    pub qad_v4_ms: Option<u64>,
    pub qad_v6_ms: Option<u64>,
}

impl RelayTimings {
    pub fn observe(&mut self, report: &NetReport, urls: &[RelayUrl]) {
        for (probe, url, duration) in report.relay_latency.iter() {
            if !urls.contains(url) {
                continue;
            }
            let slot = match probe {
                Probe::Https => &mut self.https_ms,
                Probe::QadIpv4 => &mut self.qad_v4_ms,
                Probe::QadIpv6 => &mut self.qad_v6_ms,
                _ => continue,
            };
            let ms = duration.as_millis().max(1) as u64;
            *slot = Some(slot.map_or(ms, |old| old.min(ms)));
        }
    }
}

async fn lookup(host: &str, port: u16) -> Option<impl Iterator<Item = SocketAddr>> {
    tokio::time::timeout(
        Duration::from_secs(2),
        tokio::net::lookup_host((host, port)),
    )
    .await
    .ok()?
    .ok()
}

// Return results in configuration order, not DNS completion order.
async fn lookup_batch<'a>(
    targets: impl IntoIterator<Item = (&'a str, u16)>,
) -> Vec<(&'a str, Vec<SocketAddr>)> {
    let mut tasks = tokio::task::JoinSet::new();
    let mut targets = targets.into_iter();
    let mut results = Vec::new();
    loop {
        while tasks.len() < 6 {
            let Some((host, port)) = targets.next() else { break };
            let index = results.len();
            results.push((host, Vec::new()));
            let host = host.to_owned();
            tasks.spawn(async move {
                let addrs = lookup(&host, port).await.into_iter().flatten().collect();
                (index, addrs)
            });
        }
        let Some(result) = tasks.join_next().await else { break };
        let (index, addrs) = result.expect("DNS lookup task failed");
        results[index].1 = addrs;
    }
    results
}

/// Inspects resolved addresses of a relay group: returns `(is_lan_relay, has_ipv4, has_ipv6)`.
pub async fn inspect_relay_group_addrs(urls: &[RelayUrl]) -> (bool, bool, bool) {
    let mut saw_any = false;
    let mut all_lan = true;
    let mut has_v4 = false;
    let mut has_v6 = false;
    let mut check_ip = |ip: IpAddr| {
        saw_any = true;
        match ip {
            IpAddr::V4(v4) => {
                has_v4 = true;
                if !(v4.is_private() || v4.is_loopback() || v4.is_link_local()) {
                    all_lan = false;
                }
            }
            IpAddr::V6(v6) => {
                has_v6 = true;
                if !(v6.is_unique_local() || v6.is_unicast_link_local() || v6.is_loopback()) {
                    all_lan = false;
                }
            }
        }
    };
    let mut targets = Vec::new();
    for u in urls {
        let Some(host) = u.host_str() else { continue };
        let host = host.trim_end_matches('.');
        if let Ok(v4) = host.parse::<Ipv4Addr>() {
            check_ip(IpAddr::V4(v4));
            continue;
        }
        if let Ok(v6) = host.trim_matches(['[', ']']).parse::<Ipv6Addr>() {
            check_ip(IpAddr::V6(v6));
            continue;
        }
        targets.push((host, u.port().unwrap_or(443)));
    }
    for (_, addrs) in lookup_batch(targets).await {
        for addr in addrs {
            check_ip(addr.ip());
        }
    }
    (saw_any && all_lan, has_v4, has_v6)
}

pub async fn check_dns_anomaly(urls: &[RelayUrl]) -> Option<DnsAnomaly> {
    let mut first_sinkhole: Option<DnsAnomaly> = None;
    for (host, addrs) in lookup_batch(rc_net::net::doctor_dns_targets(urls)).await {
        for addr in addrs {
            if let IpAddr::V4(ip) = addr.ip()
                && is_fake_ip(ip)
            {
                return Some(DnsAnomaly::FakeIp {
                    host: host.to_string(),
                    ip,
                });
            }
            if first_sinkhole.is_none() && is_sinkhole_ip(addr.ip()) {
                first_sinkhole = Some(DnsAnomaly::Sinkhole {
                    host: host.to_string(),
                    ip: addr.ip(),
                });
            }
        }
    }
    first_sinkhole
}

pub fn is_fake_ip(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 198 && (o[1] & 0xfe) == 18 // 198.18.0.0/15
}

pub fn is_cgnat_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (o[1] & 0xc0) == 64 // 100.64.0.0/10 (RFC 6598)
}

fn is_sinkhole_ip(ip: IpAddr) -> bool {
    ip.is_unspecified() || ip.is_loopback()
}

#[derive(Debug)]
pub enum ProbeError {
    Timeout,
    Dns,
    Tls,
    Refused,
    Unreachable,
    Http(u16),
    Upgrade(u16),
    Other(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Request {
    Ping,
    Upgrade,
}

impl Request {
    fn target(self, url: &RelayUrl) -> String {
        let url = url.as_str();
        let (base, query) = url.split_at(url.find('?').unwrap_or(url.len()));
        let base = base.trim_end_matches('/');
        match self {
            Self::Ping => format!("{base}/ping{query}"),
            Self::Upgrade => format!("{base}/relay"),
        }
    }

    fn client(
        self,
        ca: &CaTlsConfig,
        pinned: Option<(&str, SocketAddr)>,
    ) -> Result<reqwest::Client, ProbeError> {
        let tls = ca
            .client_config(iroh_relay::tls::default_provider())
            .map_err(|e| ProbeError::Other(e.to_string()))?;
        let mut builder = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .no_proxy()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(4));
        if self == Self::Upgrade {
            builder = builder.http1_only();
        }
        if let Some((host, addr)) = pinned {
            builder = builder.resolve(host, addr);
        }
        builder
            .build()
            .map_err(|e| ProbeError::Other(format!("{e:#}")))
    }

    async fn send(
        self,
        client: reqwest::Client,
        target: String,
    ) -> Result<u64, (ProbeError, bool)> {
        let started = Instant::now();
        let mut request = client.get(target);
        if self == Self::Upgrade {
            request = request
                .header("Connection", "Upgrade")
                .header("Upgrade", "websocket")
                .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
                .header("Sec-WebSocket-Version", "13")
                .header("Sec-WebSocket-Protocol", "iroh-relay-v2, iroh-relay-v1");
        }
        let status = request
            .send()
            .await
            .map_err(classify_reqwest_error)?
            .status();
        match self {
            Self::Ping if !status.is_success() => Err((ProbeError::Http(status.as_u16()), false)),
            Self::Upgrade if status.as_u16() != 101 => {
                Err((ProbeError::Upgrade(status.as_u16()), false))
            }
            _ => Ok(started.elapsed().as_millis().max(1) as u64),
        }
    }

    async fn probe(self, urls: &[RelayUrl], ca: CaTlsConfig) -> Result<u64, ProbeError> {
        let default_client = self.client(&ca, None)?;
        let mut last_err = ProbeError::Other(String::new());
        for url in urls {
            let target = self.target(url);
            if let Some((host, addresses)) = dual_stack(url).await {
                let mut set = tokio::task::JoinSet::new();
                for addr in addresses {
                    if let Ok(client) = self.client(&ca, Some((host, addr))) {
                        set.spawn(self.send(client, target.clone()));
                    }
                }
                let mut best = None;
                while let Some(res) = set.join_next().await {
                    let Ok(result) = res else { continue };
                    let (error, unreachable) = match result {
                        Ok(ms) => return Ok(ms),
                        Err(err) => err,
                    };
                    // Prefer an actual HTTP response on upgrade; ping keeps the first routable error.
                    let prefer = match self {
                        Self::Ping => matches!(best, Some((_, true))) && !unreachable,
                        Self::Upgrade => matches!(error, ProbeError::Upgrade(_)),
                    };
                    if best.is_none() || prefer {
                        best = Some((error, unreachable));
                    }
                }
                if let Some((error, _)) = best {
                    last_err = error;
                    continue;
                }
            }
            match self.send(default_client.clone(), target).await {
                Ok(ms) => return Ok(ms),
                Err((err, _)) => last_err = err,
            }
        }
        Err(last_err)
    }
}

async fn dual_stack(url: &RelayUrl) -> Option<(&str, [SocketAddr; 2])> {
    let host = url.host_str()?.trim_end_matches('.');
    if host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok() {
        return None;
    }
    let mut v4 = None;
    let mut v6 = None;
    for addr in lookup(host, url.port().unwrap_or(443)).await? {
        if addr.is_ipv4() {
            v4.get_or_insert(addr);
        } else {
            v6.get_or_insert(addr);
        }
    }
    Some((host, [v6?, v4?]))
}

pub async fn probe_https(urls: &[RelayUrl], ca: CaTlsConfig) -> Result<u64, ProbeError> {
    Request::Ping.probe(urls, ca).await
}

pub async fn probe_ws_upgrade(urls: &[RelayUrl], ca: CaTlsConfig) -> Result<(), ProbeError> {
    Request::Upgrade.probe(urls, ca).await.map(|_| ())
}

fn is_net_unreachable(s: &str) -> bool {
    s.contains("network is unreachable")
        || s.contains("no route to host")
        || s.contains("10051")
        || s.contains("10065")
        || s.contains("enetunreach")
        || s.contains("ehostunreach")
}

fn classify_reqwest_error(e: reqwest::Error) -> (ProbeError, bool) {
    let mut last = e.to_string();
    let mut s = last.clone();
    let mut source = std::error::Error::source(&e);
    while let Some(err) = source {
        last = err.to_string();
        s.push_str(": ");
        s.push_str(&last);
        source = err.source();
    }
    s.make_ascii_lowercase();
    let unreachable = is_net_unreachable(&s);
    let error = if e.is_timeout() || s.contains("timed out") {
        ProbeError::Timeout
    } else if s.contains("dns")
        || s.contains("failed to lookup")
        || s.contains("no such host")
        || s.contains("no address associated")
        || s.contains("name or service not known")
        || s.contains("nodename nor servname")
        || s.contains("temporary failure in name resolution")
        || s.contains("11001")
    {
        ProbeError::Dns
    } else if s.contains("certificate")
        || s.contains("tls")
        || s.contains("handshake")
        || s.contains("unknownissuer")
        || s.contains("badcert")
        || s.contains("invalidpeer")
    {
        ProbeError::Tls
    } else if s.contains("refused") || s.contains("10061") || s.contains("econnrefused") {
        ProbeError::Refused
    } else if unreachable {
        ProbeError::Unreachable
    } else {
        ProbeError::Other(last)
    };
    (error, unreachable)
}

#[derive(Clone, Debug, Default)]
pub struct OwnRelayProbe {
    pub label: String,
    pub https_ms: Option<u64>,
    pub qad_v4_ms: Option<u64>,
    pub qad_v6_ms: Option<u64>,
    pub https_err: Option<String>,
    /// Set when `/ping` succeeded over HTTPS, but `/relay` WebSocket Upgrade did not return 101
    /// (typically a reverse proxy missing `Upgrade` / `Connection` headers).
    pub ws_upgrade_err: Option<String>,
    /// External IPv4 observed by this own relay's dedicated QAD probe (if run).
    pub observed_v4: Option<Ipv4Addr>,
    /// True when the relay resolves to a LAN/private IP (e.g. home Pi on 192.168.x.x).
    pub is_lan_relay: bool,
    /// True when the relay only resolves to IPv6 while local IPv6 UDP was disabled due to detour.
    pub v6_only_skipped_udp: bool,
    /// True when the relay only resolves to IPv6 while this device has no public IPv6.
    pub v6_only_no_local_v6: bool,
}

impl OwnRelayProbe {
    pub fn best_qad_ms(&self) -> Option<u64> {
        match (self.qad_v4_ms, self.qad_v6_ms) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    pub fn is_working(&self) -> bool {
        self.https_ms.is_some() && self.ws_upgrade_err.is_none()
    }

    pub fn ws_upgrade_status(&self) -> String {
        match &self.ws_upgrade_err {
            None if self.https_ms.is_some() => "ok".to_string(),
            None => "skipped".to_string(),
            Some(e) => format!("err({e})"),
        }
    }

    pub fn format_diagnostic_line(&self, index: usize, include_observed_v4: bool) -> String {
        let ws = self.ws_upgrade_status();
        if include_observed_v4 {
            format!(
                "relay[{index}]={} https_ms={:?} qad_v4_ms={:?} qad_v6_ms={:?} ws_upgrade={} observed_v4={:?} lan={}",
                self.label,
                self.https_ms,
                self.qad_v4_ms,
                self.qad_v6_ms,
                ws,
                self.observed_v4,
                self.is_lan_relay,
            )
        } else {
            format!(
                "relay[{index}]={} https_ms={:?} qad_v4_ms={:?} qad_v6_ms={:?} ws_upgrade={} lan={}",
                self.label,
                self.https_ms,
                self.qad_v4_ms,
                self.qad_v6_ms,
                ws,
                self.is_lan_relay,
            )
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PublicRelaySummary {
    pub best_https: Option<(String, u64)>,
    pub best_qad: Option<(String, u64)>,
    pub max_qad_ms: Option<u64>,
}

impl PublicRelaySummary {
    pub fn from_net_report(
        report: Option<&NetReport>,
        pub_urls: &[RelayUrl],
        short_names: bool,
    ) -> Self {
        let mut summary = Self::default();
        let Some(rep) = report else {
            return summary;
        };
        if pub_urls.is_empty() {
            return summary;
        }
        for (probe, url, dur) in rep.relay_latency.iter() {
            if !pub_urls.contains(url) {
                continue;
            }
            let ms = dur.as_millis().max(1) as u64;
            let name = if short_names {
                short_public_relay_name(url)
            } else {
                clean_relay_label(url, true)
            };
            match probe {
                Probe::Https => {
                    if summary.best_https.as_ref().is_none_or(|(_, old)| ms < *old) {
                        summary.best_https = Some((name, ms));
                    }
                }
                Probe::QadIpv4 | Probe::QadIpv6 => {
                    if summary.best_qad.as_ref().is_none_or(|(_, old)| ms < *old) {
                        summary.best_qad = Some((name, ms));
                    }
                    summary.max_qad_ms = Some(summary.max_qad_ms.map_or(ms, |old| old.max(ms)));
                }
                _ => {}
            }
        }
        summary
    }

    pub fn best_qad_ms(&self) -> Option<u64> {
        self.best_qad.as_ref().map(|(_, ms)| *ms)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RelayDiagnoseConfig {
    pub en: bool,
    pub local_has_v6: bool,
    pub v6_detoured: bool,
    /// Include non-443 port in own relay labels (desktop: true, mobile: false).
    pub include_port_in_labels: bool,
    /// Strip `.relay.n0.iroh.link` suffix in public relay summary names (mobile: true, desktop: false).
    pub short_public_names: bool,
    /// Run a dedicated QAD probe on the primary own relay to observe its external IPv4 for split-exit detection.
    pub check_split_exit: bool,
    /// On TLS failure, probe an HTTP Date header to detect system clock skew.
    pub check_clock_skew: bool,
}

#[derive(Debug)]
pub struct RelayDiagnosis {
    pub dns_anomaly: Option<DnsAnomaly>,
    pub net_report: Option<NetReport>,
    pub distinct_host_count: usize,
    pub own_probes: Vec<OwnRelayProbe>,
    pub public_summary: PublicRelaySummary,
}

/// Runs DNS anomaly check, shared `net_report`, concurrent per-own-relay follow-up
/// probes (HTTPS `/ping`, dedicated QAD re-check / split-exit sample, `/relay` WS upgrade),
/// and summarizes public relay latencies.
pub async fn diagnose_relays(
    own_relays: &[Vec<RelayUrl>],
    pub_urls: &[RelayUrl],
    ca: CaTlsConfig,
    cfg: RelayDiagnoseConfig,
) -> RelayDiagnosis {
    let all_probe_urls = probe_urls(own_relays, pub_urls);
    let distinct_host_count = all_probe_urls
        .iter()
        .filter_map(|u| u.host_str().map(|h| h.trim_end_matches('.').to_ascii_lowercase()))
        .collect::<HashSet<_>>()
        .len();

    let dns_urls = all_probe_urls.clone();
    let dns_task = tokio::spawn(async move { check_dns_anomaly(&dns_urls).await });
    let report = net_report(&all_probe_urls, ca.clone(), cfg.v6_detoured).await;
    let dns_anomaly = dns_task.await.ok().flatten();

    let all_probe_urls_len = all_probe_urls.len();
    let main_has_global_v4 = report.as_ref().and_then(|r| r.global_v4).is_some();
    let mut own_handles = Vec::new();
    for (group_idx, group) in own_relays.iter().enumerate() {
        if group.is_empty() {
            continue;
        }
        let label = group
            .first()
            .map(|u| clean_relay_label(u, cfg.include_port_in_labels))
            .unwrap_or_default();
        let mut timings = RelayTimings::default();
        if let Some(rep) = &report {
            timings.observe(rep, group);
        }
        let group_owned = group.clone();
        let ca = ca.clone();
        own_handles.push(tokio::spawn(async move {
            let mut https_ms = timings.https_ms;
            let need_qad_recheck = timings.qad_v4_ms.is_none() && timings.qad_v6_ms.is_none();
            let (is_lan_relay, has_ipv4, has_ipv6) = if https_ms.is_none() || need_qad_recheck {
                inspect_relay_group_addrs(&group_owned).await
            } else {
                (false, true, false)
            };

            let mut https_err = None;
            let mut v6_only_no_local_v6 = false;
            if https_ms.is_none() {
                match probe_https_diagnosed(&group_owned, ca.clone(), cfg.en, cfg.check_clock_skew)
                    .await
                {
                    Ok(ms) => https_ms = Some(ms),
                    Err(e) => {
                        if !has_ipv4 && has_ipv6 && !cfg.local_has_v6 {
                            v6_only_no_local_v6 = true;
                            https_err = Some(
                                tr_for(
                                    cfg.en,
                                    "该中转域名仅解析到 IPv6 地址，但本机无公网 IPv6",
                                    "Relay domain resolves to IPv6 only, while this device has no public IPv6",
                                )
                                .into(),
                            );
                        } else if !has_ipv4 && has_ipv6 && cfg.v6_detoured {
                            https_err = Some(
                                tr_for(
                                    cfg.en,
                                    "该中转仅支持 IPv6，而本机 IPv6 路由正被接管",
                                    "Relay is IPv6-only, while this device's IPv6 route is intercepted",
                                )
                                .into(),
                            );
                        } else {
                            https_err = Some(e);
                        }
                    }
                }
            }

            let v6_only_skipped_udp = https_ms.is_some()
                && need_qad_recheck
                && !is_lan_relay
                && cfg.v6_detoured
                && !has_ipv4;

            let mut observed_v4: Option<Ipv4Addr> = None;
            let need_split_exit_sample =
                cfg.check_split_exit && group_idx == 0 && main_has_global_v4;
            if https_ms.is_some()
                && (need_qad_recheck || need_split_exit_sample)
                && !is_lan_relay
                && !v6_only_skipped_udp
                && all_probe_urls_len > group_owned.len()
                && let Some(sub_rep) = net_report(&group_owned, ca.clone(), cfg.v6_detoured).await
            {
                observed_v4 = sub_rep.global_v4.map(|g| *g.ip());
                timings.observe(&sub_rep, &group_owned);
            }

            let ws_upgrade_err = if https_ms.is_some() {
                probe_ws_upgrade(&group_owned, ca)
                    .await
                    .err()
                    .map(|e| probe_error_text(e, cfg.en))
            } else {
                None
            };

            OwnRelayProbe {
                label,
                https_ms,
                qad_v4_ms: timings.qad_v4_ms,
                qad_v6_ms: timings.qad_v6_ms,
                https_err,
                ws_upgrade_err,
                observed_v4,
                is_lan_relay,
                v6_only_skipped_udp,
                v6_only_no_local_v6,
            }
        }));
    }

    let mut own_probes = Vec::with_capacity(own_handles.len());
    for h in own_handles {
        if let Ok(p) = h.await {
            own_probes.push(p);
        }
    }

    let public_summary =
        PublicRelaySummary::from_net_report(report.as_ref(), pub_urls, cfg.short_public_names);

    RelayDiagnosis {
        dns_anomaly,
        net_report: report,
        distinct_host_count,
        own_probes,
        public_summary,
    }
}

pub async fn probe_https_diagnosed(
    urls: &[RelayUrl],
    ca: CaTlsConfig,
    en: bool,
    check_clock_skew: bool,
) -> Result<u64, String> {
    let err = match probe_https(urls, ca.clone()).await {
        Ok(ms) => return Ok(ms),
        Err(err) => err,
    };
    if check_clock_skew
        && matches!(err, ProbeError::Tls)
        && let Some(skew_mins) = probe_system_clock_skew_mins(&ca).await
    {
        return Err(if en {
            format!(
                "TLS certificate check failed — local device clock is off by ~{skew_mins} min (sync the system clock first)"
            )
        } else {
            format!(
                "TLS 证书校验失败：检测到本机系统时间偏差约 {skew_mins} 分钟，请先同步系统时间"
            )
        });
    }
    Err(probe_error_text(err, en))
}

/// Parses an HTTP `Date` header (IMF-fixdate, e.g. `Thu, 04 Dec 2026 10:15:00 GMT`)
/// into Unix epoch seconds. Returns `None` if malformed.
pub fn parse_http_date_unix(raw: &str) -> Option<i64> {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() < 5 {
        return None;
    }
    let day: i64 = parts[1].parse().ok()?;
    let month: i64 = match parts[2] {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i64 = parts[3].parse().ok()?;
    let hms: Vec<&str> = parts[4].split(':').collect();
    if hms.len() != 3 {
        return None;
    }
    let hour: i64 = hms[0].parse().ok()?;
    let min: i64 = hms[1].parse().ok()?;
    let sec: i64 = hms[2].parse().ok()?;
    if !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    // Civil date to days since 1970-01-01 (Howard Hinnant's algorithm).
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + min * 60 + sec)
}

pub fn clock_skew_mins_from_date_header(date_hdr: &str, now_unix: i64) -> Option<u64> {
    let server_unix = parse_http_date_unix(date_hdr)?;
    let diff_secs = (now_unix - server_unix).unsigned_abs();
    if diff_secs >= 600 {
        Some((diff_secs + 30) / 60)
    } else {
        None
    }
}

async fn probe_system_clock_skew_mins(ca: &CaTlsConfig) -> Option<u64> {
    let tls = ca
        .client_config(iroh_relay::tls::default_provider())
        .ok()?;
    let client = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .no_proxy()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(2))
        .build()
        .ok()?;
    let resp = client.head(CAPTIVE_PORTAL_URL).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let date_hdr = resp.headers().get("date")?.to_str().ok()?;
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    clock_skew_mins_from_date_header(date_hdr, now_unix)
}

pub fn probe_error_text(error: ProbeError, en: bool) -> String {
    match error {
        ProbeError::Timeout => tr_for(
            en,
            "连接超时（检查服务器中转 HTTPS 端口，默认 7843/TCP，防火墙或网络）",
            "Connection timed out (check relay HTTPS port, default 7843/TCP, firewall or network)",
        )
        .into(),
        ProbeError::Dns => tr_for(
            en,
            "域名无法解析（检查 DNS 或域名记录）",
            "DNS lookup failed (check DNS or domain records)",
        )
        .into(),
        ProbeError::Tls => tr_for(
            en,
            "TLS 证书校验失败（中转码可能已过期，建议重新复制粘贴）",
            "TLS certificate check failed (relay code may be outdated; try re-pasting)",
        )
        .into(),
        ProbeError::Refused => tr_for(
            en,
            "端口拒绝连接（检查 rc-relay 服务与中转 HTTPS 端口，默认 7843/TCP）",
            "Connection refused (check rc-relay service and HTTPS port, default 7843/TCP)",
        )
        .into(),
        ProbeError::Unreachable => tr_for(
            en,
            "网络不可达（检查网络连接或路由）",
            "Network unreachable (check network connection or routing)",
        )
        .into(),
        ProbeError::Http(status) => format!("HTTP {status}"),
        ProbeError::Upgrade(status) if en => {
            format!("/relay returned HTTP {status} (expected 101 WebSocket upgrade)")
        }
        ProbeError::Upgrade(status) => {
            format!("/relay 返回 HTTP {status}（期望 101 WebSocket 升级）")
        }
        ProbeError::Other(message) => message,
    }
}

/// Strips trailing DNS dots and query secrets from a relay URL.
/// Includes non-443 ports when `include_port` is true.
pub fn clean_relay_label(url: &RelayUrl, include_port: bool) -> String {
    let Some(host) = url.host_str() else {
        return url.to_string();
    };
    let host = host.trim_end_matches('.');
    if include_port
        && let Some(port) = url.port()
        && port != 443
    {
        format!("{host}:{port}")
    } else {
        host.to_string()
    }
}

pub fn short_public_relay_name(url: &RelayUrl) -> String {
    let host = clean_relay_label(url, false);
    host.strip_suffix(".relay.n0.iroh.link")
        .unwrap_or(&host)
        .to_string()
}

pub fn format_nat_and_udp_line(rep: &NetReport) -> String {
    format!(
        "nat_and_udp=udp_v4:{} udp_v6:{} sym_v4:{:?} sym_v6:{:?} global_v4:{:?} global_v6:{:?} captive:{:?}",
        rep.udp_v4,
        rep.udp_v6,
        rep.mapping_varies_by_dest_ipv4,
        rep.mapping_varies_by_dest_ipv6,
        rep.global_v4,
        rep.global_v6,
        rep.captive_portal,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn batch_lookup_keeps_input_order_and_drains_more_than_one_wave() {
        let targets = (1..=8).map(|port| ("localhost", port));
        let found = lookup_batch(targets).await;
        assert_eq!(found.len(), 8);
        for (n, (host, addrs)) in found.iter().enumerate() {
            assert_eq!(*host, "localhost");
            assert!(!addrs.is_empty());
            assert!(addrs.iter().all(|addr| addr.port() as usize == n + 1));
        }
    }

    #[test]
    fn dns_sinkhole_addresses() {
        assert!(is_sinkhole_ip(IpAddr::V4(Ipv4Addr::new(0, 0, 0, 0))));
        assert!(is_sinkhole_ip(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
        assert!(is_sinkhole_ip(IpAddr::V6(Ipv6Addr::UNSPECIFIED)));
        assert!(!is_sinkhole_ip(IpAddr::V4(Ipv4Addr::new(183, 16, 14, 180))));
    }

    #[test]
    fn only_ping_keeps_the_pin_query() {
        let url: RelayUrl = "https://127.0.0.1:7843/base/?rc-cert=test&x=1"
            .parse()
            .unwrap();
        assert_eq!(
            Request::Ping.target(&url),
            "https://127.0.0.1:7843/base/ping?rc-cert=test&x=1"
        );
        assert_eq!(
            Request::Upgrade.target(&url),
            "https://127.0.0.1:7843/base/relay"
        );
    }

    #[test]
    fn relay_labels_strip_query_secrets_and_handle_port_flag() {
        let url: RelayUrl = "https://aps1-1.relay.n0.iroh.link.:7843/?rc-cert=secret"
            .parse()
            .unwrap();
        assert_eq!(clean_relay_label(&url, false), "aps1-1.relay.n0.iroh.link");
        assert_eq!(
            clean_relay_label(&url, true),
            "aps1-1.relay.n0.iroh.link:7843"
        );
        assert_eq!(short_public_relay_name(&url), "aps1-1");
    }

    #[test]
    fn clock_skew_parser_detects_drift_and_ignores_normal_time() {
        let base =
            parse_http_date_unix("Thu, 04 Dec 2026 10:00:00 GMT").expect("valid IMF-fixdate");
        assert_eq!(
            clock_skew_mins_from_date_header("Thu, 04 Dec 2026 10:00:00 GMT", base + 120),
            None
        );
        assert_eq!(
            clock_skew_mins_from_date_header("Thu, 04 Dec 2026 10:00:00 GMT", base + 900),
            Some(15)
        );
        assert_eq!(
            clock_skew_mins_from_date_header("Thu, 04 Dec 2026 10:00:00 GMT", base - 660),
            Some(11)
        );
        assert_eq!(parse_http_date_unix("not-a-date"), None);
    }
}
