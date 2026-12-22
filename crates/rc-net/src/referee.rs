//! Pure virtual-clock per-session path selection referee.
//!
//! Enforces one active path and at most one trial path per session with a
//! monotonically increasing epoch, immediate dead-path failover, demand-gated
//! load trials that start timing only after nomination ACK and real media
//! progress, and capped exponential backoff on failed candidates.

use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

const ACK_TIMEOUT: Duration = Duration::from_millis(800);
const MEDIA_START_TIMEOUT: Duration = Duration::from_millis(1200);
const TRIAL_EVAL_DURATION: Duration = Duration::from_millis(1500);
const ACTIVE_WINDOW: Duration = Duration::from_secs(3);
const TRIAL_MAX_BYTES: u64 = 2 * 1024 * 1024;
const BASE_BACKOFF: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(120);
const SATISFY_RATIO: f64 = 0.90;
const UNDERSUPPLY_RATIO: f64 = 0.85;
const MIN_IMPROVEMENT_RATIO: f64 = 1.20;
const MIN_IMPROVEMENT_BPS: u64 = 150_000;

/// Path cost tier, ordered from most preferred (lowest cost) to least preferred.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PathTier {
    PhysicalOnLink,
    Direct,
    OwnRelayPrimary,
    OwnRelay,
    PublicRelay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathCandidate {
    pub id: u32,
    pub tier: PathTier,
    pub alive: bool,
    pub verified: bool,
    pub rtt: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveDemand {
    pub demanded_bps: u64,
    pub active: bool,
}

/// Computes effective media demand in bps from host stats and configured stream cap.
///
/// Healthy application-limited streams (no skips, encoder below rate ceiling) demand
/// what they actually send (`kbps`), avoiding false undersupply on low-bitrate scenes.
/// Congestion-limited streams (skipping frames, or encoder saturating a squeezed rate
/// ceiling below `max_bps`) demand up to `max_bps` so throttled paths cannot look
/// satisfied merely because the rate controller backed off.
pub fn effective_demanded_bps(kbps: u32, rate_kbps: u32, skipped_pm: u16, max_bps: u64) -> u64 {
    let sent_bps = u64::from(kbps).saturating_mul(1000);
    let rate_bps = u64::from(rate_kbps).saturating_mul(1000);
    let cap_bps = if max_bps > 0 { max_bps } else { rate_bps };
    let congested = skipped_pm >= 50
        || (rate_bps > 0
            && sent_bps > 0
            && sent_bps.saturating_mul(10) >= rate_bps.saturating_mul(8)
            && rate_bps.saturating_mul(10) < cap_bps.saturating_mul(9));
    if congested {
        cap_bps.max(sent_bps)
    } else {
        sent_bps.saturating_mul(3) / 4
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeliverySnapshot {
    pub path_epoch: u32,
    pub offered_bytes: u64,
    pub rx_bytes: u64,
    pub valid_frames: u64,
    pub offered_frames: u64,
    pub span: Duration,
    pub control_ok: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefereeDecision {
    Keep,
    Failover { epoch: u32, path_id: u32, reason: &'static str },
    StartTrial { epoch: u32, path_id: u32, reason: &'static str },
    CommitTrial { epoch: u32, path_id: u32, reason: &'static str },
    RollbackTrial { epoch: u32, path_id: u32, reason: &'static str },
}

#[derive(Clone, Copy, Debug, Default)]
struct DeliveryStats {
    offered_bytes: u64,
    rx_bytes: u64,
    span: Duration,
    control_ok: bool,
    samples: u32,
}

impl DeliveryStats {
    fn record(&mut self, snap: DeliverySnapshot) {
        self.offered_bytes = self.offered_bytes.saturating_add(snap.offered_bytes);
        self.rx_bytes = self.rx_bytes.saturating_add(snap.rx_bytes);
        self.span = self.span.saturating_add(snap.span);
        self.control_ok = snap.control_ok;
        self.samples = self.samples.saturating_add(1);
    }

    fn rx_bps(&self) -> u64 {
        let secs = self.span.as_secs_f64();
        if secs <= 0.0 {
            0
        } else {
            ((self.rx_bytes as f64) * 8.0 / secs) as u64
        }
    }

    fn satisfies(&self, demanded_bps: u64) -> bool {
        self.samples > 0
            && self.span > Duration::ZERO
            && self.control_ok
            && (self.rx_bps() as f64) >= (demanded_bps as f64) * SATISFY_RATIO
    }

    fn undersupplied(&self, demanded_bps: u64) -> bool {
        self.samples > 0
            && self.span > Duration::ZERO
            && (!self.control_ok || (self.rx_bps() as f64) < (demanded_bps as f64) * UNDERSUPPLY_RATIO)
    }
}

#[derive(Clone, Debug, Default)]
struct ActiveWindow {
    samples: VecDeque<DeliverySnapshot>,
    total_span: Duration,
}

impl ActiveWindow {
    fn clear(&mut self) {
        self.samples.clear();
        self.total_span = Duration::ZERO;
    }

    fn record(&mut self, snap: DeliverySnapshot) {
        self.total_span = self.total_span.saturating_add(snap.span);
        self.samples.push_back(snap);
        while self.samples.len() > 1 && self.total_span > ACTIVE_WINDOW {
            if let Some(old) = self.samples.pop_front() {
                self.total_span = self.total_span.saturating_sub(old.span);
            }
        }
    }

    fn snapshot(&self) -> DeliveryStats {
        let mut stats = DeliveryStats::default();
        for &s in &self.samples {
            stats.record(s);
        }
        stats
    }
}

#[derive(Clone, Copy, Debug)]
struct TrialState {
    epoch: u32,
    path_id: u32,
    tier: PathTier,
    prev_active: u32,
    active_tier: PathTier,
    active_snapshot: DeliveryStats,
    started_at: Instant,
    acked: bool,
    media_started_at: Option<Instant>,
    active_wait: Duration,
    active_eval: Duration,
    last_tick_at: Instant,
    stats: DeliveryStats,
}

impl TrialState {
    fn advance_active(&mut self, now: Instant, demand_active: bool) {
        let dt = now.saturating_duration_since(self.last_tick_at);
        self.last_tick_at = now;
        if !demand_active {
            return;
        }
        if self.acked && self.media_started_at.is_none() {
            self.active_wait = self.active_wait.saturating_add(dt);
        }
        if self.media_started_at.is_some() {
            self.active_eval = self.active_eval.saturating_add(dt);
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct BackoffState {
    failures: u32,
    retry_at: Instant,
}

#[derive(Debug, Clone, Copy)]
struct PendingFailover {
    epoch: u32,
    path_id: u32,
    started_at: Instant,
}

/// Deterministic virtual-clock path referee for a single desktop session.
pub struct PathReferee {
    epoch: u32,
    active_path: u32,
    active_epoch: u32,
    active_window: ActiveWindow,
    pending_failover: Option<PendingFailover>,
    // Nominating a live route is not proof that the peer accepts it. Keep this
    // separate from long quality-trial backoff: a sole route must retry soon.
    failed_nominations: HashMap<u32, (u8, Instant)>,
    trial: Option<TrialState>,
    demand: ActiveDemand,
    backoffs: HashMap<u32, BackoffState>,
    last_candidate_ids: Vec<u32>,
    has_seen_candidates: bool,
}

impl PathReferee {
    pub fn new(initial_path_id: u32) -> Self {
        Self {
            epoch: 0,
            active_path: initial_path_id,
            active_epoch: 0,
            active_window: ActiveWindow::default(),
            pending_failover: None,
            failed_nominations: HashMap::new(),
            trial: None,
            demand: ActiveDemand { demanded_bps: 0, active: false },
            backoffs: HashMap::new(),
            last_candidate_ids: Vec::new(),
            has_seen_candidates: false,
        }
    }

    pub fn active_path(&self) -> u32 {
        self.active_path
    }

    pub fn active_epoch(&self) -> u32 {
        self.active_epoch
    }

    pub fn trial_path(&self) -> Option<(u32, u32)> {
        self.trial.map(|t| (t.epoch, t.path_id))
    }

    pub fn update_demand(&mut self, demand: ActiveDemand) {
        self.demand = demand;
    }

    pub fn on_nomination_ack(&mut self, now: Instant, epoch: u32, ok: bool) -> RefereeDecision {
        if let Some(pf) = self.pending_failover
            && pf.epoch == epoch
        {
            self.pending_failover = None;
            if ok {
                self.active_path = pf.path_id;
                self.active_epoch = pf.epoch;
                self.active_window.clear();
                self.failed_nominations.remove(&pf.path_id);
            } else {
                self.defer_nomination(now, pf.path_id);
            }
            return RefereeDecision::Keep;
        }
        let Some(trial) = self.trial else {
            return RefereeDecision::Keep;
        };
        if trial.epoch != epoch {
            return RefereeDecision::Keep;
        }
        if !ok {
            return self.rollback_trial(now, "nomination_rejected");
        }
        if let Some(t) = self.trial.as_mut() {
            t.acked = true;
            t.last_tick_at = now;
        }
        RefereeDecision::Keep
    }

    pub fn on_delivery(&mut self, now: Instant, snap: DeliverySnapshot) -> RefereeDecision {
        let demand_active = self.demand.active && self.demand.demanded_bps > 0;
        if !demand_active {
            return RefereeDecision::Keep;
        }
        if snap.path_epoch == self.active_epoch {
            self.active_window.record(snap);
            return RefereeDecision::Keep;
        }

        let Some(t) = self.trial.as_mut() else {
            return RefereeDecision::Keep;
        };
        if snap.path_epoch != t.epoch || !t.acked {
            return RefereeDecision::Keep;
        }

        if t.media_started_at.is_none() {
            if snap.rx_bytes > 0 {
                t.stats.record(snap);
                t.media_started_at = Some(now);
                t.last_tick_at = now;
            } else {
                t.advance_active(now, demand_active);
            }
        } else {
            t.stats.record(snap);
            t.advance_active(now, demand_active);
        }
        self.maybe_decide_trial(now)
    }

    pub fn tick(
        &mut self,
        now: Instant,
        candidates: &[PathCandidate],
        demand: ActiveDemand,
    ) -> RefereeDecision {
        let prev_demand_active = self.demand.active && self.demand.demanded_bps > 0;
        self.demand = demand;
        let demand_active = self.demand.active && self.demand.demanded_bps > 0;

        let mut verified_ids: Vec<u32> = candidates
            .iter()
            .filter(|c| c.alive && c.verified)
            .map(|c| c.id)
            .collect();
        verified_ids.sort_unstable();
        self.failed_nominations.retain(|id, _| verified_ids.binary_search(id).is_ok());
        if self.has_seen_candidates && verified_ids != self.last_candidate_ids {
            self.backoffs.clear();
        }
        self.has_seen_candidates = true;
        self.last_candidate_ids = verified_ids;

        if let Some(pf) = self.pending_failover {
            let target_live = candidates.iter().any(|c| c.id == pf.path_id && c.alive && c.verified);
            if target_live {
                if now.saturating_duration_since(pf.started_at) < ACK_TIMEOUT {
                    return RefereeDecision::Keep;
                }
                self.defer_nomination(now, pf.path_id);
            }
            self.pending_failover = None;
        }

        let active_cand = candidates.iter().find(|c| c.id == self.active_path);
        let active_alive = active_cand.is_some_and(|c| c.alive);
        if !active_alive {
            let best = candidates
                .iter()
                .filter(|c| c.id != self.active_path && c.alive && c.verified && !self.nomination_deferred(c.id, now))
                .min_by_key(|c| (self.nomination_failures(c.id), c.tier, c.rtt, c.id));
            return match best {
                Some(target) => {
                    let epoch = self.next_epoch();
                    self.trial = None;
                    self.pending_failover = Some(PendingFailover {
                        epoch,
                        path_id: target.id,
                        started_at: now,
                    });
                    RefereeDecision::Failover {
                        epoch,
                        path_id: target.id,
                        reason: "active_dead",
                    }
                }
                None => RefereeDecision::Keep,
            };
        }

        if let Some(trial) = self.trial.as_mut() {
            trial.advance_active(now, prev_demand_active);
            let trial = *trial;
            let trial_alive = candidates.iter().any(|c| c.id == trial.path_id && c.alive);
            if !trial_alive {
                return self.rollback_trial(now, "trial_dead");
            }
            if !trial.acked && now.saturating_duration_since(trial.started_at) >= ACK_TIMEOUT {
                return self.rollback_trial(now, "nomination_timeout");
            }
            if trial.acked
                && trial.media_started_at.is_none()
                && demand_active
                && trial.active_wait >= MEDIA_START_TIMEOUT
            {
                return self.rollback_trial(now, "trial_no_media");
            }
            return self.maybe_decide_trial(now);
        }

        let active_tier = active_cand.expect("checked alive").tier;
        // Host pauses video while on PublicRelay (setting demand_active = false), and even with
        // active demand we should leave PublicRelay as soon as any verified non-PublicRelay path exists.
        if active_tier == PathTier::PublicRelay {
            let best = candidates
                .iter()
                .filter(|c| {
                    c.id != self.active_path
                        && c.alive
                        && c.verified
                        && c.tier != PathTier::PublicRelay
                        && !self.in_backoff(c.id, now)
                })
                .min_by_key(|c| (self.nomination_failures(c.id), c.tier, c.rtt, c.id));
            if let Some(target) = best {
                let epoch = self.next_epoch();
                self.trial = None;
                self.pending_failover = Some(PendingFailover {
                    epoch,
                    path_id: target.id,
                    started_at: now,
                });
                return RefereeDecision::Failover {
                    epoch,
                    path_id: target.id,
                    reason: "leave_public_relay",
                };
            }
        }
        if !demand_active {
            return RefereeDecision::Keep;
        }
        let demanded = self.demand.demanded_bps;
        let active_snapshot = self.active_window.snapshot();
        let active_undersupplied = active_snapshot.undersupplied(demanded);
        let active_satisfied = active_snapshot.satisfies(demanded);

        let (candidate, reason) = if active_undersupplied {
            let c = candidates
                .iter()
                .filter(|c| {
                    c.id != self.active_path
                        && c.alive
                        && c.verified
                        && c.tier != PathTier::PublicRelay
                        && !self.in_backoff(c.id, now)
                })
                .min_by_key(|c| (c.tier, c.rtt, c.id));
            (c, "active_undersupplied")
        } else if active_satisfied {
            let c = candidates
                .iter()
                .filter(|c| {
                    c.id != self.active_path
                        && c.alive
                        && c.verified
                        && c.tier != PathTier::PublicRelay
                        && c.tier < active_tier
                        && !self.in_backoff(c.id, now)
                })
                .min_by_key(|c| (c.tier, c.rtt, c.id));
            (c, "lower_cost_tier")
        } else {
            (None, "")
        };

        if let Some(target) = candidate {
            let epoch = self.next_epoch();
            self.trial = Some(TrialState {
                epoch,
                path_id: target.id,
                tier: target.tier,
                prev_active: self.active_path,
                active_tier,
                active_snapshot,
                started_at: now,
                acked: false,
                media_started_at: None,
                active_wait: Duration::ZERO,
                active_eval: Duration::ZERO,
                last_tick_at: now,
                stats: DeliveryStats::default(),
            });
            RefereeDecision::StartTrial {
                epoch,
                path_id: target.id,
                reason,
            }
        } else {
            RefereeDecision::Keep
        }
    }

    fn maybe_decide_trial(&mut self, now: Instant) -> RefereeDecision {
        let Some(trial) = self.trial else {
            return RefereeDecision::Keep;
        };
        if trial.media_started_at.is_none() {
            return RefereeDecision::Keep;
        }
        if !self.demand.active || self.demand.demanded_bps == 0 {
            return RefereeDecision::Keep;
        }

        let ready = trial.active_eval >= TRIAL_EVAL_DURATION
            || trial.stats.offered_bytes >= TRIAL_MAX_BYTES;
        if !ready {
            return RefereeDecision::Keep;
        }

        let demanded = self.demand.demanded_bps;
        let trial_satisfies = trial.stats.satisfies(demanded);
        let active_satisfied = trial.active_snapshot.satisfies(demanded);
        let trial_ok =
            trial.stats.control_ok && trial.stats.samples > 0 && trial.stats.span > Duration::ZERO;

        let reason = if trial_satisfies && !active_satisfied {
            Some("trial_meets_demand")
        } else if trial_ok && !active_satisfied && !trial_satisfies {
            let active_bps = trial.active_snapshot.rx_bps();
            let trial_bps = trial.stats.rx_bps();
            let min_required = ((active_bps as f64) * MIN_IMPROVEMENT_RATIO) as u64;
            let min_required = min_required.max(active_bps.saturating_add(MIN_IMPROVEMENT_BPS));
            (trial_bps >= min_required).then_some("trial_clear_improvement")
        } else if active_satisfied && trial.tier < trial.active_tier && trial_satisfies {
            Some("trial_lower_cost_satisfies")
        } else {
            None
        };

        match reason {
            Some(reason) => {
                self.trial = None;
                if !active_satisfied {
                    self.record_failure(now, trial.prev_active);
                }
                self.active_path = trial.path_id;
                self.active_epoch = trial.epoch;
                self.active_window.clear();
                self.active_window.record(DeliverySnapshot {
                    path_epoch: trial.epoch,
                    offered_bytes: trial.stats.offered_bytes,
                    rx_bytes: trial.stats.rx_bytes,
                    valid_frames: 0,
                    offered_frames: 0,
                    span: trial.stats.span,
                    control_ok: trial.stats.control_ok,
                });
                RefereeDecision::CommitTrial {
                    epoch: trial.epoch,
                    path_id: trial.path_id,
                    reason,
                }
            }
            None => self.rollback_trial(now, "trial_not_better"),
        }
    }

    fn rollback_trial(&mut self, now: Instant, reason: &'static str) -> RefereeDecision {
        let trial = self.trial.take().expect("trial present");
        self.record_failure(now, trial.path_id);
        let epoch = self.next_epoch();
        self.active_path = trial.prev_active;
        self.active_epoch = epoch;
        RefereeDecision::RollbackTrial {
            epoch,
            path_id: trial.prev_active,
            reason,
        }
    }

    fn record_failure(&mut self, now: Instant, path_id: u32) {
        let entry = self.backoffs.entry(path_id).or_insert(BackoffState {
            failures: 0,
            retry_at: now,
        });
        entry.failures = entry.failures.saturating_add(1);
        let shift = entry.failures.saturating_sub(1).min(8);
        let delay = BASE_BACKOFF
            .saturating_mul(1u32 << shift)
            .min(MAX_BACKOFF);
        entry.retry_at = now + delay;
    }

    fn nomination_failures(&self, path_id: u32) -> u8 {
        self.failed_nominations.get(&path_id).map_or(0, |(count, _)| *count)
    }

    fn defer_nomination(&mut self, now: Instant, path_id: u32) {
        let count = self.nomination_failures(path_id).saturating_add(1);
        // 0.8s, 1.6s, 3.2s maximum, with untried alternatives considered first.
        let delay = ACK_TIMEOUT * (1u32 << count.saturating_sub(1).min(2));
        self.failed_nominations.insert(path_id, (count, now + delay));
    }

    fn nomination_deferred(&self, path_id: u32, now: Instant) -> bool {
        self.failed_nominations.get(&path_id).is_some_and(|(_, t)| now < *t)
    }

    fn in_backoff(&self, path_id: u32, now: Instant) -> bool {
        self.nomination_deferred(path_id, now) || self.backoffs
            .get(&path_id)
            .is_some_and(|b| now < b.retry_at)
    }

    fn next_epoch(&mut self) -> u32 {
        self.epoch = self.epoch.saturating_add(1);
        self.epoch
    }
}

fn path_id_u32(id: iroh::endpoint::PathId) -> u32 {
    id.to_string().parse().unwrap_or(0)
}

/// Returns the currently selected path's id as `u32`, or `0` if none is selected yet.
pub fn initial_path_id(conn: &iroh::endpoint::Connection) -> u32 {
    conn.paths()
        .iter()
        .find(|p| p.is_selected())
        .map_or(0, |p| path_id_u32(p.id()))
}

/// Snapshots open paths on `conn` into [`PathCandidate`] entries for [`PathReferee`].
pub fn candidates_from_conn(
    conn: &iroh::endpoint::Connection,
    primary_relays: &[iroh::RelayUrl],
    is_physical_lan: impl Fn(std::net::IpAddr) -> bool,
) -> Vec<PathCandidate> {
    candidates_from_conn_with_route(conn, primary_relays, |sa| is_physical_lan(sa.ip()))
}

/// As above, preserving IPv6 scope and the endpoint for OS route-based classification.
pub fn candidates_from_conn_with_route(
    conn: &iroh::endpoint::Connection,
    primary_relays: &[iroh::RelayUrl],
    is_physical_lan: impl Fn(std::net::SocketAddr) -> bool,
) -> Vec<PathCandidate> {
    conn.paths()
        .iter()
        .map(|p| {
            let tier = match p.remote_addr() {
                iroh::TransportAddr::Ip(sa) => {
                    if is_physical_lan(*sa) {
                        PathTier::PhysicalOnLink
                    } else {
                        PathTier::Direct
                    }
                }
                iroh::TransportAddr::Relay(u) => {
                    if crate::net::public_index(u).is_some() {
                        PathTier::PublicRelay
                    } else if primary_relays.iter().any(|r| crate::select::same_relay(r, u)) {
                        PathTier::OwnRelayPrimary
                    } else {
                        PathTier::OwnRelay
                    }
                }
                _ => PathTier::Direct,
            };
            let stats = p.stats();
            PathCandidate {
                id: path_id_u32(p.id()),
                tier,
                alive: true,
                verified: p.is_selected() || stats.cwnd > 0,
                rtt: stats.rtt,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(id: u32, tier: PathTier, alive: bool, verified: bool, rtt_ms: u64) -> PathCandidate {
        PathCandidate {
            id,
            tier,
            alive,
            verified,
            rtt: Duration::from_millis(rtt_ms),
        }
    }

    fn snap(epoch: u32, rx_bps: u64, span_ms: u64, control_ok: bool) -> DeliverySnapshot {
        let rx_bytes = (rx_bps as u128 * span_ms as u128 / 8_000) as u64;
        DeliverySnapshot {
            path_epoch: epoch,
            offered_bytes: rx_bytes,
            rx_bytes,
            valid_frames: 10,
            offered_frames: 10,
            span: Duration::from_millis(span_ms),
            control_ok,
        }
    }

    #[test]
    fn dead_active_path_fails_over_immediately_and_never_closes_last_path() {
        let t0 = Instant::now();
        let mut r = PathReferee::new(1);
        let demand = ActiveDemand { demanded_bps: 2_000_000, active: false };

        let only_dead = [cand(1, PathTier::Direct, false, true, 10)];
        assert_eq!(r.tick(t0, &only_dead, demand), RefereeDecision::Keep);
        assert_eq!(r.active_path(), 1);
        assert_eq!(r.active_epoch(), 0);

        let with_backup = [
            cand(1, PathTier::Direct, false, true, 10),
            cand(2, PathTier::OwnRelay, true, true, 40),
        ];
        match r.tick(t0, &with_backup, demand) {
            RefereeDecision::Failover { epoch, path_id, .. } => {
                assert_eq!(epoch, 1);
                assert_eq!(path_id, 2);
            }
            other => panic!("expected Failover, got {other:?}"),
        }
        // Failover stays pending until the host ACKs it; NACK keeps active_path unchanged.
        assert_eq!(r.active_path(), 1);
        assert_eq!(r.active_epoch(), 0);
        r.on_nomination_ack(t0 + Duration::from_millis(50), 1, false);
        assert_eq!(r.active_path(), 1);

        // A rejected sole route remains eligible after the short cooldown, not on every tick.
        assert_eq!(r.tick(t0 + Duration::from_millis(100), &with_backup, demand), RefereeDecision::Keep);
        let retry_at = t0 + Duration::from_millis(50) + ACK_TIMEOUT;
        match r.tick(retry_at, &with_backup, demand) {
            RefereeDecision::Failover { epoch, path_id, .. } => {
                assert_eq!(epoch, 2);
                assert_eq!(path_id, 2);
            }
            other => panic!("expected retry Failover, got {other:?}"),
        }
        r.on_nomination_ack(retry_at + Duration::from_millis(50), 2, true);
        assert_eq!(r.active_path(), 2);
        assert_eq!(r.active_epoch(), 2);
    }

    #[test]
    fn idle_no_demand_or_lower_rtt_alone_never_switches() {
        let t0 = Instant::now();
        let mut r = PathReferee::new(1);
        let cands = [
            cand(1, PathTier::Direct, true, true, 80),
            cand(2, PathTier::PhysicalOnLink, true, true, 2),
        ];
        let idle = ActiveDemand { demanded_bps: 2_000_000, active: false };

        assert_eq!(r.tick(t0, &cands, idle), RefereeDecision::Keep);
        assert_eq!(r.tick(t0 + Duration::from_secs(60), &cands, idle), RefereeDecision::Keep);
        assert_eq!(r.active_path(), 1);
    }

    #[test]
    fn trial_starts_timing_only_after_ack_and_media_progress() {
        let t0 = Instant::now();
        let mut r = PathReferee::new(1);
        let demand = ActiveDemand { demanded_bps: 2_000_000, active: true };
        let cands = [
            cand(1, PathTier::Direct, true, true, 40),
            cand(2, PathTier::Direct, true, true, 20),
        ];

        r.update_demand(demand);
        assert_eq!(r.on_delivery(t0, snap(0, 500_000, 1000, true)), RefereeDecision::Keep);
        let trial_epoch = match r.tick(t0, &cands, demand) {
            RefereeDecision::StartTrial { epoch, path_id, .. } => {
                assert_eq!(path_id, 2);
                epoch
            }
            other => panic!("expected StartTrial, got {other:?}"),
        };

        let t1 = t0 + Duration::from_millis(200);
        assert_eq!(r.on_delivery(t1, snap(trial_epoch, 2_000_000, 500, true)), RefereeDecision::Keep);
        assert_eq!(r.on_nomination_ack(t1, trial_epoch, true), RefereeDecision::Keep);

        let t2 = t1 + Duration::from_millis(500);
        assert_eq!(r.tick(t2, &cands, demand), RefereeDecision::Keep);

        assert_eq!(r.on_delivery(t2, snap(trial_epoch, 2_000_000, 500, true)), RefereeDecision::Keep);
        assert_eq!(
            r.tick(t2 + Duration::from_millis(1000), &cands, demand),
            RefereeDecision::Keep
        );
        match r.tick(t2 + Duration::from_millis(1500), &cands, demand) {
            RefereeDecision::CommitTrial { epoch, path_id, .. } => {
                assert_eq!(epoch, trial_epoch);
                assert_eq!(path_id, 2);
            }
            other => panic!("expected CommitTrial, got {other:?}"),
        }
    }

    #[test]
    fn commit_on_clear_load_improvement_when_both_undersupplied() {
        let t0 = Instant::now();
        let mut r = PathReferee::new(1);
        let demand = ActiveDemand { demanded_bps: 4_000_000, active: true };
        let cands = [
            cand(1, PathTier::Direct, true, true, 20),
            cand(2, PathTier::OwnRelay, true, true, 40),
        ];

        r.update_demand(demand);
        assert_eq!(r.on_delivery(t0, snap(0, 1_000_000, 1000, true)), RefereeDecision::Keep);
        let trial_epoch = match r.tick(t0, &cands, demand) {
            RefereeDecision::StartTrial { epoch, path_id, .. } => {
                assert_eq!(path_id, 2);
                epoch
            }
            other => panic!("expected StartTrial, got {other:?}"),
        };
        assert_eq!(r.on_nomination_ack(t0, trial_epoch, true), RefereeDecision::Keep);
        assert_eq!(r.on_delivery(t0, snap(trial_epoch, 1_600_000, 1000, true)), RefereeDecision::Keep);
        match r.tick(t0 + Duration::from_millis(1500), &cands, demand) {
            RefereeDecision::CommitTrial { epoch, path_id, reason } => {
                assert_eq!(epoch, trial_epoch);
                assert_eq!(path_id, 2);
                assert_eq!(reason, "trial_clear_improvement");
            }
            other => panic!("expected CommitTrial, got {other:?}"),
        }
    }

    #[test]
    fn rollback_records_exponential_backoff_and_resets_on_candidate_change() {
        let t0 = Instant::now();
        let mut r = PathReferee::new(1);
        let demand = ActiveDemand { demanded_bps: 2_000_000, active: true };
        let cands = [
            cand(1, PathTier::Direct, true, true, 20),
            cand(2, PathTier::Direct, true, true, 20),
        ];

        r.update_demand(demand);
        assert_eq!(r.on_delivery(t0, snap(0, 800_000, 1000, true)), RefereeDecision::Keep);
        let e1 = match r.tick(t0, &cands, demand) {
            RefereeDecision::StartTrial { epoch, .. } => epoch,
            other => panic!("expected StartTrial, got {other:?}"),
        };
        assert!(matches!(
            r.on_nomination_ack(t0, e1, false),
            RefereeDecision::RollbackTrial { path_id: 1, .. }
        ));
        assert_eq!(r.tick(t0 + Duration::from_secs(4), &cands, demand), RefereeDecision::Keep);

        let t1 = t0 + Duration::from_secs(5);
        let e2 = match r.tick(t1, &cands, demand) {
            RefereeDecision::StartTrial { epoch, .. } => epoch,
            other => panic!("expected StartTrial, got {other:?}"),
        };
        assert!(matches!(
            r.on_nomination_ack(t1, e2, false),
            RefereeDecision::RollbackTrial { path_id: 1, .. }
        ));
        assert_eq!(r.tick(t1 + Duration::from_secs(9), &cands, demand), RefereeDecision::Keep);

        let expanded = [
            cand(1, PathTier::Direct, true, true, 20),
            cand(2, PathTier::Direct, true, true, 20),
            cand(3, PathTier::OwnRelay, true, true, 40),
        ];
        assert!(matches!(
            r.tick(t1 + Duration::from_secs(9), &expanded, demand),
            RefereeDecision::StartTrial { path_id: 2, .. }
        ));
    }

    #[test]
    fn lower_cost_tier_only_commits_when_it_also_satisfies_demand() {
        let t0 = Instant::now();
        let mut r = PathReferee::new(1);
        let demand = ActiveDemand { demanded_bps: 2_000_000, active: true };
        let cands = [
            cand(1, PathTier::OwnRelay, true, true, 30),
            cand(2, PathTier::Direct, true, true, 30),
        ];

        r.update_demand(demand);
        assert_eq!(r.on_delivery(t0, snap(0, 2_000_000, 1000, true)), RefereeDecision::Keep);
        let e1 = match r.tick(t0, &cands, demand) {
            RefereeDecision::StartTrial { epoch, path_id, .. } => {
                assert_eq!(path_id, 2);
                epoch
            }
            other => panic!("expected StartTrial, got {other:?}"),
        };
        assert_eq!(r.on_nomination_ack(t0, e1, true), RefereeDecision::Keep);
        assert_eq!(r.on_delivery(t0, snap(e1, 1_000_000, 1000, true)), RefereeDecision::Keep);
        assert!(matches!(
            r.tick(t0 + Duration::from_millis(1500), &cands, demand),
            RefereeDecision::RollbackTrial { path_id: 1, .. }
        ));

        let t1 = t0 + Duration::from_secs(7);
        let e2 = match r.tick(t1, &cands, demand) {
            RefereeDecision::StartTrial { epoch, path_id, .. } => {
                assert_eq!(path_id, 2);
                epoch
            }
            other => panic!("expected StartTrial, got {other:?}"),
        };
        assert_eq!(r.on_nomination_ack(t1, e2, true), RefereeDecision::Keep);
        assert_eq!(r.on_delivery(t1, snap(e2, 2_000_000, 1000, true)), RefereeDecision::Keep);
        match r.tick(t1 + Duration::from_millis(1500), &cands, demand) {
            RefereeDecision::CommitTrial { epoch, path_id, reason } => {
                assert_eq!(epoch, e2);
                assert_eq!(path_id, 2);
                assert_eq!(reason, "trial_lower_cost_satisfies");
            }
            other => panic!("expected CommitTrial, got {other:?}"),
        }
    }

    #[test]
    fn label_symmetry_produces_symmetric_decisions() {
        fn run(active_id: u32, other_id: u32, trial_bps: u64) -> RefereeDecision {
            let t0 = Instant::now();
            let mut r = PathReferee::new(active_id);
            let demand = ActiveDemand { demanded_bps: 3_000_000, active: true };
            let cands = [
                cand(active_id, PathTier::Direct, true, true, 25),
                cand(other_id, PathTier::Direct, true, true, 25),
            ];
            r.update_demand(demand);
            let _ = r.on_delivery(t0, snap(0, 1_000_000, 1000, true));
            let epoch = match r.tick(t0, &cands, demand) {
                RefereeDecision::StartTrial { epoch, path_id, .. } => {
                    assert_eq!(path_id, other_id);
                    epoch
                }
                other => panic!("expected StartTrial, got {other:?}"),
            };
            let _ = r.on_nomination_ack(t0, epoch, true);
            let _ = r.on_delivery(t0, snap(epoch, trial_bps, 1000, true));
            r.tick(t0 + Duration::from_millis(1500), &cands, demand)
        }

        assert_eq!(
            run(1, 2, 2_000_000),
            RefereeDecision::CommitTrial { epoch: 1, path_id: 2, reason: "trial_clear_improvement" }
        );
        assert_eq!(
            run(2, 1, 2_000_000),
            RefereeDecision::CommitTrial { epoch: 1, path_id: 1, reason: "trial_clear_improvement" }
        );

        assert_eq!(
            run(1, 2, 1_050_000),
            RefereeDecision::RollbackTrial { epoch: 2, path_id: 1, reason: "trial_not_better" }
        );
        assert_eq!(
            run(2, 1, 1_050_000),
            RefereeDecision::RollbackTrial { epoch: 2, path_id: 2, reason: "trial_not_better" }
        );
    }

    #[test]
    fn sliding_window_detects_degradation_after_sustained_good_delivery() {
        let t0 = Instant::now();
        let mut r = PathReferee::new(1);
        let demand = ActiveDemand { demanded_bps: 2_000_000, active: true };
        let cands = [
            cand(1, PathTier::Direct, true, true, 20),
            cand(2, PathTier::OwnRelay, true, true, 40),
        ];

        // Sustained good delivery well beyond the 3s window.
        r.update_demand(demand);
        for i in 0..10u64 {
            let t = t0 + Duration::from_secs(i);
            assert_eq!(r.on_delivery(t, snap(0, 2_000_000, 1000, true)), RefereeDecision::Keep);
            assert_eq!(r.tick(t, &cands, demand), RefereeDecision::Keep);
        }

        // Subsequent degradation must push out old good samples and trigger a trial.
        for i in 10..13u64 {
            let t = t0 + Duration::from_secs(i);
            assert_eq!(r.on_delivery(t, snap(0, 500_000, 1000, true)), RefereeDecision::Keep);
        }
        match r.tick(t0 + Duration::from_secs(13), &cands, demand) {
            RefereeDecision::StartTrial { path_id: 2, reason: "active_undersupplied", .. } => {}
            other => panic!("expected StartTrial for active_undersupplied, got {other:?}"),
        }
    }

    #[test]
    fn idle_pause_during_trial_does_not_trigger_no_media_or_premature_eval() {
        let t0 = Instant::now();
        let mut r = PathReferee::new(1);
        let active = ActiveDemand { demanded_bps: 2_000_000, active: true };
        let idle = ActiveDemand { demanded_bps: 2_000_000, active: false };
        let cands = [
            cand(1, PathTier::Direct, true, true, 40),
            cand(2, PathTier::Direct, true, true, 20),
        ];

        // Verify idle pause during media-start wait does not trigger trial_no_media.
        r.update_demand(active);
        assert_eq!(r.on_delivery(t0, snap(0, 500_000, 1000, true)), RefereeDecision::Keep);
        let e1 = match r.tick(t0, &cands, active) {
            RefereeDecision::StartTrial { epoch, path_id: 2, .. } => epoch,
            other => panic!("expected StartTrial, got {other:?}"),
        };
        assert_eq!(r.on_nomination_ack(t0, e1, true), RefereeDecision::Keep);
        let t1 = t0 + Duration::from_millis(500);
        assert_eq!(r.tick(t1, &cands, idle), RefereeDecision::Keep);
        let t2 = t1 + Duration::from_secs(10);
        assert_eq!(r.tick(t2, &cands, active), RefereeDecision::Keep);
        let t3 = t2 + Duration::from_millis(699);
        assert_eq!(r.tick(t3, &cands, active), RefereeDecision::Keep);

        // Start media and verify idle pause does not trigger premature evaluation.
        assert_eq!(r.on_delivery(t3, snap(e1, 2_000_000, 500, true)), RefereeDecision::Keep);
        let t4 = t3 + Duration::from_millis(500);
        assert_eq!(r.tick(t4, &cands, idle), RefereeDecision::Keep);
        let t5 = t4 + Duration::from_secs(10);
        assert_eq!(r.tick(t5, &cands, active), RefereeDecision::Keep);
        assert_eq!(r.tick(t5 + Duration::from_millis(999), &cands, active), RefereeDecision::Keep);
        match r.tick(t5 + Duration::from_millis(1000), &cands, active) {
            RefereeDecision::CommitTrial { epoch, path_id: 2, reason: "trial_meets_demand" } => {
                assert_eq!(epoch, e1);
            }
            other => panic!("expected CommitTrial, got {other:?}"),
        }
    }

    #[test]
    fn commit_from_degraded_path_puts_replaced_path_in_backoff() {
        let t0 = Instant::now();
        let mut r = PathReferee::new(0);
        let demand = ActiveDemand { demanded_bps: 10_000_000, active: true };
        let cands = [
            cand(0, PathTier::PhysicalOnLink, true, true, 10),
            cand(2, PathTier::OwnRelayPrimary, true, true, 10),
        ];

        r.update_demand(demand);
        assert_eq!(r.on_delivery(t0, snap(0, 1_000_000, 1000, true)), RefereeDecision::Keep);
        let e1 = match r.tick(t0, &cands, demand) {
            RefereeDecision::StartTrial { epoch, path_id: 2, .. } => epoch,
            other => panic!("expected StartTrial for relay, got {other:?}"),
        };
        assert_eq!(r.on_nomination_ack(t0, e1, true), RefereeDecision::Keep);
        assert_eq!(r.on_delivery(t0, snap(e1, 10_000_000, 1000, true)), RefereeDecision::Keep);
        assert_eq!(
            r.tick(t0 + Duration::from_millis(1500), &cands, demand),
            RefereeDecision::CommitTrial {
                epoch: e1,
                path_id: 2,
                reason: "trial_meets_demand",
            }
        );

        // Even though path 0 is lower cost, it was just replaced for undersupply and must wait out backoff.
        assert_eq!(
            r.tick(t0 + Duration::from_millis(1600), &cands, demand),
            RefereeDecision::Keep
        );
        assert_eq!(
            r.tick(t0 + Duration::from_millis(6400), &cands, demand),
            RefereeDecision::Keep
        );
        assert!(matches!(
            r.tick(t0 + Duration::from_millis(6500), &cands, demand),
            RefereeDecision::StartTrial { path_id: 0, reason: "lower_cost_tier", .. }
        ));
    }

    #[test]
    fn effective_demanded_bps_distinguishes_app_limited_from_congested() {
        let cap = 20_000_000;
        // Still screen -> no active demand.
        assert_eq!(effective_demanded_bps(0, 20_000, 0, cap), 0);
        // Healthy app-limited scene (6.6 Mbps on a 16.5 Mbps ceiling) -> 75% headroom floor.
        assert_eq!(effective_demanded_bps(6_600, 16_500, 0, cap), 4_950_000);
        // Healthy LAN near max ceiling (17.5 Mbps on 20 Mbps ceiling) -> 75% headroom floor.
        assert_eq!(effective_demanded_bps(17_500, 20_000, 0, cap), 13_125_000);
        // Skipping frames on throttled path -> demands full stream cap, not collapsed rate.
        assert_eq!(effective_demanded_bps(800, 800, 400, cap), cap);
        // Squeezed rate ceiling without skips (encoder hitting 0.2 Mbps cap) -> demands full cap.
        assert_eq!(effective_demanded_bps(800, 200, 0, cap), cap);
    }

    #[test]
    fn rollback_under_stale_trial_demand_preserves_failed_path_backoff() {
        let t0 = Instant::now();
        let mut r = PathReferee::new(2);
        let healthy = ActiveDemand { demanded_bps: 7_500_000, active: true };
        let trial_congested = ActiveDemand { demanded_bps: 20_000_000, active: true };
        let cands = [
            cand(0, PathTier::PhysicalOnLink, true, true, 10),
            cand(2, PathTier::OwnRelayPrimary, true, true, 10),
        ];

        r.update_demand(healthy);
        assert_eq!(r.on_delivery(t0, snap(0, 10_000_000, 1000, true)), RefereeDecision::Keep);
        let e1 = match r.tick(t0, &cands, healthy) {
            RefereeDecision::StartTrial { epoch, path_id: 0, reason: "lower_cost_tier" } => epoch,
            other => panic!("expected lower_cost_tier trial, got {other:?}"),
        };
        assert_eq!(r.on_nomination_ack(t0, e1, true), RefereeDecision::Keep);
        assert_eq!(r.on_delivery(t0, snap(e1, 800_000, 1000, true)), RefereeDecision::Keep);
        assert!(matches!(
            r.tick(t0 + Duration::from_millis(1500), &cands, trial_congested),
            RefereeDecision::RollbackTrial { path_id: 2, reason: "trial_not_better", .. }
        ));
        // Next tick still sees stale trial demand briefly: must NOT clear path 0's backoff.
        assert_eq!(
            r.tick(t0 + Duration::from_millis(1750), &cands, trial_congested),
            RefereeDecision::Keep
        );
        // Once healthy demand resumes, path 0 must still respect its 5s backoff.
        assert_eq!(
            r.tick(t0 + Duration::from_millis(2000), &cands, healthy),
            RefereeDecision::Keep
        );
    }

    #[test]
    fn rejected_or_timed_out_nomination_tries_the_other_candidate_and_ignores_late_ack() {
        let t = Instant::now();
        let idle = ActiveDemand { demanded_bps: 0, active: false };
        for active_live in [true, false] {
            for nack in [true, false] {
                let mut r = PathReferee::new(0);
                let c = [
                    cand(0, PathTier::PublicRelay, active_live, true, 50),
                    cand(1, PathTier::Direct, true, true, 1),
                    cand(2, PathTier::Direct, true, true, 15),
                ];
                assert!(matches!(r.tick(t, &c, idle), RefereeDecision::Failover { epoch: 1, path_id: 1, .. }));
                let at = if nack {
                    r.on_nomination_ack(t, 1, false);
                    t
                } else { t + ACK_TIMEOUT };
                assert!(matches!(r.tick(at, &c, idle), RefereeDecision::Failover { epoch: 2, path_id: 2, .. }));
                r.on_nomination_ack(at, 1, true);
                assert_eq!(r.active_path(), 0);
                r.on_nomination_ack(at, 2, true);
                assert_eq!(r.active_path(), 2);
            }
        }
    }

    #[test]
    fn sole_failover_candidate_retries_on_a_bounded_deadline_not_on_every_tick() {
        let mut at = Instant::now();
        let idle = ActiveDemand { demanded_bps: 0, active: false };
        let mut r = PathReferee::new(0);
        let c = [cand(1, PathTier::Direct, true, true, 5)];
        for (idx, scale) in [1, 2, 4, 4, 4].into_iter().enumerate() {
            let epoch = idx as u32 + 1;
            assert!(matches!(r.tick(at, &c, idle), RefereeDecision::Failover { epoch: e, path_id: 1, .. } if e == epoch));
            r.on_nomination_ack(at, epoch, false);
            at += ACK_TIMEOUT * scale;
            assert_eq!(r.tick(at - Duration::from_millis(1), &c, idle), RefereeDecision::Keep);
            assert_eq!(r.active_path(), 0);
        }
    }

    #[test]
    fn paused_on_public_relay_still_promotes_to_verified_direct_path() {
        let t0 = Instant::now();
        let mut r = PathReferee::new(0);
        let paused = ActiveDemand { demanded_bps: 0, active: false };
        let cands = [
            cand(0, PathTier::PublicRelay, true, true, 60),
            cand(1, PathTier::Direct, true, true, 15),
        ];

        assert_eq!(
            r.tick(t0, &cands, paused),
            RefereeDecision::Failover {
                epoch: 1,
                path_id: 1,
                reason: "leave_public_relay",
            }
        );
        assert_eq!(r.active_path(), 0);
        r.on_nomination_ack(t0 + Duration::from_millis(20), 1, true);
        assert_eq!(r.active_path(), 1);
    }
}
