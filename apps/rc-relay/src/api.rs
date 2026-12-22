//! The HTTPS calls the relay answers next to `/relay`, on the same port.
//! The request rides in the `x-rc-request` header (the server's route
//! handlers cannot read a body), as a checked Base58 code.
//!
//! - `POST /rc/claim`: the key of one of the relay's codes, the device key
//!   that becomes an owner, the device's name, and that key's signature. A
//!   code works any number of times, until it is deleted on the relay.
//! - `POST /rc/guests`: an owner's whole guest list (the devices it lets
//!   use the relay to reach it), replacing the one it sent before.
//! - `POST /rc/invites`: an owner's connection codes not used yet (their
//!   tokens and expiry), replacing the ones it sent before.
//! - `POST /rc/meet`: a device with one of those codes, signed by that
//!   device: the relay uses the invite up and lets the device and the owner
//!   reach each other for [`MEET_KEEP`], until the owner lists it as a guest.
//! - `POST /rc/watch`: an owner, signed: the answer stays open, a line
//!   `sync` at once and whenever something on the relay changes for that
//!   owner (a guest kicked or the kick undone, the owner deleted), and an
//!   empty line every [`WATCH_BEAT`] seconds otherwise. On `sync` the owner
//!   sends its guest list, and the answer to that says what changed.
//!
//! Guests and invites are signed by the owner with a time and a
//! random nonce; the relay takes such a request only within [`MAX_SKEW`] of
//! its own clock and only once.
//!
//! Answers are plain text: `ok`, else one of the [`Refusal`] words.

use iroh_base::{PublicKey, SecretKey, Signature};
use rc_ident::{Error, text, wire::Reader};

pub const CLAIM_PATH: &str = "/rc/claim";
pub const GUESTS_PATH: &str = "/rc/guests";
pub const INVITES_PATH: &str = "/rc/invites";
pub const MEET_PATH: &str = "/rc/meet";
pub const WATCH_PATH: &str = "/rc/watch";
pub const HEADER: &str = "x-rc-request";
/// How far the time in a signed request may be from the relay's clock (seconds).
pub const MAX_SKEW: u64 = 300;
/// Most guests one owner may list (keeps the request header small).
pub const MAX_GUESTS: usize = 256;
/// Most unused connection codes one owner may have on the relay.
pub const MAX_INVITES: usize = 64;
/// How long a device that brought an invite and the owner may reach each
/// other through the relay without the owner listing it (seconds).
pub const MEET_KEEP: u64 = 600;
/// How often an open watch says it is still there (seconds).
pub const WATCH_BEAT: u64 = 20;

const CLAIM_PREFIX: &str = "rcqc1";
const GUESTS_PREFIX: &str = "rcqg1";
const INVITES_PREFIX: &str = "rcqi1";
const MEET_PREFIX: &str = "rcqm1";
const WATCH_PREFIX: &str = "rcqw1";
const VERSION: u8 = 1;
const CLAIM_DOMAIN: &[u8] = b"remote-control relay claim v1\0";
const GUESTS_DOMAIN: &[u8] = b"remote-control relay guests v1\0";
const INVITES_DOMAIN: &[u8] = b"remote-control relay invites v1\0";
const MEET_DOMAIN: &[u8] = b"remote-control relay meet v1\0";
const WATCH_DOMAIN: &[u8] = b"remote-control relay watch v1\0";

/// A random claim key or nonce.
pub fn random_key() -> [u8; 16] {
    let mut k = [0; 16];
    getrandom::fill(&mut k).expect("system random numbers");
    k
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    BadRequest,
    /// No code of the relay has that key (never had, or it was deleted).
    UnknownKey,
    /// No such unused connection code of that owner on the relay.
    UnknownInvite,
    NotOwner,
    /// The request's time is too far from the relay's clock.
    Clock,
    /// The same signed request came before.
    Replay,
    Server,
}

impl Refusal {
    pub fn word(self) -> &'static str {
        match self {
            Refusal::BadRequest => "bad-request",
            Refusal::UnknownKey => "unknown-key",
            Refusal::UnknownInvite => "unknown-invite",
            Refusal::NotOwner => "not-owner",
            Refusal::Clock => "clock",
            Refusal::Replay => "replay",
            Refusal::Server => "server",
        }
    }

    pub fn from_word(w: &str) -> Option<Refusal> {
        [
            Refusal::BadRequest,
            Refusal::UnknownKey,
            Refusal::UnknownInvite,
            Refusal::NotOwner,
            Refusal::Clock,
            Refusal::Replay,
            Refusal::Server,
        ]
        .into_iter()
            .find(|r| r.word() == w.trim())
    }

    pub fn status(self) -> http::StatusCode {
        match self {
            Refusal::BadRequest => http::StatusCode::BAD_REQUEST,
            Refusal::Server => http::StatusCode::INTERNAL_SERVER_ERROR,
            _ => http::StatusCode::FORBIDDEN,
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Refusal::BadRequest => "the relay did not understand the request",
            Refusal::UnknownKey => "the relay code was deleted or is not from this relay",
            Refusal::UnknownInvite => "the connection code was rejected (used, expired, or device is no longer on this relay)",
            Refusal::NotOwner => "this device does not own the relay",
            Refusal::Clock => "this computer's clock is too far off the relay's",
            Refusal::Replay => "the relay saw this request before",
            Refusal::Server => "the relay could not save the change",
        })
    }
}

impl std::error::Error for Refusal {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimRequest {
    pub claim_key: [u8; 16],
    pub device: PublicKey,
    /// The computer's name, shown on the relay (empty from older versions).
    pub name: String,
    pub signature: Signature,
}

/// Version 1 has no name; version 2 ends with one (a length byte, UTF-8).
const CLAIM_NAMED: u8 = 2;
/// Longest name kept (bytes).
pub const MAX_NAME: usize = 64;

fn claim_signed(version: u8, claim_key: &[u8; 16], device: &PublicKey, name: &str) -> Vec<u8> {
    let mut v = [CLAIM_DOMAIN, &[version], claim_key, device.as_bytes()].concat();
    if version == CLAIM_NAMED {
        v.push(name.len() as u8);
        v.extend_from_slice(name.as_bytes());
    }
    v
}

/// `name` cut to `max` bytes on a character boundary.
fn cut(name: &str, max: usize) -> String {
    let mut n = name.len().min(max);
    while !name.is_char_boundary(n) {
        n -= 1;
    }
    name[..n].to_string()
}

impl ClaimRequest {
    pub fn new(claim_key: [u8; 16], device: &SecretKey, name: &str) -> ClaimRequest {
        let name = cut(name, MAX_NAME);
        let signature = device.sign(&claim_signed(CLAIM_NAMED, &claim_key, &device.public(), &name));
        ClaimRequest { claim_key, device: device.public(), name, signature }
    }

    pub fn encode(&self) -> String {
        let mut v = [&[CLAIM_NAMED][..], &self.claim_key, self.device.as_bytes(), &self.signature.to_bytes()].concat();
        v.push(self.name.len() as u8);
        v.extend_from_slice(self.name.as_bytes());
        text::encode(CLAIM_PREFIX, &v)
    }

    /// Decodes and checks the signature.
    pub fn decode(s: &str) -> Result<ClaimRequest, Error> {
        let p = text::decode(CLAIM_PREFIX, s)?;
        let mut r = Reader::new(&p);
        let version = match r.u8()? {
            v @ (VERSION | CLAIM_NAMED) => v,
            v => return Err(Error::Version(v)),
        };
        let claim_key = r.array()?;
        let device = PublicKey::from_bytes(&r.array()?).map_err(|_| Error::Field("device key"))?;
        let signature = Signature::from_bytes(&r.array()?);
        let name = if version == CLAIM_NAMED {
            let n = r.u8()? as usize;
            if n > MAX_NAME {
                return Err(Error::Field("name"));
            }
            std::str::from_utf8(r.take(n)?).map_err(|_| Error::Field("name"))?.to_string()
        } else {
            String::new()
        };
        r.finish()?;
        device.verify(&claim_signed(version, &claim_key, &device, &name), &signature).map_err(|_| Error::Signature)?;
        Ok(ClaimRequest { claim_key, device, name, signature })
    }
}

/// What a guest is to its owner, as the owner's app says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// Not said (lists from older apps).
    #[default]
    Unknown,
    /// My PC: in the device list, may control without asking.
    Mine,
    /// Trusted device: in the device list.
    Trusted,
    /// Met with a connection code, not in the device list: listed while the
    /// owner's window is open.
    Temp,
}

impl Kind {
    fn byte(self) -> u8 {
        match self {
            Kind::Unknown => 0,
            Kind::Mine => 1,
            Kind::Trusted => 2,
            Kind::Temp => 3,
        }
    }

    /// Unknown bytes (from newer apps) are [`Kind::Unknown`].
    fn from_byte(b: u8) -> Kind {
        match b {
            1 => Kind::Mine,
            2 => Kind::Trusted,
            3 => Kind::Temp,
            _ => Kind::Unknown,
        }
    }

    /// The word in `guests.txt`.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Unknown => "",
            Kind::Mine => "mine",
            Kind::Trusted => "trusted",
            Kind::Temp => "temp",
        }
    }

    pub fn from_word(w: &str) -> Kind {
        match w.trim() {
            "mine" => Kind::Mine,
            "trusted" => Kind::Trusted,
            "temp" => Kind::Temp,
            _ => Kind::Unknown,
        }
    }
}

/// Hardware form factor carried in [`GUESTS_FLAGS`] bits 1..=3 (matches `rc_proto::proto::FORM_*`).
pub const FORM_UNKNOWN: u8 = 0;
pub const FORM_DESKTOP: u8 = 1;
pub const FORM_LAPTOP: u8 = 2;
pub const FORM_PHONE: u8 = 3;
pub const FORM_TABLET: u8 = 4;

pub fn form_word(form: u8) -> &'static str {
    match form {
        FORM_DESKTOP => "desktop",
        FORM_LAPTOP => "laptop",
        FORM_PHONE => "phone",
        FORM_TABLET => "tablet",
        _ => "",
    }
}

pub fn form_from_word(w: &str) -> u8 {
    match w.trim() {
        "desktop" => FORM_DESKTOP,
        "laptop" => FORM_LAPTOP,
        "phone" => FORM_PHONE,
        "tablet" => FORM_TABLET,
        _ => FORM_UNKNOWN,
    }
}

/// A device an owner lets use the relay.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Guest {
    pub id: PublicKey,
    pub name: String,
    pub kind: Kind,
    /// A mobile device (phone or tablet), as the device said in its hello (false: a computer, or not said).
    pub phone: bool,
    /// Hardware form factor (`FORM_*`: 0 = unknown, 1 = desktop, 2 = laptop, 3 = phone, 4 = tablet).
    pub form: u8,
}

impl Guest {
    pub fn new(id: PublicKey, name: impl Into<String>, kind: Kind) -> Guest {
        Guest { id, name: name.into(), kind, phone: false, form: FORM_UNKNOWN }
    }

    pub fn with_phone(mut self, phone: bool) -> Guest {
        self.phone = phone;
        self
    }

    pub fn with_form(mut self, form: u8) -> Guest {
        self.form = if form <= FORM_TABLET { form } else { FORM_UNKNOWN };
        if matches!(self.form, FORM_PHONE | FORM_TABLET) {
            self.phone = true;
        }
        self
    }
}

impl From<PublicKey> for Guest {
    fn from(id: PublicKey) -> Guest {
        Guest { id, name: String::new(), kind: Kind::Unknown, phone: false, form: FORM_UNKNOWN }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestsRequest {
    /// The owner.
    pub device: PublicKey,
    /// Unix seconds.
    pub time: u64,
    pub nonce: [u8; 16],
    /// The devices the owner lets use the relay.
    pub guests: Vec<Guest>,
    pub signature: Signature,
}

/// Version 1 lists keys only. Version 2 (older apps) adds a byte after each
/// key, which marked "my computer"; it is read and left unused. Version 3
/// adds each guest's name (length byte, UTF-8); version 4 a [`Kind`] byte
/// after the name; version 5 a flags byte after the kind ([`GUEST_PHONE`];
/// other bits are left for later and ignored). Version 5 is sent only when
/// a guest is a phone, so lists without phones still reach older relays.
const GUESTS_MARKED: u8 = 2;
const GUESTS_NAMED: u8 = 3;
const GUESTS_KINDS: u8 = 4;
const GUESTS_FLAGS: u8 = 5;
/// Flags bit 0: the guest is a mobile device (phone or tablet).
const GUEST_PHONE: u8 = 1;
/// Flags bits 1..=3: hardware form factor (`FORM_*`, 0..=4).
const GUEST_FORM_SHIFT: u8 = 1;
const GUEST_FORM_MASK: u8 = 0x07 << GUEST_FORM_SHIFT;

impl Guest {
    fn flags(&self) -> u8 {
        let phone_bit = if self.phone || matches!(self.form, FORM_PHONE | FORM_TABLET) { GUEST_PHONE } else { 0 };
        let form_bits = (self.form.min(FORM_TABLET) & 0x07) << GUEST_FORM_SHIFT;
        phone_bit | form_bits
    }
}
/// Longest guest name kept (bytes, keeps the header compact).
pub const MAX_GUEST_NAME: usize = 32;

/// `extra`: each guest's mark (version 2) or flags byte as sent (version 5,
/// unknown bits included so they are checked as they came).
fn guests_signed(version: u8, device: &PublicKey, time: u64, nonce: &[u8; 16], guests: &[Guest], extra: &[u8]) -> Vec<u8> {
    let mut v = [GUESTS_DOMAIN, &[version], device.as_bytes(), &time.to_be_bytes(), nonce].concat();
    for (i, g) in guests.iter().enumerate() {
        v.extend_from_slice(g.id.as_bytes());
        match version {
            GUESTS_MARKED => v.push(extra[i]),
            GUESTS_NAMED | GUESTS_KINDS | GUESTS_FLAGS => {
                v.push(g.name.len() as u8);
                v.extend_from_slice(g.name.as_bytes());
                if version >= GUESTS_KINDS {
                    v.push(g.kind.byte());
                }
                if version == GUESTS_FLAGS {
                    v.push(extra[i]);
                }
            }
            _ => {}
        }
    }
    v
}

impl GuestsRequest {
    /// At most [`MAX_GUESTS`] of `guests` go in.
    pub fn new(device: &SecretKey, time: u64, guests: &[Guest]) -> GuestsRequest {
        let guests: Vec<Guest> = guests
            .iter()
            .take(MAX_GUESTS)
            .map(|g| Guest { id: g.id, name: cut(&g.name, MAX_GUEST_NAME), kind: g.kind, phone: g.phone, form: g.form })
            .collect();
        let nonce = random_key();
        let version = Self::version_for(&guests);
        let flags: Vec<u8> = guests.iter().map(Guest::flags).collect();
        let signature = device.sign(&guests_signed(version, &device.public(), time, &nonce, &guests, &flags));
        GuestsRequest { device: device.public(), time, nonce, guests, signature }
    }

    fn version_for(guests: &[Guest]) -> u8 {
        if guests.iter().any(|g| g.flags() != 0) {
            GUESTS_FLAGS
        } else if guests.iter().any(|g| g.kind != Kind::Unknown) {
            GUESTS_KINDS
        } else if guests.iter().any(|g| !g.name.is_empty()) {
            GUESTS_NAMED
        } else {
            VERSION
        }
    }

    pub fn encode(&self) -> String {
        let version = Self::version_for(&self.guests);
        let mut v = [&[version][..], self.device.as_bytes(), &self.time.to_be_bytes(), &self.nonce, &self.signature.to_bytes()]
            .concat();
        for g in &self.guests {
            v.extend_from_slice(g.id.as_bytes());
            if version >= GUESTS_NAMED {
                v.push(g.name.len() as u8);
                v.extend_from_slice(g.name.as_bytes());
            }
            if version >= GUESTS_KINDS {
                v.push(g.kind.byte());
            }
            if version == GUESTS_FLAGS {
                v.push(g.flags());
            }
        }
        text::encode(GUESTS_PREFIX, &v)
    }

    /// Decodes and checks the signature (not the time).
    pub fn decode(s: &str) -> Result<GuestsRequest, Error> {
        let p = text::decode(GUESTS_PREFIX, s)?;
        let mut r = Reader::new(&p);
        let version = match r.u8()? {
            v @ (VERSION | GUESTS_MARKED | GUESTS_NAMED | GUESTS_KINDS | GUESTS_FLAGS) => v,
            v => return Err(Error::Version(v)),
        };
        let device = PublicKey::from_bytes(&r.array()?).map_err(|_| Error::Field("device key"))?;
        let time = r.u64()?;
        let nonce = r.array()?;
        let signature = Signature::from_bytes(&r.array()?);
        let (mut guests, mut extra) = (Vec::new(), Vec::new());
        while let Ok(g) = r.array::<32>() {
            if guests.len() == MAX_GUESTS {
                return Err(Error::Length);
            }
            let id = PublicKey::from_bytes(&g).map_err(|_| Error::Field("guest key"))?;
            let (mut name, mut kind, mut phone, mut form) = (String::new(), Kind::Unknown, false, FORM_UNKNOWN);
            match version {
                GUESTS_MARKED => extra.push(r.u8()?),
                GUESTS_NAMED | GUESTS_KINDS | GUESTS_FLAGS => {
                    let n = r.u8()? as usize;
                    if n > MAX_GUEST_NAME {
                        return Err(Error::Field("guest name"));
                    }
                    name = std::str::from_utf8(r.take(n)?).map_err(|_| Error::Field("guest name"))?.to_string();
                    if version >= GUESTS_KINDS {
                        kind = Kind::from_byte(r.u8()?);
                    }
                    if version == GUESTS_FLAGS {
                        let f = r.u8()?;
                        let raw_form = (f & GUEST_FORM_MASK) >> GUEST_FORM_SHIFT;
                        form = if raw_form <= FORM_TABLET { raw_form } else { FORM_UNKNOWN };
                        phone = (f & GUEST_PHONE != 0) || matches!(form, FORM_PHONE | FORM_TABLET);
                        extra.push(f);
                    }
                }
                _ => {}
            }
            guests.push(Guest { id, name, kind, phone, form });
        }
        r.finish()?;
        device
            .verify(&guests_signed(version, &device, time, &nonce, &guests, &extra), &signature)
            .map_err(|_| Error::Signature)?;
        Ok(GuestsRequest { device, time, nonce, guests, signature })
    }
}

/// A connection code an owner gave out and nobody used yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Invite {
    pub token: [u8; 8],
    /// Unix seconds.
    pub expires: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvitesRequest {
    /// The owner.
    pub device: PublicKey,
    /// Unix seconds.
    pub time: u64,
    pub nonce: [u8; 16],
    pub invites: Vec<Invite>,
    pub signature: Signature,
}

fn invites_signed(device: &PublicKey, time: u64, nonce: &[u8; 16], invites: &[Invite]) -> Vec<u8> {
    let mut v = [INVITES_DOMAIN, &[VERSION], device.as_bytes(), &time.to_be_bytes(), nonce].concat();
    for i in invites {
        v.extend_from_slice(&i.token);
        v.extend_from_slice(&i.expires.to_be_bytes());
    }
    v
}

impl InvitesRequest {
    /// At most [`MAX_INVITES`] of `invites` go in.
    pub fn new(device: &SecretKey, time: u64, invites: &[Invite]) -> InvitesRequest {
        let invites = invites[..invites.len().min(MAX_INVITES)].to_vec();
        let nonce = random_key();
        let signature = device.sign(&invites_signed(&device.public(), time, &nonce, &invites));
        InvitesRequest { device: device.public(), time, nonce, invites, signature }
    }

    pub fn encode(&self) -> String {
        let mut v = [&[VERSION][..], self.device.as_bytes(), &self.time.to_be_bytes(), &self.nonce, &self.signature.to_bytes()]
            .concat();
        for i in &self.invites {
            v.extend_from_slice(&i.token);
            v.extend_from_slice(&i.expires.to_be_bytes());
        }
        text::encode(INVITES_PREFIX, &v)
    }

    /// Decodes and checks the signature (not the time).
    pub fn decode(s: &str) -> Result<InvitesRequest, Error> {
        let p = text::decode(INVITES_PREFIX, s)?;
        let mut r = Reader::new(&p);
        match r.u8()? {
            VERSION => {}
            v => return Err(Error::Version(v)),
        }
        let device = PublicKey::from_bytes(&r.array()?).map_err(|_| Error::Field("device key"))?;
        let time = r.u64()?;
        let nonce = r.array()?;
        let signature = Signature::from_bytes(&r.array()?);
        let mut invites = Vec::new();
        while let Ok(token) = r.array::<8>() {
            if invites.len() == MAX_INVITES {
                return Err(Error::Length);
            }
            invites.push(Invite { token, expires: r.u64()? });
        }
        r.finish()?;
        device.verify(&invites_signed(&device, time, &nonce, &invites), &signature).map_err(|_| Error::Signature)?;
        Ok(InvitesRequest { device, time, nonce, invites, signature })
    }
}

/// A device with a connection code of `owner` (its token), signed by the device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MeetRequest {
    pub device: PublicKey,
    pub owner: PublicKey,
    pub token: [u8; 8],
    /// The guest's name, shown on the relay (empty from older versions).
    pub name: String,
    pub signature: Signature,
}

const MEET_NAMED: u8 = 2;

fn meet_signed(version: u8, device: &PublicKey, owner: &PublicKey, token: &[u8; 8], name: &str) -> Vec<u8> {
    let mut v = [MEET_DOMAIN, &[version], device.as_bytes(), owner.as_bytes(), token].concat();
    if version == MEET_NAMED {
        v.push(name.len() as u8);
        v.extend_from_slice(name.as_bytes());
    }
    v
}

impl MeetRequest {
    pub fn new(device: &SecretKey, owner: PublicKey, token: [u8; 8], name: &str) -> MeetRequest {
        let name = cut(name, MAX_NAME);
        let version = Self::version_for(&name);
        let signature = device.sign(&meet_signed(version, &device.public(), &owner, &token, &name));
        MeetRequest { device: device.public(), owner, token, name, signature }
    }

    fn version_for(name: &str) -> u8 {
        if name.is_empty() { VERSION } else { MEET_NAMED }
    }

    pub fn encode(&self) -> String {
        let version = Self::version_for(&self.name);
        let mut v = [&[version][..], self.device.as_bytes(), self.owner.as_bytes(), &self.token, &self.signature.to_bytes()]
            .concat();
        if version == MEET_NAMED {
            v.push(self.name.len() as u8);
            v.extend_from_slice(self.name.as_bytes());
        }
        text::encode(MEET_PREFIX, &v)
    }

    /// Decodes and checks the signature.
    pub fn decode(s: &str) -> Result<MeetRequest, Error> {
        let p = text::decode(MEET_PREFIX, s)?;
        let mut r = Reader::new(&p);
        let version = match r.u8()? {
            v @ (VERSION | MEET_NAMED) => v,
            v => return Err(Error::Version(v)),
        };
        let device = PublicKey::from_bytes(&r.array()?).map_err(|_| Error::Field("device key"))?;
        let owner = PublicKey::from_bytes(&r.array()?).map_err(|_| Error::Field("owner key"))?;
        let token = r.array()?;
        let signature = Signature::from_bytes(&r.array()?);
        let name = if version == MEET_NAMED {
            let n = r.u8()? as usize;
            if n > MAX_NAME {
                return Err(Error::Field("name"));
            }
            std::str::from_utf8(r.take(n)?).map_err(|_| Error::Field("name"))?.to_string()
        } else {
            String::new()
        };
        r.finish()?;
        device
            .verify(&meet_signed(version, &device, &owner, &token, &name), &signature)
            .map_err(|_| Error::Signature)?;
        Ok(MeetRequest { device, owner, token, name, signature })
    }
}

/// An owner opening its watch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchRequest {
    pub device: PublicKey,
    /// Unix seconds.
    pub time: u64,
    pub nonce: [u8; 16],
    pub signature: Signature,
}

fn watch_signed(device: &PublicKey, time: u64, nonce: &[u8; 16]) -> Vec<u8> {
    [WATCH_DOMAIN, &[VERSION], device.as_bytes(), &time.to_be_bytes(), nonce].concat()
}

impl WatchRequest {
    pub fn new(device: &SecretKey, time: u64) -> WatchRequest {
        let nonce = random_key();
        let signature = device.sign(&watch_signed(&device.public(), time, &nonce));
        WatchRequest { device: device.public(), time, nonce, signature }
    }

    pub fn encode(&self) -> String {
        let v = [&[VERSION][..], self.device.as_bytes(), &self.time.to_be_bytes(), &self.nonce, &self.signature.to_bytes()]
            .concat();
        text::encode(WATCH_PREFIX, &v)
    }

    /// Decodes and checks the signature (not the time).
    pub fn decode(s: &str) -> Result<WatchRequest, Error> {
        let p = text::decode(WATCH_PREFIX, s)?;
        let mut r = Reader::new(&p);
        match r.u8()? {
            VERSION => {}
            v => return Err(Error::Version(v)),
        }
        let device = PublicKey::from_bytes(&r.array()?).map_err(|_| Error::Field("device key"))?;
        let time = r.u64()?;
        let nonce = r.array()?;
        let signature = Signature::from_bytes(&r.array()?);
        r.finish()?;
        device.verify(&watch_signed(&device, time, &nonce), &signature).map_err(|_| Error::Signature)?;
        Ok(WatchRequest { device, time, nonce, signature })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u8) -> SecretKey {
        SecretKey::from_bytes(&[n; 32])
    }

    #[test]
    fn claim_round_trip_and_forgery() {
        let r = ClaimRequest::new([9; 16], &key(1), "Study");
        assert_eq!(ClaimRequest::decode(&r.encode()).unwrap(), r);
        // Someone else's key with a signature not made by it.
        let mut f = ClaimRequest::new([9; 16], &key(2), "Study");
        f.device = key(1).public();
        assert_eq!(ClaimRequest::decode(&f.encode()), Err(Error::Signature));
        // Same signature, another claim key or another name.
        let mut f = r.clone();
        f.claim_key = [8; 16];
        assert_eq!(ClaimRequest::decode(&f.encode()), Err(Error::Signature));
        let mut f = r.clone();
        f.name = "Living Room".into();
        assert_eq!(ClaimRequest::decode(&f.encode()), Err(Error::Signature));
        // A long name is cut on a character boundary (3-byte UTF-8 chars).
        let long = ClaimRequest::new([9; 16], &key(1), &"设".repeat(40));
        assert_eq!(long.name, "设".repeat(21));
        assert_eq!(ClaimRequest::decode(&long.encode()).unwrap(), long);
    }

    #[test]
    fn claim_from_an_older_version_has_no_name() {
        let (k, ck) = (key(1), [9; 16]);
        let signature = k.sign(&[CLAIM_DOMAIN, &[VERSION], &ck, k.public().as_bytes()].concat());
        let v = [&[VERSION][..], &ck, k.public().as_bytes(), &signature.to_bytes()].concat();
        let r = ClaimRequest::decode(&text::encode(CLAIM_PREFIX, &v)).unwrap();
        assert_eq!((r.device, r.name.as_str()), (k.public(), ""));
    }

    #[test]
    fn guests_round_trip_and_forgery() {
        let guests = [Guest::new(key(2).public(), "friend-pc", Kind::Unknown), Guest::from(key(3).public())];
        let r = GuestsRequest::new(&key(1), 1_000, &guests);
        assert_eq!(GuestsRequest::decode(&r.encode()).unwrap(), r);
        assert_eq!(text::decode(GUESTS_PREFIX, &r.encode()).unwrap()[0], GUESTS_NAMED, "without kinds: version 3");
        let kinds = [
            Guest::new(key(2).public(), "laptop", Kind::Mine),
            Guest::new(key(3).public(), "dad", Kind::Trusted),
            Guest::new(key(4).public(), "", Kind::Temp),
        ];
        let k = GuestsRequest::new(&key(1), 1_000, &kinds);
        assert_eq!(GuestsRequest::decode(&k.encode()).unwrap().guests, kinds);
        let mut f = k.clone();
        f.guests[1].kind = Kind::Mine;
        assert_eq!(GuestsRequest::decode(&f.encode()), Err(Error::Signature), "a kind changed after signing");
        let empty = GuestsRequest::new(&key(1), 1_000, &[]);
        assert_eq!(GuestsRequest::decode(&empty.encode()).unwrap().guests, []);
        // A guest slipped in or renamed after signing.
        let mut f = r.clone();
        f.guests.push(Guest::from(key(4).public()));
        assert_eq!(GuestsRequest::decode(&f.encode()), Err(Error::Signature));
        let mut f = r.clone();
        f.guests[0].name = "other".into();
        assert_eq!(GuestsRequest::decode(&f.encode()), Err(Error::Signature));
        let many: Vec<Guest> = (0..MAX_GUESTS + 5).map(|_| Guest::from(SecretKey::generate().public())).collect();
        assert_eq!(GuestsRequest::new(&key(1), 1_000, &many).guests.len(), MAX_GUESTS);
        assert_eq!(GuestsRequest::decode(&ClaimRequest::new([1; 16], &key(1), "").encode()), Err(Error::WrongPrefix));
        // Without names, version 1 is used (compact and older-relay compatible).
        let plain = GuestsRequest::new(&key(1), 1_000, &[Guest::from(key(2).public())]);
        assert_eq!(text::decode(GUESTS_PREFIX, &plain.encode()).unwrap()[0], VERSION);
    }

    #[test]
    fn guests_from_an_older_version_with_marks() {
        let (k, nonce) = (key(1), [3; 16]);
        let keys = [key(2).public(), key(3).public()];
        let guests: Vec<Guest> = keys.into_iter().map(Guest::from).collect();
        let signed = guests_signed(GUESTS_MARKED, &k.public(), 1_000, &nonce, &guests, &[1, 0]);
        let mut v = [&[GUESTS_MARKED][..], k.public().as_bytes(), &1_000u64.to_be_bytes(), &nonce, &k.sign(&signed).to_bytes()].concat();
        for (g, m) in guests.iter().zip([1u8, 0]) {
            v.extend_from_slice(g.id.as_bytes());
            v.push(m);
        }
        assert_eq!(GuestsRequest::decode(&text::encode(GUESTS_PREFIX, &v)).unwrap().guests, guests);
        // A mark changed after signing.
        let n = v.len();
        v[n - 1] = 1;
        assert_eq!(GuestsRequest::decode(&text::encode(GUESTS_PREFIX, &v)), Err(Error::Signature));
    }

    #[test]
    fn guests_with_phones_use_version_5() {
        let guests = [
            Guest::new(key(2).public(), "OPPO PFEM10", Kind::Mine).with_phone(true),
            Guest::new(key(3).public(), "laptop", Kind::Mine),
        ];
        let r = GuestsRequest::new(&key(1), 1_000, &guests);
        assert_eq!(text::decode(GUESTS_PREFIX, &r.encode()).unwrap()[0], GUESTS_FLAGS);
        let d = GuestsRequest::decode(&r.encode()).unwrap();
        assert_eq!(d.guests, guests);
        assert!(d.guests[0].phone && !d.guests[1].phone);
        // The phone mark changed after signing.
        let mut f = r.clone();
        f.guests[1].phone = true;
        assert_eq!(GuestsRequest::decode(&f.encode()), Err(Error::Signature));
        // Without phones: version 4, as older relays take it, every guest a computer.
        let pcs: Vec<Guest> = guests.iter().map(|g| g.clone().with_phone(false)).collect();
        let v4 = GuestsRequest::new(&key(1), 1_000, &pcs);
        assert_eq!(text::decode(GUESTS_PREFIX, &v4.encode()).unwrap()[0], GUESTS_KINDS);
        assert!(GuestsRequest::decode(&v4.encode()).unwrap().guests.iter().all(|g| !g.phone));
        // A phone without a kind still goes as version 5.
        let bare = GuestsRequest::new(&key(1), 1_000, &[Guest::from(key(4).public()).with_phone(true)]);
        assert_eq!(GuestsRequest::decode(&bare.encode()).unwrap(), bare);
    }

    #[test]
    fn guests_version_5_keeps_unknown_flag_bits_signed() {
        // A newer app's flags byte with a bit this relay does not know.
        let (k, nonce) = (key(1), [3; 16]);
        let guests = [Guest::new(key(2).public(), "pad", Kind::Trusted).with_phone(true)];
        let signed = guests_signed(GUESTS_FLAGS, &k.public(), 1_000, &nonce, &guests, &[GUEST_PHONE | 0x80]);
        let mut v = [&[GUESTS_FLAGS][..], k.public().as_bytes(), &1_000u64.to_be_bytes(), &nonce, &k.sign(&signed).to_bytes()].concat();
        v.extend_from_slice(guests[0].id.as_bytes());
        v.push(3);
        v.extend_from_slice(b"pad");
        v.push(Kind::Trusted.byte());
        v.push(GUEST_PHONE | 0x80);
        assert_eq!(GuestsRequest::decode(&text::encode(GUESTS_PREFIX, &v)).unwrap().guests, guests);
        // The unknown bit changed after signing.
        let n = v.len();
        v[n - 1] = GUEST_PHONE;
        assert_eq!(GuestsRequest::decode(&text::encode(GUESTS_PREFIX, &v)), Err(Error::Signature));
    }

    #[test]
    fn guests_version_5_round_trips_all_device_forms() {
        let guests = [
            Guest::new(key(2).public(), "Study PC", Kind::Mine).with_form(FORM_DESKTOP),
            Guest::new(key(3).public(), "ThinkPad", Kind::Mine).with_form(FORM_LAPTOP),
            Guest::new(key(4).public(), "Phone", Kind::Mine).with_form(FORM_PHONE),
            Guest::new(key(5).public(), "Pad", Kind::Mine).with_form(FORM_TABLET),
        ];
        let r = GuestsRequest::new(&key(1), 1_000, &guests);
        assert_eq!(text::decode(GUESTS_PREFIX, &r.encode()).unwrap()[0], GUESTS_FLAGS);
        let d = GuestsRequest::decode(&r.encode()).unwrap();
        assert_eq!(d.guests, guests);
        assert!(!d.guests[0].phone && d.guests[0].form == FORM_DESKTOP);
        assert!(!d.guests[1].phone && d.guests[1].form == FORM_LAPTOP);
        assert!(d.guests[2].phone && d.guests[2].form == FORM_PHONE);
        assert!(d.guests[3].phone && d.guests[3].form == FORM_TABLET);
    }

    #[test]
    fn invites_round_trip_and_forgery() {
        let invites = [Invite { token: [1; 8], expires: 5_000 }, Invite { token: [2; 8], expires: 6_000 }];
        let r = InvitesRequest::new(&key(1), 1_000, &invites);
        assert_eq!(InvitesRequest::decode(&r.encode()).unwrap(), r);
        assert_eq!(InvitesRequest::decode(&InvitesRequest::new(&key(1), 1_000, &[]).encode()).unwrap().invites, []);
        // A later expiry slipped in after signing.
        let mut f = r.clone();
        f.invites[0].expires = 9_000;
        assert_eq!(InvitesRequest::decode(&f.encode()), Err(Error::Signature));
        let many = vec![Invite { token: [3; 8], expires: 1 }; MAX_INVITES + 3];
        assert_eq!(InvitesRequest::new(&key(1), 1_000, &many).invites.len(), MAX_INVITES);
        assert_eq!(InvitesRequest::decode(&GuestsRequest::new(&key(1), 1_000, &[]).encode()), Err(Error::WrongPrefix));
    }

    #[test]
    fn meet_round_trip_and_forgery() {
        let r = MeetRequest::new(&key(2), key(1).public(), [7; 8], "friend-pc");
        assert_eq!(MeetRequest::decode(&r.encode()).unwrap(), r);
        // Without a name, version 1 is used.
        let plain = MeetRequest::new(&key(2), key(1).public(), [7; 8], "");
        assert_eq!(MeetRequest::decode(&plain.encode()).unwrap(), plain);
        assert_eq!(text::decode(MEET_PREFIX, &plain.encode()).unwrap()[0], VERSION);
        // Someone else's device named in a request it did not sign.
        let mut f = MeetRequest::new(&key(3), key(1).public(), [7; 8], "friend-pc");
        f.device = key(2).public();
        assert_eq!(MeetRequest::decode(&f.encode()), Err(Error::Signature));
        let mut f = r.clone();
        f.token = [8; 8];
        assert_eq!(MeetRequest::decode(&f.encode()), Err(Error::Signature));
        let mut f = r.clone();
        f.name = "other".into();
        assert_eq!(MeetRequest::decode(&f.encode()), Err(Error::Signature));
    }

    #[test]
    fn watch_round_trip_and_forgery() {
        let r = WatchRequest::new(&key(1), 1_000);
        assert_eq!(WatchRequest::decode(&r.encode()).unwrap(), r);
        let mut f = WatchRequest::new(&key(2), 1_000);
        f.device = key(1).public();
        assert_eq!(WatchRequest::decode(&f.encode()), Err(Error::Signature));
        let mut f = r.clone();
        f.time = 2_000;
        assert_eq!(WatchRequest::decode(&f.encode()), Err(Error::Signature));
        assert_eq!(WatchRequest::decode(&GuestsRequest::new(&key(1), 1_000, &[]).encode()), Err(Error::WrongPrefix));
    }

    #[test]
    fn refusal_words_round_trip() {
        for r in [
            Refusal::BadRequest,
            Refusal::UnknownKey,
            Refusal::UnknownInvite,
            Refusal::NotOwner,
            Refusal::Clock,
            Refusal::Replay,
            Refusal::Server,
        ] {
            assert_eq!(Refusal::from_word(r.word()), Some(r));
        }
        assert_eq!(Refusal::from_word("nope"), None);
    }
}
