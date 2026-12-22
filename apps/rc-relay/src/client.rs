//! The calls a remote-control client makes to a relay: join it with a relay
//! code, keep its guest list and invites, bring an invite, and see whether
//! it answers. Errors the relay answered with are a [`Refusal`] inside the
//! `anyhow` error.
//!
//! A relay may have several addresses (an IPv4 and an IPv6 one); every call
//! goes to all of them, IPv6 first and each next one a moment later, and
//! the first answer counts (see [`race`]).

use std::{future::Future, net::SocketAddr, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use iroh_base::{PublicKey, RelayUrl, SecretKey};
use iroh_relay::tls::CaTlsConfig;
use rc_ident::{proof::unix_now, relay_code::RelayCode};

use crate::api::{self, ClaimRequest, Guest, GuestsRequest, Invite, InvitesRequest, Kind, MeetRequest, Refusal};

const TIMEOUT: Duration = Duration::from_secs(10);
/// The head start of each address over the next one (Happy Eyeballs).
const HEAD_START: Duration = Duration::from_millis(250);

fn http_builder(ca: &CaTlsConfig) -> Result<reqwest::ClientBuilder> {
    let tls = ca.client_config(iroh_relay::tls::default_provider()).context("TLS setup")?;
    // iroh reaches relays without the system proxy; these calls go the same way.
    Ok(reqwest::Client::builder().tls_backend_preconfigured(tls).no_proxy())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HttpMode { Request(Duration), Watch }

fn http_client(ca: &CaTlsConfig, mode: HttpMode, route: Option<(&str, SocketAddr)>) -> Result<reqwest::Client> {
    let build = || {
        let builder = http_builder(ca)?;
        let builder = match mode {
            HttpMode::Request(timeout) => builder.timeout(timeout),
            HttpMode::Watch => builder.connect_timeout(TIMEOUT).read_timeout(Duration::from_secs(2 * api::WATCH_BEAT + 5)),
        };
        match route {
            Some((host, addr)) => builder.resolve(host, addr),
            None => builder,
        }.build().context("HTTP client")
    };
    let Some(trust) = crate::tls::pool_key(ca) else { return build() };
    type Key = (crate::tls::PoolKey, HttpMode, Option<(String, SocketAddr)>);
    static CLIENTS: std::sync::Mutex<std::collections::VecDeque<(Key, reqwest::Client)>> =
        std::sync::Mutex::new(std::collections::VecDeque::new());
    // Resolver overrides and timeout policies are part of client identity too.
    let key = (trust, mode, route.map(|(h, addr)| (h.to_owned(), addr)));
    let mut clients = CLIENTS.lock().unwrap();
    if let Some((_, client)) = clients.iter().find(|(k, _)| k == &key) {
        return Ok(client.clone());
    }
    let client = build()?;
    if clients.len() == 64 { clients.pop_front(); }
    clients.push_back((key, client.clone()));
    Ok(client)
}

async fn race_dual_stack<T, F, Fut>(relay: &RelayUrl, timeout: Duration, attempt: F) -> Result<Option<T>>
where
    T: Send + 'static,
    F: Fn(&str, SocketAddr) -> Result<Fut>,
    Fut: Future<Output = Result<T>> + Send + 'static,
{
    let Some(url::Host::Domain(host)) = relay.host() else { return Ok(None) };
    let port = relay.port_or_known_default().unwrap_or(443);
    let Ok(Ok(addrs)) = tokio::time::timeout(timeout, tokio::net::lookup_host((host, port))).await else {
        return Ok(None);
    };
    let mut addrs: Vec<_> = addrs.collect();
    if !addrs.iter().any(SocketAddr::is_ipv4) || !addrs.iter().any(SocketAddr::is_ipv6) {
        return Ok(None);
    }
    addrs.sort_unstable();
    addrs.dedup();
    let mut attempts = tokio::task::JoinSet::new();
    for addr in addrs {
        let future = attempt(host, addr)?;
        attempts.spawn(async move { future.await.with_context(|| format!("{addr}")) });
    }
    let mut errors = Vec::new();
    let mut transport_errors_only = true;
    while let Some(res) = attempts.join_next().await {
        match res {
            Ok(Ok(value)) => return Ok(Some(value)),
            Ok(Err(err)) => {
                transport_errors_only &= err
                    .downcast_ref::<reqwest::Error>()
                    .is_some_and(|e| e.is_timeout() || e.is_connect());
                errors.push(format!("{err:#}"));
            }
            Err(err) => {
                transport_errors_only = false;
                errors.push(err.to_string());
            }
        }
    }
    let msg = format!("{relay}: {}", errors.join("; "));
    if transport_errors_only {
        Err(anyhow!(msg).context(RelayUnreachable))
    } else {
        bail!("{msg}")
    }
}

async fn ready_http(
    relay: &RelayUrl,
    ca: &CaTlsConfig,
    mode: HttpMode,
) -> Result<reqwest::Client> {
    let target = api_url(relay, "/ping");
    // Only the read-only probe races. The authenticated request uses the
    // winning client and can reuse its already verified connection.
    let client = race_dual_stack(relay, TIMEOUT, |host, addr| {
        let client = http_client(ca, mode, Some((host, addr)))?;
        let target = target.clone();
        Ok(async move {
            client.get(target).timeout(TIMEOUT).send().await?.error_for_status()?.bytes().await?;
            Ok(client)
        })
    })
    .await?;
    match client {
        Some(client) => Ok(client),
        None => http_client(ca, mode, None),
    }
}

/// `relay` with `path` (its query, the certificate pin, stays).
fn api_url(relay: &RelayUrl, path: &str) -> String {
    let mut u: url::Url = (**relay).clone();
    u.set_path(path);
    u.to_string()
}

/// IPv6 addresses first (`target-plan` 5.5), otherwise as given.
pub fn eyeballs_order(urls: &[RelayUrl]) -> Vec<RelayUrl> {
    let v6 = |u: &RelayUrl| matches!(u.host(), Some(url::Host::Ipv6(_)));
    let mut v: Vec<RelayUrl> = urls.iter().filter(|u| v6(u)).cloned().collect();
    v.extend(urls.iter().filter(|u| !v6(u)).cloned());
    v
}

#[derive(Debug)]
pub struct RelayUnreachable;

impl std::fmt::Display for RelayUnreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("could not reach the relay")
    }
}

impl std::error::Error for RelayUnreachable {}

/// Runs `call` on every address of a relay, IPv6 first, each next one
/// [`HEAD_START`] later or as soon as an earlier one could not reach the
/// relay. The first answer that is not a refusal wins; a refusal counts only
/// when no address gives anything better (one address may refuse a claim
/// key that another just used). `Err` when no address answered at all.
pub async fn race<T, F, Fut>(urls: &[RelayUrl], call: F) -> Result<(RelayUrl, Result<T, Refusal>)>
where
    T: Send + 'static,
    F: Fn(RelayUrl) -> Fut,
    Fut: Future<Output = Result<Result<T, Refusal>>> + Send + 'static,
{
    crate::tls::learn_all(urls);
    let order = eyeballs_order(urls);
    if order.is_empty() {
        bail!("no relay address");
    }
    let mut set = tokio::task::JoinSet::new();
    let mut next = 0;
    let mut refused: Option<(RelayUrl, Refusal)> = None;
    let mut errors = Vec::new();
    let mut transport_errors_only = true;
    loop {
        if next < order.len() && (set.is_empty() || next > 0) {
            let url = order[next].clone();
            let fut = call(url.clone());
            set.spawn(async move { (url, fut.await) });
            next += 1;
        }
        let waited = if next < order.len() {
            tokio::time::timeout(HEAD_START, set.join_next()).await.ok()
        } else {
            Some(set.join_next().await)
        };
        match waited {
            None => continue,
            Some(None) => break,
            Some(Some(Err(e))) => {
                transport_errors_only = false;
                errors.push(format!("{e}"));
            }
            Some(Some(Ok((url, r)))) => match r {
                Ok(Ok(v)) => return Ok((url, Ok(v))),
                Ok(Err(r)) => {
                    refused.get_or_insert((url, r));
                }
                Err(e) => {
                    transport_errors_only &= e.is::<RelayUnreachable>()
                        || e.downcast_ref::<reqwest::Error>()
                            .is_some_and(|e| e.is_timeout() || e.is_connect());
                    errors.push(format!("{e:#}"));
                }
            },
        }
        if set.is_empty() && next >= order.len() {
            break;
        }
    }
    match refused {
        Some((url, r)) => Ok((url, Err(r))),
        None if transport_errors_only => Err(anyhow!(errors.join("; ")).context(RelayUnreachable)),
        None => Err(anyhow!("could not reach the relay: {}", errors.join("; "))),
    }
}

/// `Err` only if the relay could not be reached; its answer is the inner result.
async fn call(ca: CaTlsConfig, relay: RelayUrl, path: &'static str, request: String) -> Result<Result<String, Refusal>> {
    let url = api_url(&relay, path);
    let client = ready_http(&relay, &ca, HttpMode::Request(TIMEOUT)).await?;
    let res = client.post(&url).header(api::HEADER, request).send().await.with_context(|| format!("{relay}"))?;
    let ok = res.status().is_success();
    let body = res.text().await.with_context(|| format!("{relay}"))?;
    if ok {
        return Ok(Ok(body.trim().to_string()));
    }
    match Refusal::from_word(&body) {
        Some(r) => Ok(Err(r)),
        None => bail!("{relay}: not an rc-relay (answered {})", body.chars().take(80).collect::<String>()),
    }
}

/// Makes `device` (named `name`) an owner of the relay in `code`. Returns
/// the relay's addresses, the one that answered first.
pub async fn claim(code: &RelayCode, device: &SecretKey, name: &str, ca: &CaTlsConfig) -> Result<Vec<RelayUrl>> {
    let req = ClaimRequest::new(code.claim_key, device, name).encode();
    let (url, r) = race(&code.urls, |u| call(ca.clone(), u, api::CLAIM_PATH, req.clone())).await?;
    r?;
    let mut urls = vec![url.clone()];
    urls.extend(code.urls.iter().filter(|u| **u != url).cloned());
    Ok(urls)
}

/// Tells the relay, as its owner `device`, the whole list of devices that
/// may use it to reach this owner (replaces the list sent before).
/// Returns any guest IDs the relay kicked and asks this owner to drop.
/// An older relay that does not take phone marks gets the list without them;
/// one that does not take guest names either gets the keys alone.
pub async fn set_guests(relay: &[RelayUrl], device: &SecretKey, ca: &CaTlsConfig, guests: &[Guest]) -> Result<Vec<PublicKey>> {
    let send = |guests: &[Guest]| {
        let req = GuestsRequest::new(device, unix_now(), guests).encode();
        async move { race(relay, |u| call(ca.clone(), u, api::GUESTS_PATH, req.clone())).await }
    };
    let mut r = send(guests).await?.1;
    if r == Err(Refusal::BadRequest) && guests.iter().any(|g| g.phone) {
        let pcs: Vec<Guest> = guests.iter().map(|g| g.clone().with_phone(false)).collect();
        r = send(&pcs).await?.1;
    }
    let body = match r {
        Err(Refusal::BadRequest) if guests.iter().any(|g| !g.name.is_empty() || g.kind != Kind::Unknown) => {
            let plain: Vec<Guest> = guests.iter().map(|g| Guest::from(g.id)).collect();
            send(&plain).await?.1?
        }
        r => r?,
    };
    Ok(parse_dropped(&body))
}

fn parse_dropped(body: &str) -> Vec<PublicKey> {
    let Some(rest) = body.trim().strip_prefix("drop\t") else {
        return Vec::new();
    };
    rest.split('\t').filter_map(|s| s.trim().parse().ok()).collect()
}

/// Tells the relay, as its owner `device`, its connection codes not used
/// yet (replaces the ones sent before).
pub async fn set_invites(relay: &[RelayUrl], device: &SecretKey, ca: &CaTlsConfig, invites: &[Invite]) -> Result<()> {
    let req = InvitesRequest::new(device, unix_now(), invites).encode();
    race(relay, |u| call(ca.clone(), u, api::INVITES_PATH, req.clone())).await?.1?;
    Ok(())
}

/// Brings `owner`'s connection code (its token) to the owner's relay, so
/// that relay lets `device` (named `name`) and the owner reach each other.
pub async fn meet(relay: &[RelayUrl], device: &SecretKey, name: &str, ca: &CaTlsConfig, owner: PublicKey, token: [u8; 8]) -> Result<()> {
    let send = |name: &str| {
        let req = MeetRequest::new(device, owner, token, name).encode();
        async move { race(relay, |u| call(ca.clone(), u, api::MEET_PATH, req.clone())).await }
    };
    match send(name).await?.1 {
        Err(Refusal::BadRequest) if !name.is_empty() => {
            send("").await?.1?;
        }
        r => {
            r?;
        }
    }
    Ok(())
}

/// The relay is older than `/rc/watch`: its owners learn of kicks only when
/// they send their guest list.
#[derive(Debug)]
pub struct NoWatch;

impl std::fmt::Display for NoWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the relay is too old to tell of changes at once")
    }
}

impl std::error::Error for NoWatch {}

/// Keeps `device`'s watch open on the relay (see `api`): calls `sync` on
/// every `sync` line, the first one as soon as it is open. Returns when the
/// relay or the network ends it, or nothing came for twice the beat. The
/// error is a [`Refusal`] or [`NoWatch`] when the relay said so.
pub async fn watch(relay: &[RelayUrl], device: &SecretKey, ca: &CaTlsConfig, sync: impl Fn()) -> Result<()> {
    let req = api::WatchRequest::new(device, unix_now()).encode();
    let open = |u: RelayUrl| {
        let (ca, req) = (ca.clone(), req.clone());
        async move {
            let client = ready_http(&u, &ca, HttpMode::Watch)
            .await?;
            let res = client.post(api_url(&u, api::WATCH_PATH)).header(api::HEADER, req).send().await.with_context(|| format!("{u}"))?;
            if res.status().is_success() {
                return Ok(Ok(Some(res)));
            }
            if res.status() == reqwest::StatusCode::NOT_FOUND {
                return Ok(Ok(None));
            }
            let body = res.text().await.with_context(|| format!("{u}"))?;
            match Refusal::from_word(&body) {
                Some(r) => Ok(Err(r)),
                None => bail!("{u}: not an rc-relay (answered {})", body.chars().take(80).collect::<String>()),
            }
        }
    };
    let (url, r) = race(relay, open).await?;
    let Some(mut res) = r? else { return Err(anyhow::Error::new(NoWatch)) };
    const MAX_WATCH_LINE: usize = 8192;
    let mut line = Vec::new();
    while let Some(chunk) = res.chunk().await.with_context(|| format!("{url}"))? {
        for &b in chunk.iter() {
            if b != b'\n' {
                if line.len() >= MAX_WATCH_LINE {
                    bail!("{url}: watch line exceeded {MAX_WATCH_LINE} bytes");
                }
                line.push(b);
                continue;
            }
            if line == b"sync" {
                sync();
            }
            line.clear();
        }
    }
    Ok(())
}

/// Whether the relay answers its probe (`/ping`) at one of its addresses.
pub async fn ping(relay: &[RelayUrl], ca: &CaTlsConfig) -> Result<RelayUrl> {
    let probe = |u: RelayUrl| {
        let ca = ca.clone();
        async move {
            let client = ready_http(&u, &ca, HttpMode::Request(TIMEOUT)).await?;
            let res = client.get(api_url(&u, "/ping")).send().await.with_context(|| format!("{u}"))?;
            if !res.status().is_success() {
                bail!("{u}: answered {}", res.status());
            }
            Ok(Ok(()))
        }
    };
    Ok(race(relay, probe).await?.0)
}

async fn ping_one_client(client: reqwest::Client, u: RelayUrl) -> Result<Duration> {
    let target = api_url(&u, "/ping");
    let r1 = client.get(&target).send().await.with_context(|| format!("{u}"))?;
    if !r1.status().is_success() {
        bail!("{u}: answered {}", r1.status());
    }
    let _ = r1.bytes().await.with_context(|| format!("{u}"))?;
    let t0 = std::time::Instant::now();
    let r2 = client.get(&target).send().await.with_context(|| format!("{u}"))?;
    if !r2.status().is_success() {
        bail!("{u}: answered {}", r2.status());
    }
    let _ = r2.bytes().await.with_context(|| format!("{u}"))?;
    Ok(t0.elapsed())
}

/// Measures a warm HTTP `/ping` round-trip time against one of the relay's
/// addresses (IPv6 first via `race`), using two sequential requests over the
/// same keep-alive connection so TCP/TLS handshake and transparent proxy
/// TCP-ack shortcuts do not skew the result. For a dual-stack domain, races
/// IPv4 and IPv6 in parallel so a slower first-ranked address family (e.g. IPv4
/// ranked ahead of ULA IPv6 on Windows) does not skew the measured latency.
/// Returns both the winning [`RelayUrl`] and its measured RTT.
pub async fn ping_rtt_url(relay: &[RelayUrl], ca: &CaTlsConfig, timeout: Duration) -> Result<(RelayUrl, Duration)> {
    let ca = ca.clone();
    let probe = |u: RelayUrl| {
        let ca = ca.clone();
        async move {
            let rtt = race_dual_stack(&u, timeout, |host, addr| {
                let client = http_client(&ca, HttpMode::Request(timeout), Some((host, addr)))?;
                Ok(ping_one_client(client, u.clone()))
            })
            .await?;
            if let Some(rtt) = rtt {
                return Ok(Ok(rtt));
            }
            let client = http_client(&ca, HttpMode::Request(timeout), None)?;
            Ok(Ok(ping_one_client(client, u).await?))
        }
    };
    let (url, rtt) = race(relay, probe).await?;
    Ok((url, rtt?))
}

/// Like [`ping_rtt_url`], returning only the measured round-trip duration.
pub async fn ping_rtt(relay: &[RelayUrl], ca: &CaTlsConfig, timeout: Duration) -> Result<Duration> {
    Ok(ping_rtt_url(relay, ca, timeout).await?.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(v: &[&str]) -> Vec<RelayUrl> {
        v.iter().map(|u| u.parse().unwrap()).collect()
    }

    #[test]
    fn ipv6_goes_first() {
        let v = urls(&["https://203.0.113.7:7843", "https://[2001:db8::7]:7843", "https://relay.example.com"]);
        let o = eyeballs_order(&v);
        assert_eq!(o[0].host_str(), Some("[2001:db8::7]"));
        assert_eq!(o[1], v[0]);
        assert_eq!(o[2], v[2]);
    }

    #[test]
    fn api_urls_keep_the_pin() {
        let u: RelayUrl = "https://203.0.113.7:7843/?rc-cert=abc".parse().unwrap();
        assert_eq!(api_url(&u, api::CLAIM_PATH), "https://203.0.113.7:7843/rc/claim?rc-cert=abc");
        let d: RelayUrl = "https://relay.example.com:7843".parse().unwrap();
        assert_eq!(api_url(&d, "/ping"), "https://relay.example.com:7843/ping");
    }

    #[tokio::test]
    async fn race_takes_the_first_good_answer() {
        let v = urls(&["https://203.0.113.7:7843", "https://[2001:db8::7]:7843"]);
        // The IPv6 address is down: the IPv4 one answers.
        let (u, r) = race(&v, |u: RelayUrl| async move {
            if u.host_str() == Some("[2001:db8::7]") { bail!("unreachable") } else { Ok(Ok(1)) }
        })
        .await
        .unwrap();
        assert_eq!((u, r.unwrap()), (v[0].clone(), 1));
        // One refuses, the other (slower) takes it: the take wins.
        let (_, r) = race(&v, |u: RelayUrl| async move {
            if u.host_str() == Some("[2001:db8::7]") {
                Ok(Err(Refusal::UnknownKey))
            } else {
                tokio::time::sleep(Duration::from_millis(400)).await;
                Ok(Ok(2))
            }
        })
        .await
        .unwrap();
        assert_eq!(r.unwrap(), 2);
        // Both refuse.
        let (_, r) = race(&v, |_| async { Ok::<_, anyhow::Error>(Err::<(), _>(Refusal::NotOwner)) }).await.unwrap();
        assert_eq!(r.unwrap_err(), Refusal::NotOwner);
        // Neither answers.
        assert!(race(&v, |_| async { Err::<Result<(), Refusal>, _>(anyhow!("down")) }).await.is_err());
    }

    #[test]
    fn http_with_timeout_builds() {
        assert!(http_client(&crate::tls::ca(), HttpMode::Request(Duration::from_millis(500)), None).is_ok());
    }

    #[test]
    fn pool_requires_fixed_roots_or_the_exact_approved_factory() {
        use crate::tls::pool_key;
        use rustls::pki_types::CertificateDer;
        use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
        let root = |b| CertificateDer::from(vec![b]);
        assert_ne!(pool_key(&CaTlsConfig::embedded()), pool_key(&CaTlsConfig::custom_roots([])));
        assert_ne!(pool_key(&CaTlsConfig::embedded().with_extra_roots([root(1)])),
                   pool_key(&CaTlsConfig::embedded().with_extra_roots([root(2)])));
        assert_eq!(pool_key(&crate::tls::ca()), Some(crate::tls::PoolKey::AppPins));
        let builds = Arc::new(AtomicUsize::new(0));
        let count = builds.clone();
        let custom = CaTlsConfig::custom_server_cert_verifier(Arc::new(move |provider| {
            count.fetch_add(1, Ordering::Relaxed);
            CaTlsConfig::embedded().server_cert_verifier(provider)
        }));
        assert!(pool_key(&custom).is_none());
        for _ in 0..2 { http_client(&custom, HttpMode::Request(TIMEOUT), None).unwrap(); }
        assert_eq!(builds.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn ping_rtt_empty_relay_errors() {
        let err = ping_rtt(&[], &crate::tls::ca(), Duration::from_secs(1)).await;
        assert!(err.is_err());
    }

    #[cfg(feature = "server")]
    #[tokio::test]
    async fn ping_rtt_loopback() {
        use std::net::{Ipv4Addr, SocketAddr, TcpListener};

        let dir = std::env::temp_dir().join(format!("rc-relay-ping-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let (relay, url) = {
            let mut spawned = None;
            for _ in 0..5 {
                let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
                let cfg = crate::config::Config {
                    state_dir: dir.join("state"),
                    http_bind_addr: "127.0.0.1:0".parse().unwrap(),
                    enable_quic_addr_discovery: false,
                    tls: crate::config::Tls {
                        https_bind_addr: SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let resolved = cfg.resolve(&["127.0.0.1".to_string()]).await.unwrap();
                let url = resolved.urls[0].clone();
                if let Ok(r) = crate::server::Relay::spawn(&cfg, resolved).await {
                    spawned = Some((r, url));
                    break;
                }
            }
            spawned.expect("could not bind loopback relay")
        };

        let rtt = ping_rtt(std::slice::from_ref(&url), &crate::tls::ca(), Duration::from_secs(4)).await.unwrap();
        assert!(rtt < Duration::from_secs(2), "unexpectedly slow loopback RTT: {rtt:?}");
        drop(relay);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
