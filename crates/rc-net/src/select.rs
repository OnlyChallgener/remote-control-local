//! The path a connection's data takes, shared by the Windows app and Android.
//!
//! iroh asks [`Prefer`] when a path opens or closes, when a connection starts,
//! and every second while connections exist (`vendor/iroh` patch). Paths are
//! scored by round trip with the loss of the last few seconds counted in;
//! direct paths win when about as good; public relays never carry data while
//! anything else is open. A primary relay ([`set_primary`]), if set, carries
//! the data whenever a relay does, while it works; when it fails the best
//! other relay takes over, and the primary comes back after working again for
//! [`PRIMARY_BACK_AFTER`].

use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    sync::{Mutex, RwLock},
    time::{Duration, Instant},
};

use iroh::{
    EndpointId,
    RelayUrl,
    endpoint::transports::{Addr, PathSelection, PathSelectionContext, PathSelector},
};

/// Each 1 % of packets lost on a path counts as 10 % more round trip.
const LOSS_WEIGHT: f64 = 10.0;
/// Loss is measured over this much recent time.
const WINDOW: Duration = Duration::from_secs(4);
/// Fewer packets than this in the window say nothing about fresh loss yet.
const WINDOW_SAMPLE: u64 = 20;
/// Half-life for decaying a path's last measured loss once traffic moves away
/// and only sparse keepalive pings remain (`d_sent < WINDOW_SAMPLE`). Prevents
/// ping-pong oscillation back onto a lossy path.
const LOSS_DECAY_HALF_LIFE_SECS: f64 = 30.0;
const LOSS_FLOOR: f64 = 0.001;
/// Minimum interval between healthy own-relay -> own-relay switches per remote
/// so multiple lossy relays do not ping-pong and repeatedly reset BBR.
const RELAY_SWITCH_COOLDOWN: Duration = Duration::from_secs(12);
/// A path that received nothing for this long is dead in all likelihood (each
/// path is pinged every few seconds): it is only taken when nothing else is open.
const STALE_AFTER: Duration = Duration::from_secs(8);
/// The same for the paths of a session: both ends ping each of its paths
/// (relay ones too) every 500 ms (`vendor/iroh` patch), so a relay that went
/// dark is left within about 2.5 s, before the viewer gives the host up.
const STALE_AFTER_SESSION: Duration = Duration::from_millis(1500);
/// A path counts as clearly better only with a score lower by this share of
/// the other's, and by at least `SWITCH_MIN`, so the choice does not flap.
const SWITCH_SHARE: f64 = 0.10;
const SWITCH_MIN: Duration = Duration::from_millis(5);
/// Leaving a direct path that carries the data for a relay takes more: the
/// loaded path's round trip includes our own video queue, an idle relay's
/// does not. A LAN relay at 2 ms took a Wi-Fi direct path at 10-22 ms, and
/// each switch restarted the rate from 8 Mbps (ROG, 2026-12-01).
const DIRECT_TO_RELAY_SHARE: f64 = 0.35;
const DIRECT_TO_RELAY_MIN: Duration = Duration::from_millis(30);
/// Asymmetric exit hysteresis for leaving a healthy verified physical on-link
/// path in favor of a non-on-link direct path (e.g. ZeroTier/Tailscale overlay).
/// Prevents ping-ponging when overlay RTT is steady and physical LAN hovers near
/// the 5 ms enter threshold.
const ON_LINK_EXIT_SHARE: f64 = 0.25;
const ON_LINK_EXIT_MIN: Duration = Duration::from_millis(15);
/// The primary relay counts as failed with this much loss in the window.
const PRIMARY_BAD_LOSS: f64 = 0.2;
/// The primary relay takes the data back after working this long again.
pub const PRIMARY_BACK_AFTER: Duration = Duration::from_secs(30);
/// History of a path not seen for this long is dropped.
const FORGET_AFTER: Duration = Duration::from_secs(60);

// The generation invalidates each endpoint selector's history, even on A -> B -> A.
static PRIMARY: RwLock<(u64, Vec<RelayUrl>)> = RwLock::new((0, Vec::new()));

/// Verified OS egress classification for a remote IP socket address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EgressKind {
    /// OS routing confirms traffic leaves via a physical interface directly on-link.
    PhysicalOnLink,
    /// OS routing confirms traffic leaves via a virtual LAN / overlay / TUN / VM interface.
    VirtualOverlay,
    /// Routed WAN, cross-VLAN, unknown, or no classifier installed (e.g. mobile).
    Other,
}

static EGRESS_CLASSIFIER: RwLock<Option<fn(SocketAddr) -> EgressKind>> = RwLock::new(None);

/// Registers the process-wide egress classifier used to verify on-link physical
/// LAN paths and separate virtual overlay routes from physical LAN cache slots.
pub fn set_egress_classifier(classifier: fn(SocketAddr) -> EgressKind) {
    *EGRESS_CLASSIFIER.write().unwrap_or_else(|e| e.into_inner()) = Some(classifier);
}

pub fn egress_kind(addr: SocketAddr) -> EgressKind {
    let f = *EGRESS_CLASSIFIER.read().unwrap_or_else(|e| e.into_inner());
    f.map_or(EgressKind::Other, |classify| classify(addr))
}

pub fn is_physical_on_link(addr: SocketAddr) -> bool {
    egress_kind(addr) == EgressKind::PhysicalOnLink
}

/// The primary relay (its addresses), or empty for none: then every
/// connection takes the best relay.
pub fn set_primary(relay: Vec<RelayUrl>) {
    let mut current = PRIMARY.write().unwrap_or_else(|e| e.into_inner());
    if current.1 != relay {
        current.0 += 1;
        current.1 = relay;
    }
}

pub fn primary() -> Vec<RelayUrl> {
    PRIMARY.read().unwrap_or_else(|e| e.into_inner()).1.clone()
}

/// Whether two relay URLs name the same relay (host and port; the
/// certificate pin in the query aside).
pub fn same_relay(a: &RelayUrl, b: &RelayUrl) -> bool {
    a.host_str().map(|h| h.trim_end_matches('.')) == b.host_str().map(|h| h.trim_end_matches('.'))
        && a.port_or_known_default() == b.port_or_known_default()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Direct,
    OwnRelay,
    PublicRelay,
}

/// One open path as the choice sees it.
#[derive(Clone, Copy, Debug)]
pub struct Candidate {
    pub way: Way,
    /// Round trip with loss counted in, in seconds: lower is better.
    pub score: f64,
    pub current: bool,
    /// Received nothing for `STALE_AFTER` (`STALE_AFTER_SESSION` in a session).
    pub stale: bool,
    /// Through the primary relay.
    pub primary: bool,
    /// Not stale and loss below `PRIMARY_BAD_LOSS`.
    pub healthy: bool,
    /// For the primary: no failure of it seen for `PRIMARY_BACK_AFTER`.
    pub settled: bool,
    /// Verified physical on-link LAN direct path (confirmed via OS egress interface + prefix).
    pub on_link: bool,
}

impl Candidate {
    pub fn new(way: Way, score: f64, current: bool) -> Self {
        Candidate { way, score, current, stale: false, primary: false, healthy: true, settled: true, on_link: false }
    }
}

/// Whether `a` is clearly better than `b`.
fn clearly_better(a: f64, b: f64) -> bool {
    a + (b * SWITCH_SHARE).max(SWITCH_MIN.as_secs_f64()) < b
}

/// Whether relay score `a` is good enough to leave the current direct path `b`.
fn relay_beats_direct(a: f64, b: f64) -> bool {
    a + (b * DIRECT_TO_RELAY_SHARE).max(DIRECT_TO_RELAY_MIN.as_secs_f64()) < b
}

/// Whether a non-on-link direct score `a` is good enough to leave a healthy
/// verified physical on-link path `b` (asymmetric exit hysteresis).
fn direct_beats_on_link(a: f64, b: f64) -> bool {
    a + (b * ON_LINK_EXIT_SHARE).max(ON_LINK_EXIT_MIN.as_secs_f64()) < b
}

/// Suppresses healthy `OwnRelay -> OwnRelay` switches during cooldown while
/// still allowing immediate failover from stale/unhealthy relays, upgrades to
/// `Direct` or away from `PublicRelay`, and settled primary reclaim.
fn apply_relay_cooldown(c: &[Candidate], pick: usize, in_cooldown: bool) -> usize {
    if !in_cooldown {
        return pick;
    }
    let Some(cur) = c.iter().position(|x| x.current) else {
        return pick;
    };
    if cur != pick
        && c[cur].way == Way::OwnRelay
        && c[pick].way == Way::OwnRelay
        && !c[cur].stale
        && c[cur].healthy
        && !(c[pick].primary && c[pick].healthy && c[pick].settled)
    {
        cur
    } else {
        pick
    }
}

fn in_tier(x: &Candidate, tier: u8) -> bool {
    match tier {
        // Live, not public, and not a primary that failed (or did so lately and carries nothing now).
        0 => x.way != Way::PublicRelay && !x.stale && !(x.primary && (!x.healthy || (!x.settled && !x.current))),
        1 => x.way != Way::PublicRelay && !x.stale,
        2 => x.way != Way::PublicRelay,
        3 => !x.stale,
        _ => true,
    }
}

/// The path to carry the data: see the module docs.
pub fn choose(c: &[Candidate]) -> Option<usize> {
    if c.is_empty() {
        return None;
    }
    if c.len() == 1 {
        return Some(0);
    }
    let tier = (0..=4u8).find(|&t| c.iter().any(|x| in_tier(x, t)))?;
    // When a healthy, settled (or current) primary relay is available, only it
    // competes as an own-relay candidate so a faster backup relay cannot beat
    // a direct path only to be replaced post-hoc by the slower primary.
    let is_usable_primary = |x: &Candidate| {
        x.way == Way::OwnRelay
            && x.primary
            && x.healthy
            && !x.stale
            && (x.current || x.settled)
    };
    let has_usable_primary = c.iter().any(|x| in_tier(x, tier) && is_usable_primary(x));
    // An ineligible relay must not hide a faster direct path.
    let cur_direct_score = c
        .iter()
        .find_map(|x| (in_tier(x, tier) && x.current && x.way == Way::Direct).then_some(x.score));
    let in_pool = |i: usize| {
        let x = &c[i];
        if !in_tier(x, tier) {
            return false;
        }
        if has_usable_primary && x.way == Way::OwnRelay && !is_usable_primary(x) {
            return false;
        }
        if let Some(cur_score) = cur_direct_score
            && x.way != Way::Direct
            && !relay_beats_direct(x.score, cur_score)
        {
            return false;
        }
        true
    };
    let lowest = |pred: &dyn Fn(usize) -> bool| {
        (0..c.len())
            .filter(|&i| in_pool(i) && pred(i))
            .min_by(|&a, &b| c[a].score.total_cmp(&c[b].score))
    };
    let mut pick = lowest(&|_| true)?;
    if c[pick].way != Way::Direct
        && let Some(d) = lowest(&|i| c[i].way == Way::Direct)
        && !clearly_better(c[pick].score, c[d].score)
    {
        pick = d;
    }
    // Prefer a healthy verified physical on-link path over a non-on-link direct
    // path (e.g. ZeroTier/Tailscale overlay) unless the latter is clearly better.
    if c[pick].way == Way::Direct
        && !c[pick].on_link
        && let Some(l) = lowest(&|i| c[i].way == Way::Direct && c[i].on_link && c[i].healthy && !c[i].stale)
        && !clearly_better(c[pick].score, c[l].score)
    {
        pick = l;
    }
    if let Some(cur) = (0..c.len()).find(|&i| in_pool(i) && c[i].current) {
        let to_direct = c[pick].way == Way::Direct && c[cur].way != Way::Direct && !clearly_better(c[cur].score, c[pick].score);
        let to_on_link = c[pick].way == Way::Direct
            && c[pick].on_link
            && c[pick].healthy
            && !c[pick].stale
            && c[cur].way == Way::Direct
            && !c[cur].on_link
            && !clearly_better(c[cur].score, c[pick].score);
        let leaving_healthy_on_link = c[cur].way == Way::Direct
            && c[cur].on_link
            && c[cur].healthy
            && !c[cur].stale
            && c[pick].way == Way::Direct
            && !c[pick].on_link;
        if leaving_healthy_on_link {
            if !direct_beats_on_link(c[pick].score, c[cur].score) {
                pick = cur;
            }
        } else if !clearly_better(c[pick].score, c[cur].score) && !to_direct && !to_on_link {
            pick = cur;
        }
    }
    Some(pick)
}

#[derive(Debug)]
struct Track {
    /// (time, packets sent, packets lost) over the last `WINDOW`.
    samples: VecDeque<(Instant, u64, u64)>,
    /// Last loss rate measured with at least `WINDOW_SAMPLE` packets, decayed
    /// while the path carries only sparse pings so we do not flap back every 5 s.
    last_loss: f64,
    last_loss_at: Option<Instant>,
    rx: u64,
    rx_at: Instant,
    seen: Instant,
}

impl Track {
    fn new(now: Instant, rx: u64) -> Self {
        Self {
            samples: VecDeque::new(),
            last_loss: 0.0,
            last_loss_at: None,
            rx,
            rx_at: now,
            seen: now,
        }
    }

    /// Updates packet counters and returns `(effective_loss, d_sent)`.
    fn record(&mut self, now: Instant, sent: u64, lost: u64, rx: u64) -> (f64, u64) {
        self.seen = now;
        if rx != self.rx {
            self.rx = rx;
            self.rx_at = now;
        }
        self.samples.push_back((now, sent, lost));
        while self.samples.len() > 2 && self.samples.front().is_some_and(|f| now.duration_since(f.0) > WINDOW) {
            self.samples.pop_front();
        }
        let (_, sent0, lost0) = *self.samples.front().expect("just pushed");
        let d_sent = sent.saturating_sub(sent0);
        // Loss notifications can refer to packets sent before this window.
        let d_lost = lost.saturating_sub(lost0).min(d_sent);
        let loss = if d_sent >= WINDOW_SAMPLE {
            let measured = d_lost as f64 / d_sent as f64;
            self.last_loss = measured;
            self.last_loss_at = Some(now);
            measured
        } else {
            let decayed = match self.last_loss_at {
                Some(at) if self.last_loss > 0.0 => {
                    let age = now.saturating_duration_since(at).as_secs_f64();
                    let v = self.last_loss * 0.5f64.powf(age / LOSS_DECAY_HALF_LIFE_SECS);
                    if v < LOSS_FLOOR { 0.0 } else { v }
                }
                _ => 0.0,
            };
            if d_sent >= 4 && d_lost > 0 {
                decayed.max(d_lost as f64 / d_sent as f64)
            } else {
                decayed
            }
        };
        (loss, d_sent)
    }
}

/// Merges two candidates that refer to the exact same physical `FourTuple`
/// (e.g. Android Auto mode sharing one Endpoint between idle `rc/meet/1` and
/// active `rc/desktop/3`). Prefers the fast-failover session's metrics and
/// never lets an idle duplicate mask real loss or staleness.
fn merge_duplicate(
    a: Candidate,
    a_fast: bool,
    a_sent: u64,
    b: Candidate,
    b_fast: bool,
    b_sent: u64,
) -> (Candidate, bool, u64) {
    let pick_b = match (a_fast, b_fast) {
        (false, true) => true,
        (true, false) => false,
        _ => b_sent > a_sent || (b_sent == a_sent && b.score > a.score),
    };
    let (mut win, other, fast, sent) = if pick_b {
        (b, a, b_fast, b_sent)
    } else {
        (a, b, a_fast, a_sent)
    };
    win.current = win.current || other.current;
    win.primary = win.primary || other.primary;
    win.on_link = win.on_link || other.on_link;
    if a_fast == b_fast {
        win.healthy = win.healthy && other.healthy;
        win.score = win.score.max(other.score);
    }
    (win, fast, sent)
}

#[derive(Debug, Default)]
struct PrimaryHistory {
    seen: Option<Instant>,
    bad_at: Option<Instant>,
}

#[derive(Debug, Default)]
struct PreferState {
    tracks: HashMap<u64, Track>,
    /// Failure is local to a remote and a particular primary configuration.
    primary_history: HashMap<(u64, EndpointId), PrimaryHistory>,
    /// When each remote last switched between two own relays, for cooldown.
    last_relay_switch: HashMap<EndpointId, Instant>,
}

impl PreferState {
    fn primary_settled(&mut self, generation: u64, remote: EndpointId, paths: &[Candidate], now: Instant) -> bool {
        self.primary_history.retain(|_, h| h.seen.or(h.bad_at).is_some_and(|at| now.duration_since(at) < FORGET_AFTER));
        let key = (generation, remote);
        if paths.iter().any(|p| p.primary) {
            let h = self.primary_history.entry(key).or_default();
            h.seen = Some(now);
            if paths.iter().any(|p| p.primary && !p.healthy) {
                h.bad_at = Some(now);
            }
            h.bad_at.is_none_or(|at| now.duration_since(at) >= PRIMARY_BACK_AFTER)
        } else {
            // A disappearing path is one failure, not a new one on every tick.
            if let Some(h) = self.primary_history.get_mut(&key) && h.seen.take().is_some() {
                h.bad_at = Some(now);
            }
            true // No primary to rate.
        }
    }
}

/// The path selector set on every endpoint; see the module docs.
pub struct Prefer {
    primary_snapshot: Option<Vec<RelayUrl>>,
    is_public: fn(&RelayUrl) -> bool,
    classify: Box<dyn Fn(SocketAddr) -> EgressKind + Send + Sync>,
    state: Mutex<PreferState>,
}

impl std::fmt::Debug for Prefer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Prefer").finish_non_exhaustive()
    }
}

impl Prefer {
    /// `is_public`: whether a relay is one of the public ones.
    pub fn new(is_public: fn(&RelayUrl) -> bool) -> Self {
        Self::with_classifier(is_public, egress_kind)
    }

    /// A session selector never consults the node's mutable primary list.
    pub fn with_primary_snapshot(is_public: fn(&RelayUrl) -> bool, primary: Vec<RelayUrl>) -> Self {
        Self { primary_snapshot: Some(primary), ..Self::new(is_public) }
    }

    fn primary_config(&self) -> (u64, Cow<'_, [RelayUrl]>) {
        if let Some(primary) = &self.primary_snapshot {
            return (0, Cow::Borrowed(primary));
        }
        let current = PRIMARY.read().unwrap_or_else(|e| e.into_inner());
        (current.0, Cow::Owned(current.1.clone()))
    }

    fn relay_kind(&self, url: &RelayUrl, primary: &[RelayUrl]) -> (Way, bool) {
        if (self.is_public)(url) {
            (Way::PublicRelay, false)
        } else {
            (Way::OwnRelay, primary.iter().any(|p| same_relay(p, url)))
        }
    }

    pub(crate) fn with_classifier(
        is_public: fn(&RelayUrl) -> bool,
        classify: impl Fn(SocketAddr) -> EgressKind + Send + Sync + 'static,
    ) -> Self {
        Prefer {
            primary_snapshot: None,
            is_public,
            classify: Box::new(classify),
            state: Mutex::new(PreferState::default()),
        }
    }

    #[cfg(test)]
    fn primary_settled(&self, generation: u64, remote: EndpointId, paths: &[Candidate], now: Instant) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .primary_settled(generation, remote, paths, now)
    }
}

impl PathSelector for Prefer {
    fn select(&self, ctx: &PathSelectionContext<'_>) -> PathSelection {
        let now = Instant::now();
        let current = ctx.current();
        let (generation, primary) = self.primary_config();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut paths = Vec::new();
        let mut cands: Vec<Candidate> = Vec::new();
        let mut meta: Vec<(bool, u64)> = Vec::new();
        // From the context, not from a relay path: once the primary's dead
        // path is closed, only direct or public paths may be left.
        let remote = ctx.remote_endpoint_id();
        for psd in ctx.paths() {
            let Some(s) = psd.stats() else { continue };
            // A path noq already dropped (all zero).
            if s.cwnd == 0 && s.rtt.is_zero() {
                continue;
            }
            let (way, is_primary, on_link) = match psd.network_path().remote() {
                Addr::Relay(url, _, _) => {
                    let (way, primary) = self.relay_kind(&url, &primary);
                    (way, primary, false)
                }
                Addr::Ip(sa) => (Way::Direct, false, (self.classify)(sa) == EgressKind::PhysicalOnLink),
                _ => (Way::Direct, false, false),
            };
            let sent = s.sent_packets.saturating_sub(s.sent_plpmtud_probes);
            let lost = s.lost_packets.saturating_sub(s.lost_plpmtud_probes);
            let rx = s.udp_rx.datagrams;
            let t = state.tracks.entry(psd.path_key()).or_insert_with(|| Track::new(now, rx));
            let (loss, d_sent) = t.record(now, sent, lost, rx);
            let fast = psd.fast_failover();
            let stale_after = if fast { STALE_AFTER_SESSION } else { STALE_AFTER };
            let stale = now.duration_since(t.rx_at) >= stale_after;
            let healthy = !stale && loss < PRIMARY_BAD_LOSS;
            let cand = Candidate {
                way,
                score: s.rtt.as_secs_f64() * (1.0 + LOSS_WEIGHT * loss),
                current: Some(psd.network_path()) == current,
                stale,
                primary: is_primary,
                healthy,
                settled: true,
                on_link,
            };
            if let Some(pos) = paths.iter().position(|p: &iroh::endpoint::transports::PathSelectionData<'_>| {
                p.network_path() == psd.network_path()
            }) {
                let (a_fast, a_sent) = meta[pos];
                let (merged, m_fast, m_sent) = merge_duplicate(cands[pos], a_fast, a_sent, cand, fast, d_sent);
                cands[pos] = merged;
                meta[pos] = (m_fast, m_sent);
                if fast && !a_fast {
                    paths[pos] = psd;
                }
            } else {
                cands.push(cand);
                paths.push(psd);
                meta.push((fast, d_sent));
            }
        }
        state.tracks.retain(|_, t| now.duration_since(t.seen) < FORGET_AFTER);
        let settled = remote.is_none_or(|r| state.primary_settled(generation, r, &cands, now));
        for c in cands.iter_mut().filter(|c| c.primary) {
            c.settled = settled;
        }
        let mut selection = PathSelection::none();
        state.last_relay_switch.retain(|_, t| now.duration_since(*t) < FORGET_AFTER);
        let in_cooldown = remote
            .and_then(|r| state.last_relay_switch.get(&r))
            .is_some_and(|t| now.duration_since(*t) < RELAY_SWITCH_COOLDOWN);
        if let Some(raw_pick) = choose(&cands) {
            let i = apply_relay_cooldown(&cands, raw_pick, in_cooldown);
            if !cands[i].current {
                if let Some(r) = remote
                    && cands[i].way == Way::OwnRelay
                    && cands.iter().any(|c| c.current && c.way == Way::OwnRelay)
                {
                    state.last_relay_switch.insert(r, now);
                }
                selection.set(&paths[i]);
            }
        }
        selection
    }
}

#[cfg(test)]
mod tests {
    use super::{Candidate, Way, choose};

    fn c(way: Way, ms: f64, current: bool) -> Candidate {
        Candidate::new(way, ms / 1000.0, current)
    }

    fn p(ms: f64, current: bool, healthy: bool, settled: bool) -> Candidate {
        Candidate { primary: true, healthy, settled, ..c(Way::OwnRelay, ms, current) }
    }

    #[test]
    fn primary_snapshots_choose_independently_across_node_changes() {
        use super::{Prefer, RelayUrl, primary, set_primary};
        let urls: [RelayUrl; 2] = ["https://a.test/".parse().unwrap(), "https://b.test/".parse().unwrap()];
        let previous = primary();
        let a = Prefer::with_primary_snapshot(|_| false, vec![urls[0].clone()]);
        let b = Prefer::with_primary_snapshot(|_| false, vec![urls[1].clone()]);
        assert_eq!(primary(), previous);
        let pick = |s: &Prefer| {
            let (_, primary) = s.primary_config();
            choose(&urls.each_ref().map(|url| {
                let (way, primary) = s.relay_kind(url, &primary);
                Candidate { primary, ..c(way, 20.0, false) }
            }))
        };
        let node = Prefer::new(|_| false);
        for i in [0, 1] {
            set_primary(vec![urls[i].clone()]);
            assert_eq!(pick(&node), Some(i));
            assert_eq!(pick(&a), Some(0));
            assert_eq!(pick(&b), Some(1));
        }
        set_primary(previous);
    }

    #[test]
    fn primary_failure_is_per_peer_per_generation_and_disappearance_is_one_shot() {
        use super::{Instant, PRIMARY_BACK_AFTER, Prefer};
        let selector = Prefer::new(|_| false);
        let a = iroh::SecretKey::from_bytes(&[1; 32]).public();
        let b = iroh::SecretKey::from_bytes(&[2; 32]).public();
        let now = Instant::now();
        let up = [p(60.0, false, true, true)];
        assert!(selector.primary_settled(0, a, &up, now));
        selector.primary_settled(0, a, &[], now);
        let later = now + PRIMARY_BACK_AFTER / 2;
        selector.primary_settled(0, a, &[], later);
        assert!(selector.primary_settled(0, b, &up, later));
        assert!(selector.primary_settled(1, a, &up, later));
        assert!(!selector.primary_settled(0, a, &up, later));
        assert!(selector.primary_settled(0, a, &up, now + PRIMARY_BACK_AFTER));
        assert!(!selector.primary_settled(2, a, &[p(60.0, false, false, true)], now));
        assert!(selector.primary_settled(2, b, &up, now));
    }

    #[test]
    fn late_losses_are_bounded_even_with_sparse_traffic() {
        let now = super::Instant::now();
        let mut t = super::Track::new(now, 0);
        t.record(now, 0, 0, 0);
        assert_eq!(t.record(now, 4, 9, 0), (1.0, 4));
        assert_eq!(t.record(now, 20, 40, 0), (1.0, 20));
        assert_eq!(t.last_loss, 1.0);
    }

    #[test]
    fn live_public_and_eligible_direct_are_not_shadowed() {
        let dead = Candidate { stale: true, ..c(Way::PublicRelay, 20.0, true) };
        assert_eq!(choose(&[dead, c(Way::PublicRelay, 80.0, false)]), Some(1));
        assert_eq!(choose(&[dead]), Some(0));
        let paths = [c(Way::Direct, 50.0, true), c(Way::Direct, 35.0, false), c(Way::OwnRelay, 25.0, false)];
        assert_eq!(choose(&paths), Some(1));
    }

    #[test]
    fn the_better_path_wins_whatever_its_kind() {
        let slow_direct = [c(Way::OwnRelay, 200.0, true), c(Way::Direct, 2980.0, false)];
        assert_eq!(choose(&slow_direct), Some(0), "a 3 s direct path does not beat a 200 ms relay");
        let fast_direct = [c(Way::OwnRelay, 200.0, true), c(Way::Direct, 60.0, false)];
        assert_eq!(choose(&fast_direct), Some(1));
        let from_slow_direct = [c(Way::Direct, 2980.0, true), c(Way::OwnRelay, 200.0, false)];
        assert_eq!(choose(&from_slow_direct), Some(1), "leaves a direct path that turned slow");
    }

    #[test]
    fn about_as_good_goes_direct_and_otherwise_stays() {
        let close = [c(Way::OwnRelay, 200.0, true), c(Way::Direct, 210.0, false)];
        assert_eq!(choose(&close), Some(1), "about as good: direct, which costs the relay nothing");
        let stay = [c(Way::Direct, 200.0, true), c(Way::OwnRelay, 190.0, false)];
        assert_eq!(choose(&stay), Some(0), "10 ms less is not clearly better");
        let two_direct = [c(Way::Direct, 100.0, true), c(Way::Direct, 96.0, false)];
        assert_eq!(choose(&two_direct), Some(0), "no flapping between direct paths");
        let first = [c(Way::OwnRelay, 200.0, false), c(Way::Direct, 205.0, false)];
        assert_eq!(choose(&first), Some(1));
    }

    #[test]
    fn a_loaded_direct_path_is_not_left_for_a_slightly_faster_relay() {
        let wifi = [c(Way::Direct, 18.0, true), c(Way::OwnRelay, 2.0, false)];
        assert_eq!(choose(&wifi), Some(0), "Wi-Fi jitter on the direct path is not a reason to leave it");
        let bad = [c(Way::Direct, 80.0, true), c(Way::OwnRelay, 2.0, false)];
        assert_eq!(choose(&bad), Some(1), "a direct path that really turned slow is left");
        let back = [c(Way::OwnRelay, 20.0, true), c(Way::Direct, 18.0, false)];
        assert_eq!(choose(&back), Some(1), "about as good: back to direct");
    }

    #[test]
    fn a_public_relay_only_while_nothing_else_is_open() {
        let only = [c(Way::PublicRelay, 300.0, true)];
        assert_eq!(choose(&only), Some(0));
        let slower_own = [c(Way::PublicRelay, 150.0, true), c(Way::OwnRelay, 400.0, false)];
        assert_eq!(choose(&slower_own), Some(1));
        assert_eq!(choose(&[]), None);
    }

    #[test]
    fn without_a_primary_the_best_relay_wins() {
        let v = [c(Way::OwnRelay, 200.0, true), c(Way::OwnRelay, 60.0, false)];
        assert_eq!(choose(&v), Some(1), "a clearly faster relay takes over mid-session");
        let v = [c(Way::OwnRelay, 100.0, true), c(Way::OwnRelay, 95.0, false)];
        assert_eq!(choose(&v), Some(0), "no flapping between about equal relays");
    }

    #[test]
    fn a_dead_path_loses_to_a_live_one() {
        let dead = Candidate { stale: true, ..c(Way::Direct, 3.0, true) };
        assert_eq!(choose(&[dead, c(Way::OwnRelay, 120.0, false)]), Some(1));
        assert_eq!(choose(&[dead]), Some(0), "still taken when nothing else is open");
    }

    #[test]
    fn the_primary_relay_carries_the_data_while_it_works() {
        let v = [c(Way::OwnRelay, 40.0, true), p(200.0, false, true, true)];
        assert_eq!(choose(&v), Some(1), "the primary even though slower");
        let v = [p(200.0, true, true, false), c(Way::OwnRelay, 40.0, false)];
        assert_eq!(choose(&v), Some(0), "stays on the primary");
        let v = [p(200.0, true, false, false), c(Way::OwnRelay, 400.0, false)];
        assert_eq!(choose(&v), Some(1), "a failed primary rolls to another relay");
        let v = [c(Way::OwnRelay, 400.0, true), p(200.0, false, true, false)];
        assert_eq!(choose(&v), Some(0), "back only after working for a while");
        let v = [c(Way::OwnRelay, 400.0, true), p(200.0, false, true, true)];
        assert_eq!(choose(&v), Some(1), "then back");
        let v = [p(200.0, true, true, true), c(Way::Direct, 5.0, false)];
        assert_eq!(choose(&v), Some(1), "a direct path still wins");
        let v = [p(200.0, true, false, false)];
        assert_eq!(choose(&v), Some(0), "a failed primary that is all there is");
    }

    #[test]
    fn sparse_pings_decay_loss_instead_of_ping_ponging_at_5s() {
        use std::time::{Duration, Instant};

        let t0 = Instant::now();
        let mut tr = super::Track::new(t0, 0);
        // Active traffic observes 25% loss over 100 packets.
        tr.record(t0, 0, 0, 0);
        let (loss, _) = tr.record(t0 + Duration::from_secs(1), 100, 25, 75);
        assert!((loss - 0.25).abs() < 1e-6);

        // Traffic switches away; path only sends 2 pings/s (< 20 packets in 4 s).
        let mut sent = 100;
        let mut rx = 75;
        for sec in 2..=6 {
            sent += 2;
            rx += 2;
            let (l, _) = tr.record(t0 + Duration::from_secs(sec), sent, 25, rx);
            if sec == 6 {
                // 5 s after leaving the lossy path, remembered loss must still be substantial
                // (~0.25 * 0.5^(5/30) ≈ 0.223), NOT snapped to 0.0.
                assert!(l > 0.15, "loss decayed too fast after 5 s: {l}");
            }
        }
        // After 90 s of clean pings (3 half-lives), loss has decayed below 4%.
        let (later, _) = tr.record(t0 + Duration::from_secs(91), sent + 2, 25, rx + 2);
        assert!(later < 0.04, "loss should eventually decay to let recovered path retry: {later}");
    }

    #[test]
    fn duplicate_four_tuple_prefers_active_session_over_idle_lobby() {
        let idle_lobby = Candidate { way: Way::Direct, score: 0.040, current: false, stale: false, primary: false, healthy: true, settled: true, on_link: false };
        let lossy_session = Candidate { way: Way::Direct, score: 0.160, current: true, stale: false, primary: false, healthy: false, settled: true, on_link: false };
        let (merged, fast, sent) = super::merge_duplicate(idle_lobby, false, 2, lossy_session, true, 500);
        assert!(fast);
        assert_eq!(sent, 500);
        assert!((merged.score - 0.160).abs() < 1e-6);
        assert!(!merged.healthy);
        assert!(merged.current);
    }

    #[test]
    fn fast_backup_relay_does_not_beat_direct_on_behalf_of_slow_primary() {
        // 1. Primary 200 ms (healthy, settled), Backup 2 ms, Direct 30 ms -> Direct (30 ms).
        let v = [p(200.0, false, true, true), c(Way::OwnRelay, 2.0, false), c(Way::Direct, 30.0, false)];
        assert_eq!(choose(&v), Some(2), "Direct 30 ms beats Primary 200 ms despite 2 ms backup");

        // 2. Direct 40 ms (current), Backup 2 ms, Primary 200 ms (settled) -> stays on Direct (40 ms).
        let v = [c(Way::Direct, 40.0, true), c(Way::OwnRelay, 2.0, false), p(200.0, false, true, true)];
        assert_eq!(choose(&v), Some(0), "live Direct 40 ms must not be kicked onto Primary 200 ms");

        // 3. Primary 200 ms (current), Direct 10 ms, Backup 2 ms -> switches to Direct (10 ms).
        let v = [p(200.0, true, true, true), c(Way::Direct, 10.0, false), c(Way::OwnRelay, 2.0, false)];
        assert_eq!(choose(&v), Some(1), "switches from Primary 200 ms to Direct 10 ms");

        // 4. Backup 40 ms (current), Primary 200 ms (settled), Direct 60 ms -> switches to Direct (60 ms).
        let v = [c(Way::OwnRelay, 40.0, true), p(200.0, false, true, true), c(Way::Direct, 60.0, false)];
        assert_eq!(choose(&v), Some(2), "Direct 60 ms beats newly-settled Primary 200 ms");

        // 5. Primary 20 ms (settled), Backup 2 ms, Direct 80 ms -> selects Primary (20 ms).
        let v = [p(20.0, false, true, true), c(Way::OwnRelay, 2.0, false), c(Way::Direct, 80.0, false)];
        assert_eq!(choose(&v), Some(0), "fast Primary 20 ms beats Direct 80 ms without falling to Backup 2 ms");
    }

    #[test]
    fn relay_switch_cooldown_suppresses_only_healthy_own_relay_churn() {
        let apply = super::apply_relay_cooldown;

        // 1. Healthy OwnRelay -> OwnRelay is suppressed during cooldown, allowed once expired.
        let v = [c(Way::OwnRelay, 200.0, true), c(Way::OwnRelay, 60.0, false)];
        assert_eq!(choose(&v), Some(1));
        assert_eq!(apply(&v, 1, true), 0, "healthy own-relay switch held during cooldown");
        assert_eq!(apply(&v, 1, false), 1, "healthy own-relay switch allowed outside cooldown");

        // 2. Stale OwnRelay fails over immediately during cooldown.
        let v = [Candidate { stale: true, healthy: false, ..c(Way::OwnRelay, 200.0, true) }, c(Way::OwnRelay, 60.0, false)];
        assert_eq!(apply(&v, 1, true), 1, "stale own-relay fails over during cooldown");

        // 3. Unhealthy (!healthy) OwnRelay fails over immediately during cooldown.
        let v = [Candidate { healthy: false, ..c(Way::OwnRelay, 200.0, true) }, c(Way::OwnRelay, 60.0, false)];
        assert_eq!(apply(&v, 1, true), 1, "unhealthy own-relay fails over during cooldown");

        // 4. OwnRelay -> Direct upgrade happens immediately during cooldown.
        let v = [c(Way::OwnRelay, 200.0, true), c(Way::Direct, 60.0, false)];
        assert_eq!(apply(&v, 1, true), 1, "upgrade to direct is never blocked by relay cooldown");

        // 5. PublicRelay -> OwnRelay upgrade happens immediately during cooldown.
        let v = [c(Way::PublicRelay, 150.0, true), c(Way::OwnRelay, 400.0, false)];
        assert_eq!(apply(&v, 1, true), 1, "leaving public relay is never blocked by relay cooldown");

        // 6. Settled primary relay reclaim happens immediately during cooldown.
        let v = [c(Way::OwnRelay, 40.0, true), p(200.0, false, true, true)];
        assert_eq!(apply(&v, 1, true), 1, "settled primary relay reclaims during cooldown");
    }

    #[test]
    fn verified_on_link_prefers_physical_lan_over_overlay_without_flapping() {
        let on_link = |ms: f64, current: bool, healthy: bool| Candidate {
            on_link: true,
            healthy,
            ..c(Way::Direct, ms, current)
        };

        // 1. Overlay 2ms active, verified physical LAN 0.5ms appears -> switches immediately.
        let v = [c(Way::Direct, 2.0, true), on_link(0.5, false, true)];
        assert_eq!(choose(&v), Some(1), "verified on-link 0.5ms beats 2ms overlay without 5ms hysteresis");

        // 2. Overlay 2ms active, physical LAN 3ms (not clearly worse) -> still prefers physical LAN.
        let v = [c(Way::Direct, 2.0, true), on_link(3.0, false, true)];
        assert_eq!(choose(&v), Some(1), "healthy on-link within 5ms of overlay still wins");

        // 3. VPN/TUN hijacks overlapping subnet (on_link=false) at 0.5ms -> does NOT bypass 5ms hysteresis.
        let v = [c(Way::Direct, 2.0, true), c(Way::Direct, 0.5, false)];
        assert_eq!(choose(&v), Some(0), "unverified direct path stays behind 5ms hysteresis");

        // 4. Physical LAN degrades (high RTT/loss -> 30ms) while overlay is 2ms -> falls back to overlay.
        let v = [on_link(30.0, true, true), c(Way::Direct, 2.0, false)];
        assert_eq!(choose(&v), Some(1), "clearly worse physical LAN falls back to healthy overlay");

        // 5. Asymmetric exit hysteresis: overlay steady at 2ms while healthy LAN hovers 6.9ms -> 7.1ms -> 12ms.
        // Once on LAN, stays on LAN without ping-ponging across the 5ms enter threshold.
        assert_eq!(choose(&[c(Way::Direct, 2.0, true), on_link(6.9, false, true)]), Some(1));
        assert_eq!(choose(&[c(Way::Direct, 2.0, false), on_link(7.1, true, true)]), Some(1));
        assert_eq!(choose(&[c(Way::Direct, 2.0, false), on_link(12.0, true, true)]), Some(1));
        assert_eq!(choose(&[c(Way::Direct, 2.0, false), on_link(20.0, true, true)]), Some(0));

        // 6. Unhealthy on-link (e.g. >=20% loss) does NOT steal traffic back from healthy overlay.
        let v = [c(Way::Direct, 2.0, true), on_link(3.0, false, false)];
        assert_eq!(choose(&v), Some(0), "unhealthy physical LAN must not flap back");

        // 7. Cold start (neither current): physical LAN wins over slightly faster overlay within 5ms.
        let v = [c(Way::Direct, 1.5, false), on_link(2.0, false, true)];
        assert_eq!(choose(&v), Some(1), "cold start prefers healthy physical LAN when about as good");
    }

    #[test]
    fn quic_multipath_hot_migrates_from_overlay_to_physical_lan_on_same_connection() {
        use super::{EgressKind, Prefer};
        use iroh::{
            Endpoint, EndpointAddr, TransportAddr,
            endpoint::{RelayMode, presets},
        };
        use std::{
            sync::Arc,
            time::{Duration, Instant},
        };

        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            const TEST_ALPN: &[u8] = b"rc/test-multipath/1";
            // Host binds IPv4 + IPv6 loopback sockets so one simulates a virtual
            // overlay direct path and the other simulates a verified physical LAN path.
            let host = Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0")
                .unwrap()
                .bind_addr("[::1]:0")
                .unwrap()
                .alpns(vec![TEST_ALPN.to_vec()])
                .bind()
                .await
                .unwrap();
            let host_id = host.id();
            let sockets = host.bound_sockets();
            let overlay_addr = sockets.iter().copied().find(|a| a.is_ipv4()).unwrap();
            let lan_addr = sockets.iter().copied().find(|a| a.is_ipv6()).unwrap();

            let selector = Arc::new(Prefer::with_classifier(
                |_| false,
                move |addr| {
                    if addr == lan_addr {
                        EgressKind::PhysicalOnLink
                    } else if addr == overlay_addr {
                        EgressKind::VirtualOverlay
                    } else {
                        EgressKind::Other
                    }
                },
            ));
            let client = Endpoint::builder(presets::Minimal)
                .relay_mode(RelayMode::Disabled)
                .clear_ip_transports()
                .bind_addr("127.0.0.1:0")
                .unwrap()
                .bind_addr("[::1]:0")
                .unwrap()
                .path_selector(selector)
                .bind()
                .await
                .unwrap();

            let host_task = tokio::spawn(async move {
                let conn = host.accept().await.unwrap().await.unwrap();
                let (mut send, mut recv) = conn.accept_bi().await.unwrap();
                let mut buf = [0u8; 4];
                recv.read_exact(&mut buf).await.unwrap();
                send.write_all(&buf).await.unwrap();
                recv.read_exact(&mut buf).await.unwrap();
                send.write_all(&buf).await.unwrap();
                (host, conn)
            });

            // 1. Connect initially over the overlay address only.
            let target = EndpointAddr::from_parts(host_id, [TransportAddr::Ip(overlay_addr)]);
            let conn = tokio::time::timeout(Duration::from_secs(5), client.connect(target, TEST_ALPN))
                .await
                .unwrap()
                .unwrap();
            let initial_stable_id = conn.stable_id();
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            send.write_all(b"ping").await.unwrap();
            let mut reply = [0u8; 4];
            recv.read_exact(&mut reply).await.unwrap();
            assert_eq!(&reply, b"ping");

            let selected_ip = |c: &iroh::endpoint::Connection| {
                c.paths().iter().find(|p| p.is_selected()).and_then(|p| match p.remote_addr() {
                    TransportAddr::Ip(sa) => Some(*sa),
                    _ => None,
                })
            };
            assert_eq!(selected_ip(&conn), Some(overlay_addr));

            // 2. Trigger seamless multipath hot migration to the verified physical LAN address.
            client.try_direct_addr(host_id, lan_addr);
            let deadline = Instant::now() + Duration::from_secs(5);
            while selected_ip(&conn) != Some(lan_addr) {
                assert!(
                    Instant::now() < deadline,
                    "expected hot migration from {overlay_addr} to {lan_addr}, still on {:?}",
                    selected_ip(&conn)
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }

            // 3. Verify the exact same QUIC connection and active stream stayed alive seamlessly.
            assert_eq!(conn.stable_id(), initial_stable_id);
            assert!(conn.close_reason().is_none());
            send.write_all(b"pong").await.unwrap();
            recv.read_exact(&mut reply).await.unwrap();
            assert_eq!(&reply, b"pong");

            let (host, _hconn) = tokio::time::timeout(Duration::from_secs(2), host_task).await.unwrap().unwrap();
            client.close().await;
            host.close().await;
        });
    }
}
