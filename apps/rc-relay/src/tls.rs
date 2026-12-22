//! Certificates of self-hosted relays without a domain name. Such a relay
//! makes its own certificate (see `config`) and puts its fingerprint into
//! every address it hands out: `https://203.0.113.7:7843/?rc-cert=<Base58>`.
//! A client that has seen such an address trusts that certificate for that
//! host; every other certificate is checked the usual way (Mozilla's roots).
//! The address travels in relay codes, connection codes and between
//! devices, so whoever may use the relay learns the fingerprint along with
//! the address.

use std::{
    collections::BTreeSet,
    sync::{Arc, RwLock},
};

use iroh_base::RelayUrl;
use iroh_relay::tls::{CaTlsConfig, FixedTrustKey, ServerCertVerifierBuilder};
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::CryptoProvider,
    pki_types::{CertificateDer, ServerName, UnixTime},
};

/// The query key of the fingerprint in a relay URL.
pub const PIN_KEY: &str = "rc-cert";

/// (host, fingerprint): the certificate trusted for that host.
type PinSet = BTreeSet<(String, [u8; 32])>;
static PINS: RwLock<PinSet> = RwLock::new(BTreeSet::new());

/// The fingerprint of a certificate (DER).
pub fn fingerprint(cert_der: &[u8]) -> [u8; 32] {
    *blake3::hash(cert_der).as_bytes()
}

/// `url` with the fingerprint of `cert_der` in it.
pub fn pinned_url(url: &RelayUrl, cert_der: &[u8]) -> RelayUrl {
    let mut u: url::Url = (**url).clone();
    u.query_pairs_mut().clear().append_pair(PIN_KEY, &bs58::encode(fingerprint(cert_der)).into_string());
    RelayUrl::from(u)
}

/// The fingerprint in `url`, if it has one.
pub fn pin_of(url: &RelayUrl) -> Option<[u8; 32]> {
    let (_, v) = url.query_pairs().find(|(k, _)| k == PIN_KEY)?;
    bs58::decode(v.as_ref()).into_vec().ok()?.try_into().ok()
}

/// A host as TLS names it: an IP address without brackets, a name in lower case without the final dot.
fn host_key(url: &RelayUrl) -> Option<String> {
    Some(match url.host()? {
        url::Host::Ipv4(a) => a.to_string(),
        url::Host::Ipv6(a) => a.to_string(),
        url::Host::Domain(d) => d.trim_end_matches('.').to_ascii_lowercase(),
    })
}

fn name_key(name: &ServerName<'_>) -> String {
    match name {
        ServerName::IpAddress(ip) => std::net::IpAddr::from(*ip).to_string(),
        other => other.to_str().trim_end_matches('.').to_ascii_lowercase(),
    }
}

fn pin_entry(url: &RelayUrl) -> Option<(String, [u8; 32])> {
    Some((host_key(url)?, pin_of(url)?))
}

/// From now on, trust the certificate pinned in `url` (if any) for its host.
pub fn learn(url: &RelayUrl) {
    if let Some(key) = pin_entry(url) {
        if !PINS.read().unwrap().contains(&key) {
            PINS.write().unwrap().insert(key);
        }
    }
}

pub fn learn_all<'a>(urls: impl IntoIterator<Item = &'a RelayUrl>) {
    urls.into_iter().for_each(learn);
}

/// What every TLS connection of the app and of `rc-relay`'s client side
/// trusts: the pinned certificates, else Mozilla's roots.
pub fn ca() -> CaTlsConfig {
    CaTlsConfig::custom_server_cert_verifier(pin_factory().clone())
}

fn pin_factory() -> &'static ServerCertVerifierBuilder {
    static FACTORY: std::sync::OnceLock<ServerCertVerifierBuilder> = std::sync::OnceLock::new();
    FACTORY.get_or_init(|| verifier_factory(None))
}

/// Trust only this session's extra pins, in addition to Mozilla's roots.
/// A distinct factory also keeps this policy out of the dynamic client pool.
pub fn ca_with_pins<'a>(urls: impl IntoIterator<Item = &'a RelayUrl>) -> CaTlsConfig {
    let pins = urls.into_iter().filter_map(pin_entry).collect();
    CaTlsConfig::custom_server_cert_verifier(verifier_factory(Some(Arc::new(pins))))
}

fn verifier_factory(snapshot: Option<Arc<PinSet>>) -> ServerCertVerifierBuilder {
    Arc::new(move |provider| {
        let web = CaTlsConfig::embedded().server_cert_verifier(provider.clone())?;
        Ok(Arc::new(Pinned { web, provider, snapshot: snapshot.clone() }))
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PoolKey {
    Fixed(FixedTrustKey),
    AppPins,
}

pub(crate) fn pool_key(ca: &CaTlsConfig) -> Option<PoolKey> {
    if ca.uses_verifier_factory(pin_factory()) {
        Some(PoolKey::AppPins)
    } else {
        ca.fixed_trust_key().map(PoolKey::Fixed)
    }
}

#[derive(Debug)]
struct Pinned {
    snapshot: Option<Arc<PinSet>>,
    web: Arc<dyn ServerCertVerifier>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let key = (name_key(server_name), fingerprint(end_entity));
        let pinned = match &self.snapshot {
            Some(pins) => pins.contains(&key),
            None => PINS.read().unwrap().contains(&key),
        };
        if pinned {
            return Ok(ServerCertVerified::assertion());
        }
        self.web.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_ride_in_the_url() {
        let url: RelayUrl = "https://203.0.113.7:7843".parse().unwrap();
        assert_eq!(pin_of(&url), None);
        let p = pinned_url(&url, b"certificate");
        assert_eq!(pin_of(&p), Some(fingerprint(b"certificate")));
        assert_eq!(p.host_str(), Some("203.0.113.7"));
        assert_eq!(p.port(), Some(7843));
        assert!(p.as_str().starts_with("https://203.0.113.7:7843/?rc-cert="), "{p}");
        let back: RelayUrl = p.to_string().parse().unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn session_verifiers_do_not_share_or_learn_each_others_pins() {
        let host = "tls-snapshot.test";
        let base = format!("https://{host}/").parse().unwrap();
        let p1 = pinned_url(&base, b"P1");
        let p2 = pinned_url(&base, b"P2");
        let a = ca_with_pins([&p1]);
        let b = ca_with_pins([&p2]);
        assert!(pool_key(&a).is_none() && pool_key(&b).is_none());
        let verifier = |ca: &CaTlsConfig| ca.server_cert_verifier(iroh_relay::tls::default_provider()).unwrap();
        let (a, b, dynamic) = (verifier(&a), verifier(&b), verifier(&ca()));
        let accepts = |v: &dyn ServerCertVerifier, cert: &[u8]| {
            v.verify_server_cert(&cert.into(), &[], &host.try_into().unwrap(), &[], UnixTime::now()).is_ok()
        };
        for (cert, expected) in [(b"P1", [true, false]), (b"P2", [false, true])] {
            assert_eq!([accepts(&*a, cert), accepts(&*b, cert)], expected);
            assert!(!accepts(&*dynamic, cert));
        }
        learn(&pinned_url(&base, b"node"));
        assert!(accepts(&*dynamic, b"node"));
        assert!(!accepts(&*a, b"node") && !accepts(&*b, b"node"));
    }

    #[test]
    fn pins_are_per_host() {
        let key = |u: &str| host_key(&u.parse().unwrap()).unwrap();
        let name = |s: &str| name_key(&ServerName::try_from(s.to_string()).unwrap());
        assert_eq!(key("https://203.0.113.7:7843"), name("203.0.113.7"));
        assert_eq!(key("https://[2001:db8::7]:7843"), name("2001:db8::7"));
        assert_eq!(key("https://Relay.Example.com./"), name("relay.example.com"));
    }
}
