//! packages/engine/test/peers-write-fence.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError, Promise};
use orrery_core::peers::{PeerCaller, PeerService as _, peer_run_scope_id};
use orrery_peers::{WriteGuard, peer_write_fence, with_peer_write_fence};
use orrery_store::MailboxJournal as _;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::support::*;

struct Fenced {
    peers: Rc<Peers>,
    a: PeerCaller,
    b: PeerCaller,
}

impl Fenced {
    async fn new(set: impl FnOnce(&mut orrery_peers::JournalPeerServiceOptions)) -> Self {
        let peers = Rc::new(Peers::with(set));
        let (a, b) = (peers.join("api").await, peers.join("web").await);
        Fenced { peers, a, b }
    }

    async fn send(&self) -> String {
        code(self.peers.try_send(&self.a, &[&self.b], "hi", |_| {}).await)
    }

    async fn messages(&self) -> usize {
        self.peers
            .journal
            .state(&peer_run_scope_id(ROOT))
            .await
            .unwrap()
            .messages
            .len()
    }
}

fn refused() -> orrery_base::Result<()> {
    Err(OrreryError::new(
        ErrorCode::PeerTokenInvalid,
        "the call's authority ended",
    ))
}

/// Refuses while the cell is `false`.
fn while_live(live: &Rc<Cell<bool>>) -> WriteGuard {
    let live = live.clone();
    Rc::new(move || if live.get() { Ok(()) } else { refused() })
}

#[test]
fn refuses_every_write_a_fenced_call_makes_once_its_fence_fails_and_writes_nothing() {
    local(async {
        let t = Fenced::new(|_| {}).await;
        let live = Rc::new(Cell::new(true));
        assert_eq!(with_peer_write_fence(while_live(&live), t.send()).await, "resolved");
        assert_eq!(t.messages().await, 1);
        live.set(false);
        let sent = with_peer_write_fence(while_live(&live), t.send()).await;
        assert_eq!(sent, "PEER_TOKEN_INVALID");
        assert_eq!(t.messages().await, 1);
        // Outside any fence, the same send lands.
        assert_eq!(t.send().await, "resolved");
        assert_eq!(t.messages().await, 2);
    });
}

#[test]
fn holds_beside_the_runs_lease_fence_and_nested_fences_all_hold() {
    local(async {
        let leases = Rc::new(RefCell::new(Vec::new()));
        let t = Fenced::new(|options| {
            let leases = leases.clone();
            options.guard = Some(Rc::new(move |run_id: &str| {
                leases.borrow_mut().push(run_id.to_owned());
                Ok(())
            }));
        })
        .await;
        leases.borrow_mut().clear();
        let free = || Rc::new(|| Ok(())) as WriteGuard;
        let inner = with_peer_write_fence(free(), async {
            with_peer_write_fence(Rc::new(refused), t.send()).await
        });
        assert_eq!(inner.await, "PEER_TOKEN_INVALID");
        assert_eq!(*leases.borrow(), [ROOT]);
        let outer = with_peer_write_fence(Rc::new(refused), async {
            with_peer_write_fence(free(), t.send()).await
        });
        assert_eq!(outer.await, "PEER_TOKEN_INVALID");
        assert_eq!(t.messages().await, 0);
    });
}

#[test]
fn runs_what_a_write_sets_off_for_others_outside_the_writing_calls_fence() {
    local(async {
        let t = Fenced::new(|_| {}).await;
        let live = Rc::new(Cell::new(true));
        let (ended, end) = Promise::with_resolver();
        let fenced = Rc::new(RefCell::new(Vec::new()));
        let (asked, answered) = (Cell::new(false), Rc::new(RefCell::new(None)));
        let off = t.peers.service.on_change({
            let (fenced, answered) = (fenced.clone(), answered.clone());
            let (peers, a, b) = (t.peers.clone(), t.a.clone(), t.b.clone());
            Rc::new(move |_| {
                fenced.borrow_mut().push(peer_write_fence().is_some());
                // Another participant's reply, set off by the change: not the fenced call's own.
                // It lands only after the call's authority ended.
                if !asked.replace(true) {
                    let (peers, a, b, ended) = (peers.clone(), a.clone(), b.clone(), ended.clone());
                    *answered.borrow_mut() = Some(start(async move {
                        let () = ended.await;
                        code(peers.try_send(&b, &[&a], "hi", |_| {}).await)
                    }));
                }
            })
        });
        with_peer_write_fence(while_live(&live), async {
            assert_eq!(t.send().await, "resolved");
            // The call's authority ends right after its own write.
            live.set(false);
            end.resolve(());
        })
        .await;
        let answered = answered.borrow_mut().take().unwrap();
        assert_eq!(answered.await.unwrap(), "resolved");
        off.end();
        assert_eq!(*fenced.borrow(), [false, false]);
        assert_eq!(t.messages().await, 2);
    });
}
