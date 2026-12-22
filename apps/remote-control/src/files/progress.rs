//! Windows local presentation only; no progress fields on the peer wire.
use super::*;
use std::hash::{BuildHasher, RandomState};
use std::{collections::BTreeMap, path::Path, sync::OnceLock, time::Instant};

#[derive(Clone, Default, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct IncomingProgress {
    pub done: u64,
    pub total: u64,
    pub bytes_per_second: u64,
    #[serde(default)] pub active: usize,
    #[serde(default)] pub senders: usize,
}
impl IncomingProgress {
    pub fn add(&mut self, p: &Self) {
        self.done = self.done.saturating_add(p.done);
        self.total = self.total.saturating_add(p.total);
        self.bytes_per_second = self.bytes_per_second.saturating_add(p.bytes_per_second);
        self.active += p.active;
        self.senders += p.senders;
    }
}

#[derive(Default)]
pub(crate) struct Ledger {
    entries: BTreeMap<u64, Entry>,
    // Completed bytes stay in the denominator until the last overlapping job
    // for the same owner ends. A canceled/failed item is never credited.
    carry: BTreeMap<Option<PathBuf>, u64>,
    confirmed: BTreeMap<Option<PathBuf>, u64>,
    identity: RandomState,
    next: u64,
}
struct Entry {
    home: Option<PathBuf>,
    cohort: u64,
    stamp: Instant,
    data: IncomingProgress,
    pull: Option<Connection>,
    local_job: Option<(EndpointId, u128)>,
}
pub(crate) type ActiveIncoming = Arc<Mutex<Ledger>>;

impl Ledger {
    pub(crate) fn snapshot(&self, home: Option<&Path>) -> Option<IncomingProgress> {
        let visible = |owner: &Option<PathBuf>| owner.is_none() || owner.as_deref() == home;
        let mut out = IncomingProgress::default();
        for e in self.entries.values().filter(|e| visible(&e.home)) {
            let mut data = e.data.clone();
            if e.stamp.elapsed() >= Duration::from_secs(2) { data.bytes_per_second = 0; }
            out.add(&data);
        }
        if out.active == 0 { return None; }
        for (owner, bytes) in &self.carry {
            if visible(owner) {
                out.total = out.total.saturating_add(*bytes);
                out.done = out.done.saturating_add(*bytes);
            }
        }
        Some(out)
    }
    pub(crate) fn mark(&self, home: Option<&Path>) -> LedgerMark {
        let visible = |owner: &Option<PathBuf>| owner.is_none() || owner.as_deref() == home;
        let sum = |map: &BTreeMap<Option<PathBuf>, u64>| map.iter().filter(|(o, _)| visible(o)).fold(0u64, |n, (_, v)| n.saturating_add(*v));
        let mut cohorts: Vec<_> = self.entries.values().filter(|e| visible(&e.home)).map(|e| e.cohort).collect();
        cohorts.sort_unstable();
        cohorts.dedup();
        LedgerMark { source: self.identity.hash_one(home), cohorts, confirmed: sum(&self.confirmed), carried: sum(&self.carry) }
    }
    pub(crate) fn active(&self) -> bool { !self.entries.is_empty() }
    pub(crate) fn stop_pulls(&self, peer: Option<EndpointId>) {
        for conn in self.entries.values().filter_map(|e| e.pull.as_ref()) {
            if peer.is_none_or(|p| conn.remote_id() == p) {
                conn.close(crate::net::CLOSE_STOPPED.into(), b"file transfer stopped");
            }
        }
    }
    pub(crate) fn local_jobs(&self) -> Vec<(EndpointId, u128)> {
        self.entries.values().filter_map(|e| e.local_job).collect()
    }
}
pub(crate) fn local_sends() -> &'static ActiveIncoming {
    static BOOK: OnceLock<ActiveIncoming> = OnceLock::new();
    BOOK.get_or_init(Default::default)
}
pub(crate) struct ReceiveSample {
    book: ActiveIncoming,
    key: u64,
    pub(super) last: Instant,
    offset: u64,
    total: u64,
    committed: bool,
}
impl ReceiveSample {
    pub fn new(book: &ActiveIncoming, home: Option<&Path>, offset: u64, total: u64) -> Self {
        let now = Instant::now();
        let mut inner = book.lock().unwrap();
        let key = inner.next;
        inner.next = inner.next.wrapping_add(1);
        let offset = offset.min(total);
        let cohort = inner.entries.values().find(|e| e.home.as_deref() == home).map_or(key, |e| e.cohort);
        inner.entries.insert(key, Entry { cohort, home: home.map(Path::to_owned), stamp: now, pull: None, local_job: None,
            data: IncomingProgress { done: offset, total, active: 1, ..Default::default() } });
        Self { book: book.clone(), key, last: now, offset, total, committed: false }
    }
    pub fn sending(self, local_job: Option<(EndpointId, u128)>) -> Self {
        if let Some(e) = self.book.lock().unwrap().entries.get_mut(&self.key) {
            e.data.senders = 1; e.local_job = local_job;
        }
        self
    }
    pub fn pulling(self, conn: &Connection) -> Self {
        if let Some(e) = self.book.lock().unwrap().entries.get_mut(&self.key) { e.pull = Some(conn.clone()); }
        self
    }
    pub fn done(&self) -> u64 { self.offset }
    pub fn commit(&mut self) { self.committed = true; }
    // Resume positions are not transmitted bytes. Reset the rate baseline on each attempt.
    pub fn resume(&mut self, offset: u64) {
        self.last = Instant::now(); self.offset = offset.min(self.total);
        if let Some(e) = self.book.lock().unwrap().entries.get_mut(&self.key) {
            e.stamp = self.last; e.data.done = self.offset; e.data.bytes_per_second = 0;
        }
    }
    pub fn update(&mut self, done: u64) {
        let done = done.min(self.total);
        let now = Instant::now();
        let elapsed = now.duration_since(self.last);
        if done != self.total && elapsed < Duration::from_millis(250) { return; }
        let rate = if done == self.total || elapsed.is_zero() { 0 } else {
            (done.saturating_sub(self.offset) as f64 / elapsed.as_secs_f64()) as u64
        };
        if let Some(e) = self.book.lock().unwrap().entries.get_mut(&self.key) {
            e.stamp = now; e.data.done = done; e.data.bytes_per_second = rate;
        }
        self.last = now; self.offset = done;
    }
}
impl Drop for ReceiveSample {
    fn drop(&mut self) {
        let mut b = self.book.lock().unwrap();
        if let Some(e) = b.entries.remove(&self.key) {
            if self.committed {
                let c = b.confirmed.entry(e.home.clone()).or_default();
                *c = c.saturating_add(e.data.done);
            }
            if b.entries.values().any(|other| other.home == e.home) {
                if self.committed {
                    let carry = b.carry.entry(e.home).or_default();
                    *carry = carry.saturating_add(e.data.done);
                }
            } else { b.carry.remove(&e.home); }
        }
    }
}

// Cursor over confirmed bytes of one local process + viewer. Cohorts distinguish
// continuous activity from a new transfer observed after missing idle frames.
#[derive(Clone, Default, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct LedgerMark {
    source: u64, cohorts: Vec<u64>, confirmed: u64, carried: u64,
}
#[derive(Default)]
pub(crate) struct CombinedMeter {
    previous: [Option<LedgerMark>; 2],
    baseline: [u64; 2],
}
impl CombinedMeter {
    pub(crate) fn read(&mut self, inputs: [(Option<IncomingProgress>, Option<LedgerMark>); 2]) -> Option<IncomingProgress> {
        let mut out = IncomingProgress::default();
        let mut continuous = false;
        for (i, (_, new)) in inputs.iter().enumerate() {
            if let (Some(old), Some(new)) = (&self.previous[i], new) {
                if old.source == new.source && old.cohorts.iter().any(|id| new.cohorts.contains(id)) { continuous = true; }
            }
        }
        // A failed local IPC poll is not an idle ledger. Don't publish a
        // misleading percentage for only the surviving half of an ongoing
        // batch. Recover on the next genuine snapshot; never freeze a speed.
        let missing_credit = inputs.iter().enumerate().any(|(i, (p, m))|
            p.is_none() && m.is_none() && self.previous[i].as_ref().is_some_and(|old|
                !old.cohorts.is_empty() || old.confirmed > self.baseline[i]));
        if missing_credit && (continuous || inputs.iter().all(|(p, _)| p.is_none())) { return None; }
        for (i, (p, m)) in inputs.into_iter().enumerate() {
            if let Some(mut p) = p {
                if let Some(m) = &m {
                    p.done = p.done.saturating_sub(m.carried);
                    p.total = p.total.saturating_sub(m.carried);
                }
                out.add(&p);
            }
            if let Some(m) = &m {
                if !continuous || self.previous[i].as_ref().is_none_or(|old| old.source != m.source) {
                    self.baseline[i] = m.confirmed.saturating_sub(m.carried);
                }
                let credited = m.confirmed.saturating_sub(self.baseline[i]);
                out.done = out.done.saturating_add(credited);
                out.total = out.total.saturating_add(credited);
            }
            self.previous[i] = m;
        }
        (out.active > 0).then_some(out)
    }
}

/// One pending desktop notice. Keep bounded path detail, but never evict a
/// confirmed file from its count. A mixed batch never has an "open" target.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SavedBatch {
    folders: Vec<(PathBuf, u64)>,
    overflow: u64,
}
impl SavedBatch {
    const DETAIL: usize = 4;
    pub(crate) fn record(&mut self, folder: &Path, count: u64) {
        if count == 0 || !folder.is_absolute() { return; }
        if let Some((_, n)) = self.folders.iter_mut().find(|(p, _)| p == folder) {
            *n = n.saturating_add(count);
        } else if self.folders.len() < Self::DETAIL {
            self.folders.push((folder.to_owned(), count));
        } else {
            self.overflow = self.overflow.saturating_add(count);
        }
    }
    pub(crate) fn merge(&mut self, batch: Self) {
        for (p, n) in batch.folders { self.record(&p, n); }
        self.overflow = self.overflow.saturating_add(batch.overflow);
    }
    pub(crate) fn count(&self) -> u64 {
        self.folders.iter().fold(self.overflow, |n, (_, count)| n.saturating_add(*count))
    }
    pub(crate) fn open_target(&self) -> Option<&Path> {
        match self.folders.as_slice() {
            [(p, _)] if self.overflow == 0 => Some(p),
            _ => None,
        }
    }
    pub(crate) fn locations(&self) -> String {
        if let Some(p) = self.open_target() { return p.display().to_string(); }
        let paths = self.folders.iter().map(|(p, _)| p.display().to_string()).collect::<Vec<_>>().join(" · ");
        format!("{}：{paths}{}", crate::i18n::tr("多个保存位置", "Multiple folders"), if self.overflow > 0 { " …" } else { "" })
    }
    pub(crate) fn legacy_folders(&self) -> Vec<PathBuf> {
        self.folders.iter().flat_map(|(p, n)| std::iter::repeat_n(p.clone(), (*n).min(128) as usize)).take(128).collect()
    }
    pub(crate) fn from_legacy(folders: Vec<PathBuf>) -> Self {
        let mut out = Self::default();
        for folder in folders { out.record(&folder, 1); }
        out
    }
}

#[cfg(test)]
mod batch_edge_tests {
    use super::*;
    type Input = (Option<IncomingProgress>, Option<LedgerMark>);
    fn sample(book: &ActiveIncoming) -> Input {
        let book = book.lock().unwrap();
        (book.snapshot(None), Some(book.mark(None)))
    }
    fn pair(meter: &mut CombinedMeter, a: &ActiveIncoming, b: &ActiveIncoming) -> Option<(u64, u64)> {
        meter.read([sample(a), sample(b)]).map(|p| (p.done, p.total))
    }

    #[test]
    fn combined_retains_commits_in_either_direction_even_between_polls() {
        for first in [0, 1] {
            let books: [ActiveIncoming; 2] = Default::default();
            let mut meter = CombinedMeter::default();
            let other = 1 - first;
            let mut finishes = ReceiveSample::new(&books[first], None, 90, 90);
            let remains = ReceiveSample::new(&books[other], None, 1, 10);
            assert_eq!(pair(&mut meter, &books[0], &books[1]), Some((91,100)));
            finishes.commit(); drop(finishes);
            // A second whole file started and was confirmed before another UI poll.
            let mut skipped = ReceiveSample::new(&books[first], None, 3, 3);
            skipped.commit(); drop(skipped);
            assert_eq!(pair(&mut meter, &books[0], &books[1]), Some((94,103)));
            assert_eq!(pair(&mut meter, &books[0], &books[1]), Some((94,103)));
            drop(remains);
            assert_eq!(pair(&mut meter, &books[0], &books[1]), None);
            let _new = ReceiveSample::new(&books[other], None, 2, 7);
            assert_eq!(pair(&mut meter, &books[0], &books[1]), Some((2,7)));
        }
    }

    #[test]
    fn temporary_ipc_gap_never_reports_survivor_only_and_resumes_true_total() {
        let (a, b): (ActiveIncoming, ActiveIncoming) = Default::default();
        let mut meter = CombinedMeter::default();
        let mut first = ReceiveSample::new(&a, None, 90, 90);
        let _other = ReceiveSample::new(&b, None, 1, 10);
        assert_eq!(pair(&mut meter, &a, &b), Some((91,100)));
        assert!(meter.read([(None, None), sample(&b)]).is_none());
        first.commit(); drop(first);
        assert_eq!(pair(&mut meter, &a, &b), Some((91,100)));
        assert!(meter.read([(None, None), sample(&b)]).is_none());
        assert_eq!(pair(&mut meter, &a, &b), Some((91,100)));
    }

    #[test]
    fn canceled_and_unobserved_idle_or_replaced_sources_do_not_inherit_success() {
        let (a, mut b): (ActiveIncoming, ActiveIncoming) = Default::default();
        let mut meter = CombinedMeter::default();
        let canceled = ReceiveSample::new(&a, None, 90, 90);
        let stays = ReceiveSample::new(&b, None, 1, 10);
        assert_eq!(pair(&mut meter, &a, &b), Some((91,100)));
        drop(canceled);
        assert_eq!(pair(&mut meter, &a, &b), Some((1,10)));
        let mut finished = ReceiveSample::new(&a, None, 20, 20);
        finished.commit(); drop(finished);
        assert_eq!(pair(&mut meter, &a, &b), Some((21,30)));
        drop(stays);
        let _new = ReceiveSample::new(&b, None, 2, 7);
        assert_eq!(pair(&mut meter, &a, &b), Some((2,7))); // no idle frame
        let _left = ReceiveSample::new(&a, None, 1, 3);
        assert_eq!(pair(&mut meter, &a, &b), Some((3,10)));
        b = Default::default();
        let mut historical = ReceiveSample::new(&b, None, 50, 50);
        historical.commit(); drop(historical);
        let _right = ReceiveSample::new(&b, None, 0, 8);
        assert_eq!(pair(&mut meter, &a, &b), Some((1,11)));
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn receipts_keep_burst_counts_across_node_and_tray_without_false_folder() {
        let host = crate::files::Host::default();
        let alice = Path::new(r"C:\users\A");
        let bob = Path::new(r"C:\users\B");
        let ordinary = alice.join("Downloads");
        for _ in 0..310 { host.record_received(Some(alice), &ordinary.join("ok")); }
        for i in 0..200 { host.record_received(Some(bob), &bob.join(format!("dir{i}")).join("ok")); }
        let batch = host.take_received(alice).batch.unwrap();
        assert_eq!(batch.count(), 310);
        assert_eq!(batch.open_target(), Some(ordinary.as_path()));
        assert!(host.take_received(alice).batch.is_none());
        let separate = host.take_received(bob).batch.unwrap();
        assert_eq!(separate.count(), 200);
        assert_eq!(separate.folders.len(), SavedBatch::DETAIL);
        assert!(separate.open_target().is_none());
        // Many polls while a popup is on screen: a single next notice.
        let mut pending = batch;
        for i in 0..90 {
            host.record_received(Some(alice), &alice.join(i.to_string()).join("ok"));
            pending.merge(host.take_received(alice).batch.unwrap());
        }
        assert_eq!(pending.count(), 400);
        assert_eq!(pending.folders.len(), SavedBatch::DETAIL);
        assert!(pending.open_target().is_none());
        assert!(!pending.locations().contains(r"users\B"));
    }
}
