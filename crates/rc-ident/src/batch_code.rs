//! Batch enrollment code `rcb1…`: a reusable, time- and quota-bounded code
//! issued by a controller so freshly deployed hosts can enroll themselves into
//! the controller's device list (strictly one-way: controller can manage the
//! host, never the reverse).
//!
//! Payload: version 1, controller key (32 bytes), 16-byte random token, where
//! to find the controller (0 nowhere, 1 relay: URL count + per-URL length &
//! UTF-8, 2 public relay number), address count, per address 4 or 6 + IP +
//! port (big endian).

use std::{fmt, net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr}};

use iroh_base::PublicKey;

use crate::{
    Error,
    conn_code::{Find, MAX_ADDRS, MAX_RELAY_URLS},
    text,
    wire::Reader,
};

pub const PREFIX: &str = "rcb1";
const VERSION: u8 = 1;
// Max wire payload with all addresses and URLs is under 2.2 KiB before Base58.
const MAX_CODE_LEN: usize = 4096;

#[derive(Clone, PartialEq, Eq)]
pub struct BatchCode {
    pub controller: PublicKey,
    pub token: [u8; 16],
    pub find: Find,
    pub addrs: Vec<SocketAddr>,
}

impl fmt::Debug for BatchCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BatchCode").field("controller", &self.controller).finish_non_exhaustive()
    }
}

impl BatchCode {
    pub fn encode(&self) -> String {
        let mut v = vec![VERSION];
        v.extend_from_slice(self.controller.as_bytes());
        v.extend_from_slice(&self.token);
        match &self.find {
            Find::Relay(urls) if !urls.is_empty() => {
                let urls: Vec<String> =
                    urls.iter().map(|u| u.to_string()).filter(|s| s.len() <= 255).take(MAX_RELAY_URLS).collect();
                if urls.is_empty() {
                    // Keep a valid direct/LAN code if all relay URLs exceeded the wire limit.
                    v.push(0);
                } else {
                    v.extend_from_slice(&[1, urls.len() as u8]);
                    for s in urls {
                        v.push(s.len() as u8);
                        v.extend_from_slice(s.as_bytes());
                    }
                }
            }
            Find::Relay(_) | Find::Nowhere => v.push(0),
            Find::Public(n) => v.extend_from_slice(&[2, *n]),
        }
        let addrs = &self.addrs[..self.addrs.len().min(MAX_ADDRS)];
        v.push(addrs.len() as u8);
        for a in addrs {
            match a.ip() {
                IpAddr::V4(ip) => {
                    v.push(4);
                    v.extend_from_slice(&ip.octets());
                }
                IpAddr::V6(ip) => {
                    v.push(6);
                    v.extend_from_slice(&ip.octets());
                }
            }
            v.extend_from_slice(&a.port().to_be_bytes());
        }
        text::encode(PREFIX, &v)
    }

    pub fn decode(code: &str) -> Result<BatchCode, Error> {
        let code = code.trim();
        if code.len() > MAX_CODE_LEN {
            return Err(Error::Field("batch code length"));
        }
        let payload = text::decode(PREFIX, code)?;
        let mut r = Reader::new(&payload);
        match r.u8()? {
            VERSION => {}
            v => return Err(Error::Version(v)),
        }
        let controller = PublicKey::from_bytes(&r.array()?).map_err(|_| Error::Field("controller key"))?;
        let token = r.array()?;
        let find = match r.u8()? {
            0 => Find::Nowhere,
            1 => {
                let count = r.u8()? as usize;
                if count == 0 || count > MAX_RELAY_URLS {
                    return Err(Error::Field("relay URL count"));
                }
                let mut urls = Vec::with_capacity(count);
                for _ in 0..count {
                    let n = r.u8()? as usize;
                    let s = std::str::from_utf8(r.take(n)?).map_err(|_| Error::Field("relay URL"))?;
                    urls.push(s.parse().map_err(|_| Error::Field("relay URL"))?);
                }
                Find::Relay(urls)
            }
            2 => Find::Public(r.u8()?),
            _ => return Err(Error::Field("where to find")),
        };
        let n = r.u8()? as usize;
        if n > MAX_ADDRS {
            return Err(Error::Field("address count"));
        }
        let mut addrs = Vec::with_capacity(n);
        for _ in 0..n {
            let ip = match r.u8()? {
                4 => IpAddr::V4(Ipv4Addr::from(r.array::<4>()?)),
                6 => IpAddr::V6(Ipv6Addr::from(r.array::<16>()?)),
                _ => return Err(Error::Field("address")),
            };
            let port = u16::from_be_bytes(r.array()?);
            addrs.push(SocketAddr::new(ip, port));
        }
        r.finish()?;
        Ok(BatchCode { controller, token, find, addrs })
    }

    /// The first batch enrollment code in `text`.
    pub fn find(text: &str) -> Option<(BatchCode, &str)> {
        text::find_with(PREFIX, text, |s| BatchCode::decode(s).ok().map(|code| (code, s)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SecretKey, conn_code::ConnCode};

    fn sample(find: Find) -> BatchCode {
        BatchCode {
            controller: SecretKey::from_bytes(&[7; 32]).public(),
            token: [
                0x8c, 0x1f, 0x2a, 0x9d, 0x03, 0xb4, 0x7e, 0x65,
                0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
            ],
            find,
            addrs: vec![
                "[2001:db8::1]:51420".parse().unwrap(),
                "192.168.1.19:51420".parse().unwrap(),
                "198.51.100.10:51420".parse().unwrap(),
            ],
        }
    }

    #[test]
    fn round_trip() {
        let two = vec!["https://203.0.113.7:7843".parse().unwrap(), "https://[2001:db8::7]:7843".parse().unwrap()];
        let one = vec!["https://relay.example.com".parse().unwrap()];
        for find in [Find::Nowhere, Find::Public(3), Find::Relay(one), Find::Relay(two)] {
            let c = sample(find);
            let s = c.encode();
            assert!(s.starts_with(PREFIX));
            assert_eq!(BatchCode::decode(&s).unwrap(), c);
            let msg = format!("批量注册码：{s} 请勿泄露");
            assert_eq!(BatchCode::find(&msg).map(|(c, _)| c), Some(c));
        }
    }

    #[test]
    fn extra_addresses_are_left_out() {
        let mut c = sample(Find::Nowhere);
        c.addrs.push("10.0.0.1:1".parse().unwrap());
        assert_eq!(BatchCode::decode(&c.encode()).unwrap().addrs.len(), MAX_ADDRS);
        let urls = (1..=10).map(|i| format!("https://203.0.113.{i}:7843").parse().unwrap()).collect();
        let c = sample(Find::Relay(urls));
        let Find::Relay(back) = BatchCode::decode(&c.encode()).unwrap().find else { panic!() };
        assert_eq!(back.len(), MAX_RELAY_URLS);
        assert_eq!(BatchCode::decode(&sample(Find::Relay(Vec::new())).encode()).unwrap().find, Find::Nowhere);
    }

    #[test]
    fn oversized_relay_urls_leave_a_decodable_direct_code() {
        let relay = format!("https://relay.example.com/{}", "a".repeat(255)).parse().unwrap();
        let code = sample(Find::Relay(vec![relay]));
        let decoded = BatchCode::decode(&code.encode()).unwrap();
        assert_eq!(decoded.find, Find::Nowhere);
        assert_eq!(decoded.addrs, code.addrs);
    }

    #[test]
    fn bounds_batch_codes_and_skips_an_unsupported_code_in_pasted_text() {
        let long = format!("{PREFIX}{}", "A".repeat(MAX_CODE_LEN));
        assert_eq!(BatchCode::decode(&long), Err(Error::Field("batch code length")));
        let wrong_version = text::encode(PREFIX, &[2]);
        let expected = sample(Find::Nowhere);
        let message = format!("{long} {wrong_version} {}", expected.encode());
        assert_eq!(BatchCode::find(&message).map(|(c, _)| c), Some(expected));
    }

    #[test]
    fn rejects_other_codes() {
        let conn = ConnCode {
            device: SecretKey::from_bytes(&[9; 32]).public(),
            token: [1; 8],
            find: Find::Nowhere,
            addrs: Vec::new(),
        }
        .encode();
        assert_eq!(BatchCode::decode(&conn), Err(Error::WrongPrefix));
        assert_eq!(ConnCode::decode(&sample(Find::Nowhere).encode()), Err(Error::WrongPrefix));
        assert_eq!(BatchCode::decode("rcr1abc"), Err(Error::WrongPrefix));
        assert_eq!(BatchCode::decode(&text::encode(PREFIX, &[2])), Err(Error::Version(2)));
        let mut v = vec![1];
        v.extend_from_slice(SecretKey::from_bytes(&[7; 32]).public().as_bytes());
        v.extend_from_slice(&[0; 16]);
        v.extend_from_slice(&[7, 0]);
        assert_eq!(BatchCode::decode(&text::encode(PREFIX, &v)), Err(Error::Field("where to find")));
    }
}
