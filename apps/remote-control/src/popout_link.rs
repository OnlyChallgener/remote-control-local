//! Private parent → child continuation, carried only by the child's inherited stdin.
//! Local hints choose what to ask for. Authentication and output validation stay on the host.
use std::{io::{BufRead, Read, Write}, process::ChildStdin, sync::{Arc, LazyLock, Mutex, Weak, mpsc}};
use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Mode {
    #[default] Waiting,
    Ordinary,
    Private(String),
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Scope {
    pub mode: Mode,
    pub targets: Vec<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Update { revision: u64, scope: Scope }
const MAX_RECORD: usize = 64 * 1024;

type PipeTx = mpsc::Sender<Option<Update>>;
#[derive(Default)]
struct Parent { last: Update, pipes: Vec<Weak<PipeTx>>, closed: bool }

/// Latest scope and subscriptions for one outbound viewer.
#[derive(Default)]
pub(crate) struct ParentHub(Mutex<Parent>);
static CHILD: LazyLock<Mutex<Option<Update>>> = LazyLock::new(Default::default);
static CHILD_ENDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(crate) fn ended() -> bool { CHILD_ENDED.load(std::sync::atomic::Ordering::Acquire) }

// Keep the pipe alive exactly as long as the tracked child. The UI never writes/block-waits on a pipe.
pub(crate) struct Pipe(#[allow(dead_code)] Arc<PipeTx>);

impl ParentHub {
    pub(crate) fn writer(&self, mut stdin: ChildStdin) -> Result<Pipe> {
        let (tx, rx) = mpsc::channel();
        let pipe = self.attach(tx)?;
        std::thread::Builder::new().name("popout-state-writer".into()).spawn(crate::session_log::log_worker(move || {
            while let Ok(Some(update)) = rx.recv() {
                let Ok(record) = serde_json::to_vec(&update) else { break };
                if record.len() >= MAX_RECORD || stdin.write_all(&record).and_then(|()| stdin.write_all(b"\n")).is_err() { break; }
            }
        }))?;
        Ok(pipe)
    }

    fn attach(&self, tx: PipeTx) -> Result<Pipe> {
        let mut p = self.0.lock().unwrap();
        anyhow::ensure!(!p.closed, "popout parent closed");
        let tx = Arc::new(tx);
        tx.send(Some(p.last.clone())).map_err(|_| anyhow::anyhow!("popout receiver closed"))?;
        p.pipes.push(Arc::downgrade(&tx));
        Ok(Pipe(tx))
    }

    pub(crate) fn publish(&self, scope: Scope, confirmation: bool) {
        let mut p = self.0.lock().unwrap();
        if p.closed || (!confirmation && p.last.scope == scope) { return; }
        p.last.revision += 1;
        p.last.scope = scope;
        let Parent { last, pipes, .. } = &mut *p;
        pipes.retain(|w| w.upgrade().is_some_and(|tx| tx.send(Some(last.clone())).is_ok()));
    }

    /// Withdraw scope while leaving children attached.
    pub(crate) fn clear(&self) { self.publish(Scope::default(), false); }

    /// Terminal: end child stdin even if the window tracker still owns its Pipe.
    pub(crate) fn close(&self) {
        let mut p = self.0.lock().unwrap();
        p.closed = true;
        p.last = Update::default();
        for tx in p.pipes.drain(..).filter_map(|w| w.upgrade()) {
            let _ = tx.send(None); // A disconnected child is already closed.
        }
    }
}

impl Drop for ParentHub {
    fn drop(&mut self) { self.close(); }
}


pub(crate) fn start_reader() -> Result<()> {
    std::thread::Builder::new().name("popout-state-reader".into()).spawn(crate::session_log::log_worker(|| {
        let mut input = std::io::stdin().lock();
        let mut record = Vec::new();
        loop {
            record.clear();
            if !matches!(input.by_ref().take(MAX_RECORD as u64).read_until(b'\n', &mut record), Ok(n) if n > 0 && n < MAX_RECORD && record.last() == Some(&b'\n')) { break; }
            let Ok(update) = serde_json::from_slice::<Update>(&record) else { break };
            if matches!(&update.scope.mode, Mode::Private(g) if g.parse::<iroh::EndpointId>().is_err()) { break; }
            let mut latest = CHILD.lock().unwrap();
            if latest.as_ref().is_some_and(|p| p.revision >= update.revision) { continue; }
            *latest = Some(update);
        }
        // Never interpret a broken parent pipe as permission to use an ordinary session.
        *CHILD.lock().unwrap() = None;
        CHILD_ENDED.store(true, std::sync::atomic::Ordering::Release);
    }))?;
    Ok(())
}

pub(crate) fn revision() -> u64 { CHILD.lock().unwrap().as_ref().map_or(0, |u| u.revision) }

fn next_for(u: &Update, after: u64, target: &str) -> Option<(u64, Option<String>)> {
    if u.revision <= after || target.is_empty() || !u.scope.targets.iter().any(|id| id == target) { return None }
    match &u.scope.mode {
        Mode::Waiting => None,
        Mode::Ordinary => Some((u.revision, None)),
        Mode::Private(g) => Some((u.revision, Some(g.clone()))),
    }
}
pub(crate) fn next(after: u64, target: &str) -> Option<(u64, Option<String>)> {
    CHILD.lock().unwrap().as_ref().and_then(|u| next_for(u, after, target))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn subscribe(hub: &ParentHub) -> (Pipe, mpsc::Receiver<Option<Update>>) {
        let (tx, rx) = mpsc::channel();
        (hub.attach(tx).unwrap(), rx)
    }

    fn single(id: &str) -> Scope { Scope { mode: Mode::Ordinary, targets: vec![id.into()] } }

    #[test]
    fn parent_scopes_never_cross_sessions_including_late_subscribers() {
        let a = ParentHub::default();
        let b = ParentHub::default();
        let (_ap, ar) = subscribe(&a);
        assert_eq!(ar.try_recv().unwrap().unwrap().revision, 0);
        a.publish(single("A"), false);
        b.publish(single("B"), false);
        assert!(ar.try_recv().unwrap().unwrap().scope == single("A"));
        assert!(matches!(ar.try_recv(), Err(mpsc::TryRecvError::Empty)));
        let (_late_a, la) = subscribe(&a);
        let (_late_b, lb) = subscribe(&b);
        assert!(la.try_recv().unwrap().unwrap().scope == single("A"));
        assert!(lb.try_recv().unwrap().unwrap().scope == single("B"));
        b.clear();
        let cleared = lb.try_recv().unwrap().unwrap();
        assert!(cleared.scope == Scope::default());
        assert_eq!(cleared.revision, 2);
        b.close();
        assert!(lb.try_recv().unwrap().is_none());
        assert!(b.attach(mpsc::channel().0).is_err());
        a.publish(single("A"), true);
        for rx in [ar, la] {
            let update = rx.try_recv().unwrap().unwrap();
            assert!(update.scope == single("A"));
            assert_eq!(update.revision, 2);
        }
    }

    #[test]
    fn popout_one_child_receives_private_and_ordinary_authorizations_on_the_same_pipe() {
        const NAME: &str = "popout_link::tests::popout_one_child_receives_private_and_ordinary_authorizations_on_the_same_pipe";
        const CHILD_TEST: &str = "RC_TEST_POPOUT_PIPE_CHILD";
        if std::env::var_os(CHILD_TEST).is_some() {
            start_reader().unwrap();
            let mut rev = 0;
            for private in [true, false] {
                let start = std::time::Instant::now();
                let (n, grant) = loop {
                    if let Some(result) = next(rev, "v2") { break result; }
                    assert!(start.elapsed().as_secs() < 8, "scope was not received");
                    std::thread::sleep(std::time::Duration::from_millis(10));
                };
                assert_eq!(grant.is_some(), private);
                println!("POPOUT_ACK:{}", std::process::id());
                std::io::stdout().flush().unwrap();
                rev = n;
            }
            return;
        }
        use std::process::{Command, Stdio};
        let mut child = Command::new(std::env::current_exe().unwrap()).args(["--exact", NAME, "--nocapture"])
            .env(CHILD_TEST, "1").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        let hub = ParentHub::default();
        let pipe = hub.writer(child.stdin.take().unwrap()).unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for l in std::io::BufReader::new(stdout).lines().map_while(std::result::Result::ok) {
                if let Some((_, pid)) = l.split_once("POPOUT_ACK:") { let _ = tx.send(pid.to_owned()); }
            }
        });
        let ticket = iroh::SecretKey::generate().public().to_string();
        for mode in [Mode::Private(ticket), Mode::Ordinary] {
            hub.publish(Scope { mode, targets: vec!["v2".into()] }, true);
            assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap(), child.id().to_string());
        }
        drop(pipe);
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn popout_scope_never_unparks_a_removed_or_unauthorized_target() {
        let u = |revision, mode, ids: &[&str]| Update { revision, scope: Scope {
            mode, targets: ids.iter().map(|x| (*x).into()).collect()
        }};
        let on = u(2, Mode::Private("ticket".into()), &["virt"]);
        assert_eq!(next_for(&on, 1, "virt"), Some((2,Some("ticket".into()))));
        assert_eq!(next_for(&on, 1, "physical"), None);
        assert_eq!(next_for(&on, 2, "virt"), None);
        assert_eq!(next_for(&u(3, Mode::Waiting, &["virt"]), 2, "virt"), None);
        let off = u(4, Mode::Ordinary, &["physical", "virt"]);
        assert_eq!(next_for(&off, 2, "physical"), Some((4,None)));
        assert_eq!(next_for(&off, 2, "removed"), None);
    }
}
