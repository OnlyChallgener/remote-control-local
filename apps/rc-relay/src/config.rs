//! `config.toml`, all keys optional: the keys iroh-relay uses for the same
//! things, plus where the relay keeps its state and the addresses clients
//! reach it at. Without a file the relay runs on its defaults: its public IP
//! addresses, ports 7843 (HTTPS) and 7842 (QUIC), and a certificate of its
//! own whose fingerprint rides in the addresses it hands out (see
//! `rc_relay::tls`), so nothing needs setting up.
//!
//! With a domain name and a certificate for it:
//!
//! ```toml
//! state_dir = "/var/lib/rc-relay"
//! # What goes into relay codes: a domain name, or one URL per address family.
//! public_urls = ["https://relay.example.com:7843"]
//! http_bind_addr = "127.0.0.1:7841"      # captive-portal probe (plain HTTP)
//! enable_quic_addr_discovery = true
//!
//! [tls]
//! https_bind_addr = "[::]:7843"           # relay, /rc/claim, /rc/guests, /rc/invites, /rc/meet
//! quic_bind_addr = "[::]:7842"            # QUIC address discovery
//! cert_mode = "Reloading"                 # or "Manual" (read once); default "SelfSigned"
//! manual_cert_path = "/etc/rc-relay/tls/cert.pem"
//! manual_key_path = "/etc/rc-relay/tls/key.pem"
//! ```

use std::{
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use iroh_base::RelayUrl;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use serde::Deserialize;
use tracing::{info, warn};

// RelayCode::encode stores each URL length in one byte and permits up to four URLs.
const MAX_PUBLIC_URLS: usize = 4;
const MAX_RELAY_URL_LEN: usize = 255;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_state")]
    pub state_dir: PathBuf,
    /// Empty: `https://<ip>:<port>` for each public IP of this server (one
    /// IPv4, one IPv6), found at start.
    #[serde(default)]
    pub public_urls: Vec<String>,
    #[serde(default = "default_http")]
    pub http_bind_addr: SocketAddr,
    #[serde(default = "yes")]
    pub enable_quic_addr_discovery: bool,
    #[serde(default)]
    pub tls: Tls,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tls {
    #[serde(default = "default_https")]
    pub https_bind_addr: SocketAddr,
    /// Default: the HTTPS address with port 7842.
    pub quic_bind_addr: Option<SocketAddr>,
    #[serde(default)]
    pub cert_mode: CertMode,
    pub manual_cert_path: Option<PathBuf>,
    pub manual_key_path: Option<PathBuf>,
}

impl Default for Tls {
    fn default() -> Tls {
        Tls {
            https_bind_addr: default_https(),
            quic_bind_addr: None,
            cert_mode: CertMode::default(),
            manual_cert_path: None,
            manual_key_path: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
pub enum CertMode {
    /// Read the files once at start.
    Manual,
    /// Read them again every day (a renewed certificate is picked up).
    Reloading,
    /// A certificate the relay makes itself (kept in the state directory);
    /// clients trust it by the fingerprint in the relay's addresses.
    #[default]
    SelfSigned,
}

/// What the relay serves with: its addresses and its TLS setup.
pub struct Resolved {
    pub urls: Vec<RelayUrl>,
    pub server_tls: rustls::ServerConfig,
}

fn default_state() -> PathBuf {
    PathBuf::from(if cfg!(unix) { "/var/lib/rc-relay" } else { "rc-relay-state" })
}

fn default_http() -> SocketAddr {
    "127.0.0.1:7841".parse().expect("valid")
}

fn default_https() -> SocketAddr {
    "[::]:7843".parse().expect("valid")
}

fn yes() -> bool {
    true
}

impl Default for Config {
    fn default() -> Config {
        Config {
            state_dir: default_state(),
            public_urls: Vec::new(),
            http_bind_addr: default_http(),
            enable_quic_addr_discovery: true,
            tls: Tls::default(),
        }
    }
}

impl Config {
    /// The file at `path`; the defaults when there is none and `required` is false.
    pub fn load(path: &Path, required: bool) -> Result<Config> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !required => return Ok(Config::default()),
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        let c: Config = toml::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        c.check()?;
        Ok(c)
    }

    fn check(&self) -> Result<()> {
        if self.public_urls.len() > MAX_PUBLIC_URLS {
            bail!("public_urls: give at most {MAX_PUBLIC_URLS} URLs clients reach this relay at");
        }
        if self.tls.cert_mode != CertMode::SelfSigned {
            if self.tls.manual_cert_path.is_none() || self.tls.manual_key_path.is_none() {
                bail!("[tls]: cert_mode {:?} needs manual_cert_path and manual_key_path", self.tls.cert_mode);
            }
            if self.public_urls.is_empty() {
                bail!("public_urls: a certificate file is for a name; give the URLs it is for");
            }
        }
        check_url_lengths(&self.configured_urls()?)
    }

    fn configured_urls(&self) -> Result<Vec<RelayUrl>> {
        self.public_urls
            .iter()
            .map(|u| {
                if !u.starts_with("https://") {
                    bail!("public_urls: {u} must start with https://");
                }
                u.parse().map_err(|e| anyhow!("public_urls: {u}: {e}"))
            })
            .collect()
    }

    pub fn quic_bind_addr(&self) -> SocketAddr {
        self.tls.quic_bind_addr.unwrap_or_else(|| SocketAddr::new(self.tls.https_bind_addr.ip(), 7842))
    }

    fn urls_file(&self) -> PathBuf {
        self.state_dir.join("urls.txt")
    }

    /// The addresses `serve` printed last time (for the management screen and `codes`).
    pub fn saved_urls(&self) -> Result<Vec<RelayUrl>> {
        let text = std::fs::read_to_string(self.urls_file())
            .with_context(|| format!("{}: run `rc-relay serve` once first", self.urls_file().display()))?;
        text.lines().filter(|l| !l.trim().is_empty()).map(|l| l.trim().parse().map_err(|e| anyhow!("{l}: {e}"))).collect()
    }

    /// The addresses and the TLS setup. `public`: hosts or IPs to use instead
    /// of the ones found (`serve --public`).
    pub async fn resolve(&self, public: &[String]) -> Result<Resolved> {
        if public.len() > MAX_PUBLIC_URLS {
            bail!("--public / RC_RELAY_PUBLIC: give at most {MAX_PUBLIC_URLS} addresses");
        }
        if self.public_urls.len() > MAX_PUBLIC_URLS {
            bail!("relay codes support at most {MAX_PUBLIC_URLS} public URLs");
        }
        let provider = iroh_relay::tls::default_provider();
        let builder = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .expect("protocols supported by ring")
            .with_no_client_auth();
        let port = self.tls.https_bind_addr.port();
        let mut pending_tls: Option<(PathBuf, String, String)> = None;
        let (urls, server_tls) = match self.tls.cert_mode {
            CertMode::SelfSigned => {
                let mut raw_urls = self.configured_urls()?;
                if raw_urls.is_empty() {
                    let hosts = if public.is_empty() { public_ips().await? } else { public.to_vec() };
                    raw_urls = hosts.iter().map(|h| host_url(h, port)).collect::<Result<_>>()?;
                }
                if raw_urls.is_empty() {
                    bail!("no address for this relay: give one with --public <IP>");
                }
                if raw_urls.len() > MAX_PUBLIC_URLS {
                    bail!("relay codes support at most {MAX_PUBLIC_URLS} public URLs");
                }
                check_url_lengths(&raw_urls)?;
                let tls_dir = self.state_dir.join("tls");
                let (cert, key, generated) = prepare_self_signed(&tls_dir)?;
                let urls: Vec<RelayUrl> = raw_urls.iter().map(|u| crate::tls::pinned_url(u, &cert)).collect();
                check_url_lengths(&urls)?;
                if let Some((cert_pem, key_pem)) = generated {
                    pending_tls = Some((tls_dir, cert_pem, key_pem));
                }
                let tls = builder.with_single_cert(vec![cert], key).context("certificate and key")?;
                (urls, tls)
            }
            mode => {
                let (cert, key) = (self.tls.manual_cert_path.clone().expect("checked"), self.tls.manual_key_path.clone().expect("checked"));
                let mut urls = self.configured_urls()?;
                if !public.is_empty() {
                    urls = public.iter().map(|h| host_url(h, port)).collect::<Result<_>>()?;
                }
                if urls.is_empty() {
                    bail!("no address for this relay: give one with --public <IP>");
                }
                if urls.len() > MAX_PUBLIC_URLS {
                    bail!("relay codes support at most {MAX_PUBLIC_URLS} public URLs");
                }
                check_url_lengths(&urls)?;
                let tls = if mode == CertMode::Manual {
                    let certs = CertificateDer::pem_file_iter(&cert)
                        .with_context(|| format!("open {}", cert.display()))?
                        .collect::<Result<Vec<_>, _>>()
                        .with_context(|| format!("read certificates from {}", cert.display()))?;
                    let key = PrivateKeyDer::from_pem_file(&key).with_context(|| format!("read key from {}", key.display()))?;
                    builder.with_single_cert(certs, key).context("certificate and key")?
                } else {
                    let resolver = iroh_relay::server::reloading_resolver(
                        &provider,
                        cert,
                        key,
                        iroh_relay::server::DEFAULT_CERT_RELOAD_INTERVAL,
                    )
                    .await
                    .map_err(|e| anyhow!("certificate: {e:#}"))?;
                    builder.with_cert_resolver(resolver)
                };
                (urls, tls)
            }
        };
        if let Some((tls_dir, cert_pem, key_pem)) = pending_tls {
            std::fs::create_dir_all(&tls_dir).with_context(|| format!("create {}", tls_dir.display()))?;
            let (cp, kp) = (tls_dir.join("cert.pem"), tls_dir.join("key.pem"));
            std::fs::write(&kp, key_pem).with_context(|| format!("write {}", kp.display()))?;
            std::fs::write(&cp, cert_pem).with_context(|| format!("write {}", cp.display()))?;
            info!("made a certificate: {}", cp.display());
        }
        Ok(Resolved { urls, server_tls })
    }

    pub(crate) fn save_urls(&self, urls: &[RelayUrl]) -> Result<()> {
        std::fs::create_dir_all(&self.state_dir).with_context(|| format!("create {}", self.state_dir.display()))?;
        let text: String = urls.iter().map(|u| format!("{u}\n")).collect();
        std::fs::write(self.urls_file(), text).with_context(|| format!("write {}", self.urls_file().display()))
    }
}

fn check_url_lengths(urls: &[RelayUrl]) -> Result<()> {
    for (i, url) in urls.iter().enumerate() {
        let len = url.as_str().len();
        if len > MAX_RELAY_URL_LEN {
            bail!("public URL {} is {len} bytes; relay codes allow at most {MAX_RELAY_URL_LEN} bytes per URL", i + 1);
        }
    }
    Ok(())
}

/// `https://<host>:<port>` (an IPv6 address in brackets), or `host` itself if it is a URL.
fn host_url(host: &str, port: u16) -> Result<RelayUrl> {
    let h = host.trim();
    let s = if h.starts_with("https://") {
        h.to_string()
    } else if let Ok(IpAddr::V6(ip)) = h.trim_matches(['[', ']']).parse::<IpAddr>() {
        format!("https://[{ip}]:{port}")
    } else if h.contains(':') {
        format!("https://{h}")
    } else {
        format!("https://{h}:{port}")
    };
    s.parse().map_err(|e| anyhow!("{host}: {e}"))
}

/// Loads an existing self-signed certificate or generates one in memory so callers
/// can validate pinned URLs before creating `dir` on disk.
fn prepare_self_signed(dir: &Path) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>, Option<(String, String)>)> {
    let (cp, kp) = (dir.join("cert.pem"), dir.join("key.pem"));
    if cp.exists() && kp.exists() {
        let cert = CertificateDer::from_pem_file(&cp).with_context(|| format!("read {}", cp.display()))?;
        let key = PrivateKeyDer::from_pem_file(&kp).with_context(|| format!("read {}", kp.display()))?;
        return Ok((cert, key, None));
    }
    let ck = rcgen::generate_simple_self_signed(vec!["rc-relay".to_string()]).context("make a certificate")?;
    let cert_pem = ck.cert.pem();
    let key_pem = ck.signing_key.serialize_pem();
    let cert = CertificateDer::from_pem_slice(cert_pem.as_bytes()).context("parse generated certificate")?;
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes()).context("parse generated key")?;
    Ok((cert, key, Some((cert_pem, key_pem))))
}

/// Whether `a` is a globally routable public IPv4 address (excluding private,
/// loopback, link-local, CGNAT `100.64.0.0/10`, benchmark/Fake-IP
/// `198.18.0.0/15`, multicast, documentation, and reserved ranges).
fn is_public_ipv4(a: std::net::Ipv4Addr) -> bool {
    let o = a.octets();
    !(a.is_private()
        || a.is_loopback()
        || a.is_link_local()
        || a.is_unspecified()
        || a.is_broadcast()
        || a.is_multicast()
        || a.is_documentation()
        || o[0] == 0
        || (o[0] == 100 && (o[1] & 0xc0) == 64)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || (o[0] == 198 && (o[1] & 0xfe) == 18)
        || o[0] >= 240)
}

/// Parses a plain-text response (trimmed) into a public IPv4 address.
fn parse_public_ipv4(text: &str) -> Option<std::net::Ipv4Addr> {
    let ip: std::net::Ipv4Addr = text.trim().parse().ok()?;
    is_public_ipv4(ip).then_some(ip)
}

fn public_ipv6(iface: &netdev::Interface) -> Option<std::net::Ipv6Addr> {
    iface.ipv6.iter().zip(&iface.ipv6_addr_flags)
        .filter(|(_, f)| !f.temporary && !f.deprecated && !f.duplicated)
        .map(|(net, _)| net.addr())
        .find(|a| (a.segments()[0] & 0xe000) == 0x2000)
}

/// This server's public IPs: an IPv6 and an IPv4 address on its network
/// interfaces; when no interface has a public IPv4 (behind 1:1 NAT, as on
/// Alibaba Cloud / Tencent Cloud / AWS, or in a container), probes cloud
/// metadata and multiple public IP echo services (both China-accessible and
/// global).
pub async fn public_ips() -> Result<Vec<String>> {
    let mut v6 = None;
    let mut v4 = None;
    for i in netdev::get_interfaces() {
        if !i.is_up() || i.is_loopback() {
            continue;
        }
        if v6.is_none() {
            v6 = public_ipv6(&i);
        }
        if v4.is_none() {
            v4 = i.ipv4.iter().map(|n| n.addr()).find(|a| is_public_ipv4(*a));
        }
    }
    let v4 = match v4 {
        Some(a) => Some(a.to_string()),
        None => match discover_public_ipv4().await {
            Ok(a) => Some(a),
            Err(e) => {
                warn!("public IPv4: {e:#}");
                None
            }
        },
    };
    let found: Vec<String> = v6.map(|a| a.to_string()).into_iter().chain(v4).collect();
    if found.is_empty() {
        bail!("found no public IP of this server: give it with --public <IP>");
    }
    info!("public addresses: {}", found.join(", "));
    Ok(found)
}

fn build_probe_clients() -> Result<(reqwest::Client, reqwest::Client)> {
    let tls = crate::tls::ca().client_config(iroh_relay::tls::default_provider()).context("TLS setup")?;
    // Even HTTP-only clients must pass `tls_backend_preconfigured` because
    // `reqwest` is compiled with `rustls-no-provider` and panics on `.build()`
    // if no global rustls `CryptoProvider` has been installed yet.
    let meta_client = reqwest::Client::builder()
        .tls_backend_preconfigured(tls.clone())
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_millis(300))
        .timeout(Duration::from_millis(800))
        .build()?;
    let public_client = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .no_proxy()
        .local_address(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED))
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_millis(1500))
        .timeout(Duration::from_secs(3))
        .build()?;
    Ok((meta_client, public_client))
}

async fn read_capped_text(mut resp: reqwest::Response, max_bytes: usize) -> Result<String> {
    let mut buf = Vec::with_capacity(max_bytes.min(64));
    while let Some(chunk) = resp.chunk().await? {
        let take = (max_bytes - buf.len()).min(chunk.len());
        buf.extend_from_slice(&chunk[..take]);
        if buf.len() >= max_bytes {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

async fn probe_url_ipv4(client: reqwest::Client, url: &'static str) -> std::result::Result<(&'static str, std::net::Ipv4Addr), String> {
    let resp = client
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("{url}: {e}"))?;
    let text = read_capped_text(resp, 64).await.map_err(|e| format!("{url}: {e}"))?;
    parse_public_ipv4(&text)
        .map(|ip| (url, ip))
        .ok_or_else(|| format!("{url}: invalid IP {:?}", text.trim()))
}

async fn probe_aliyun_metadata(client: reqwest::Client) -> std::result::Result<(&'static str, std::net::Ipv4Addr), String> {
    let token = match client
        .put("http://100.100.100.200/latest/api/token")
        .header("X-aliyun-ecs-metadata-token-ttl-seconds", "60")
        .send()
        .await
        .and_then(|r| r.error_for_status())
    {
        Ok(resp) => read_capped_text(resp, 256).await.ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
        Err(_) => None,
    };

    let mut last_err = String::new();
    for url in [
        "http://100.100.100.200/latest/meta-data/eipv4",
        "http://100.100.100.200/latest/meta-data/public-ipv4",
    ] {
        let mut req = client.get(url);
        if let Some(tok) = &token {
            req = req.header("X-aliyun-ecs-metadata-token", tok);
        }
        match req.send().await.and_then(|r| r.error_for_status()) {
            Ok(resp) => match read_capped_text(resp, 64).await {
                Ok(text) => {
                    if let Some(ip) = parse_public_ipv4(&text) {
                        return Ok((url, ip));
                    }
                    last_err = format!("{url}: invalid IP {:?}", text.trim());
                }
                Err(e) => last_err = format!("{url}: {e}"),
            },
            Err(e) => last_err = format!("{url}: {e}"),
        }
    }
    Err(last_err)
}

async fn race_probes(mut set: tokio::task::JoinSet<std::result::Result<(&'static str, std::net::Ipv4Addr), String>>, errors: &mut Vec<String>) -> Option<String> {
    while let Some(res) = set.join_next().await {
        match res {
            Ok(Ok((url, ip))) => {
                set.abort_all();
                info!("discovered public IPv4 {ip} via {url}");
                return Some(ip.to_string());
            }
            Ok(Err(e)) => errors.push(e),
            Err(e) => errors.push(format!("probe task failed: {e}")),
        }
    }
    None
}

async fn discover_public_ipv4() -> Result<String> {
    let (meta_client, public_client) = build_probe_clients()?;
    let mut errors = Vec::new();

    // Phase 1: fast concurrent cloud metadata probes (Alibaba Cloud IMDSv1/v2,
    // Tencent Cloud link-local IP + internal DNS).
    let mut meta_set = tokio::task::JoinSet::new();
    meta_set.spawn(probe_aliyun_metadata(meta_client.clone()));
    for url in [
        "http://169.254.0.23/latest/meta-data/public-ipv4",
        "http://metadata.tencentyun.com/latest/meta-data/public-ipv4",
    ] {
        meta_set.spawn(probe_url_ipv4(meta_client.clone(), url));
    }
    if let Some(ip) = race_probes(meta_set, &mut errors).await {
        return Ok(ip);
    }

    // Phase 2: concurrent public HTTPS IPv4 echo services (China-accessible + global).
    let mut pub_set = tokio::task::JoinSet::new();
    for url in [
        "https://myip.ipip.net/s",
        "https://api.ipify.org",
        "https://ipv4.icanhazip.com",
        "https://ifconfig.me/ip",
    ] {
        pub_set.spawn(probe_url_ipv4(public_client.clone(), url));
    }
    if let Some(ip) = race_probes(pub_set, &mut errors).await {
        return Ok(ip);
    }

    bail!("all public IPv4 probes failed ({})", errors.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_clients_build_without_default_rustls_provider() {
        build_probe_clients().expect("probe clients must not panic under rustls-no-provider");
    }

    #[test]
    fn public_ipv6_skips_unstable_and_duplicate_addresses() {
        let mut iface = netdev::Interface::dummy();
        iface.ipv6 = ["fd00::1/64", "2001:db8::2/64", "2001:db8::3/64", "2001:db8::4/64"]
            .map(|s| s.parse().unwrap()).to_vec();
        iface.ipv6_addr_flags = vec![Default::default(); iface.ipv6.len()];
        iface.ipv6_addr_flags[1].temporary = true;
        iface.ipv6_addr_flags[2].deprecated = true;
        iface.ipv6_addr_flags[3].duplicated = true;
        assert_eq!(public_ipv6(&iface), None);
        iface.ipv6.push("2001:db8::5/64".parse().unwrap());
        iface.ipv6_addr_flags.push(Default::default());
        assert_eq!(public_ipv6(&iface), Some("2001:db8::5".parse().unwrap()));
    }

    #[test]
    fn parse_public_ipv4_accepts_public_and_rejects_private_or_garbage() {
        assert_eq!(parse_public_ipv4(" 47.113.10.20 \n").map(|ip| ip.to_string()).as_deref(), Some("47.113.10.20"));
        assert!(parse_public_ipv4("127.0.0.1").is_none());
        assert!(parse_public_ipv4("10.0.0.1").is_none());
        assert!(parse_public_ipv4("100.100.100.200").is_none());
        assert!(parse_public_ipv4("198.18.0.1").is_none());
        assert!(parse_public_ipv4("203.0.113.7").is_none());
        assert!(parse_public_ipv4("224.0.0.1").is_none());
        assert!(parse_public_ipv4("240.0.0.1").is_none());
        assert!(parse_public_ipv4("0.1.2.3").is_none());
        assert!(parse_public_ipv4("192.0.0.1").is_none());
        assert!(parse_public_ipv4("2406:da18:11e2:c500::1").is_none());
        assert!(parse_public_ipv4("<html>404</html>").is_none());
    }

    #[test]
    fn parses_the_documented_example() {
        let doc = include_str!("config.rs");
        let toml: String = doc
            .lines()
            .skip_while(|l| !l.starts_with("//! ```toml"))
            .skip(1)
            .take_while(|l| !l.starts_with("//! ```"))
            .map(|l| l.strip_prefix("//! ").or_else(|| l.strip_prefix("//!")).unwrap_or(l).to_string() + "\n")
            .collect();
        let c: Config = toml::from_str(&toml).unwrap();
        c.check().unwrap();
        assert_eq!(c.configured_urls().unwrap().len(), 1);
        assert_eq!(c.tls.cert_mode, CertMode::Reloading);
        assert_eq!(c.quic_bind_addr(), "[::]:7842".parse().unwrap());
        assert!(
            toml::from_str::<Config>(&format!("{toml}\naccess = \"everyone\"\n")).is_err(),
            "unknown keys are errors"
        );
        let example: Config = toml::from_str(include_str!("../deploy/config.example.toml")).unwrap();
        example.check().unwrap();
    }

    #[test]
    fn nothing_to_set_up() {
        let c: Config = toml::from_str("").unwrap();
        c.check().unwrap();
        assert_eq!(c.tls.cert_mode, CertMode::SelfSigned);
        assert_eq!(c.tls.https_bind_addr.port(), 7843);
        assert_eq!(c.quic_bind_addr().port(), 7842);
        let missing = Config::load(Path::new("no-such-dir/config.toml"), false).unwrap();
        assert!(missing.public_urls.is_empty());
        assert!(Config::load(Path::new("no-such-dir/config.toml"), true).is_err());
        let bad: Config = toml::from_str("[tls]\ncert_mode = \"Manual\"\n").unwrap();
        assert!(bad.check().is_err(), "a certificate file needs its paths and URLs");
    }

    #[test]
    fn hosts_become_urls() {
        assert_eq!(host_url("203.0.113.7", 7843).unwrap().as_str(), "https://203.0.113.7:7843/");
        assert_eq!(host_url("2001:db8::7", 7843).unwrap().as_str(), "https://[2001:db8::7]:7843/");
        assert_eq!(host_url("[2001:db8::7]", 7843).unwrap().as_str(), "https://[2001:db8::7]:7843/");
        assert_eq!(host_url("relay.example.com", 443).unwrap().as_str(), "https://relay.example.com/");
        assert_eq!(host_url("relay.example.com:9000", 7843).unwrap().as_str(), "https://relay.example.com:9000/");
    }

    #[tokio::test]
    async fn too_many_public_addresses_fail_before_tls_or_state_creation() {
        let dir = std::env::temp_dir().join(format!("rc-relay-public-count-{}", std::process::id()));
        let mut c = Config { state_dir: dir.clone(), ..Config::default() };
        let public: Vec<_> = (1..=5).map(|n| format!("203.0.113.{n}")).collect();
        for mode in [CertMode::SelfSigned, CertMode::Manual] {
            c.tls.cert_mode = mode;
            if mode == CertMode::Manual {
                c.public_urls = vec!["https://relay.example.com".into()];
                c.tls.manual_cert_path = Some(dir.join("cert.pem"));
                c.tls.manual_key_path = Some(dir.join("key.pem"));
            }
            c.check().unwrap();
            let err = c.resolve(&public).await.err().expect("five addresses must fail");
            assert!(err.to_string().contains("at most 4"), "{err}");
            assert!(!dir.exists());
        }
    }

    #[tokio::test]
    async fn configured_urls_must_fit_relay_codes() {
        let dir = std::env::temp_dir().join(format!("rc-relay-config-limits-{}", std::process::id()));
        let mut c = Config { state_dir: dir, public_urls: vec!["https://relay.example.com".into(); 5], ..Config::default() };
        assert!(c.check().unwrap_err().to_string().contains("at most 4"));
        let err = c.resolve(&[]).await.err().expect("five resolved URLs must fail");
        assert!(err.to_string().contains("at most 4"), "{err}");
        assert!(!c.urls_file().exists());
        assert!(!c.state_dir.exists());
        c.public_urls = vec![format!("https://relay.example.com/{}", "a".repeat(255))];
        assert!(c.check().unwrap_err().to_string().contains("255 bytes"));
        assert!(c.resolve(&[]).await.is_err());
        assert!(!c.state_dir.exists());
    }

    #[tokio::test]
    async fn four_urls_fit_until_the_pinned_url_exceeds_255_bytes() {
        use rc_ident::relay_code::RelayCode;

        let dir = std::env::temp_dir().join(format!("rc-relay-pin-length-{}", std::process::id()));
        let c = Config { state_dir: dir, ..Config::default() };
        // Measure the actual pin: the Base58 length varies with the certificate.
        let mut public: Vec<_> = (1..=4).map(|n| format!("https://203.0.113.{n}/")).collect();
        let first = c.resolve(&public).await.unwrap();
        public[3].push_str(&"a".repeat(255 - first.urls[3].as_str().len()));
        let urls = c.resolve(&public).await.unwrap().urls;
        assert_eq!(urls.len(), 4);
        assert_eq!(urls[3].as_str().len(), 255);
        assert!(!c.urls_file().exists());
        c.save_urls(&urls).unwrap();
        assert_eq!(c.saved_urls().unwrap(), urls);
        let code = RelayCode { urls, claim_key: [0; 16] };
        assert_eq!(RelayCode::decode(&code.encode()).unwrap(), code);

        public[3].push('a');
        let err = c.resolve(&public).await.err().expect("256-byte pinned URL must fail");
        assert!(err.to_string().contains("256 bytes"), "{err}");
        assert_eq!(c.saved_urls().unwrap(), code.urls);
        std::fs::remove_dir_all(&c.state_dir).unwrap();
    }

    #[tokio::test]
    async fn self_signed_urls_carry_the_pin() {
        let dir = std::env::temp_dir().join(format!("rc-relay-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let c = Config { state_dir: dir.clone(), ..Config::default() };
        let r = c.resolve(&["203.0.113.7".into(), "2001:db8::7".into()]).await.unwrap();
        assert_eq!(r.urls.len(), 2);
        let pin = crate::tls::pin_of(&r.urls[0]).unwrap();
        assert_eq!(crate::tls::pin_of(&r.urls[1]), Some(pin));
        // The certificate is kept: the same pin next time.
        let again = c.resolve(&["203.0.113.7".into()]).await.unwrap();
        assert_eq!(crate::tls::pin_of(&again.urls[0]), Some(pin));
        assert!(!c.urls_file().exists());
        c.save_urls(&again.urls).unwrap();
        assert_eq!(c.saved_urls().unwrap(), again.urls);
        c.resolve(&["203.0.113.8".into()]).await.unwrap();
        assert_eq!(c.saved_urls().unwrap(), again.urls);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
