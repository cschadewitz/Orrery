//! The single-writer lease: who may drive a run, and when that may be taken away.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::future::join_all;
use orrery_base::{Clock, ErrorCode, FakeClock, OrreryError, Promise, Resolver, Result, Work, json, system_clock};
use orrery_store::{
    FileLeaseStore, HeldLease, InMemoryLeaseStore, KeepLeaseOptions, Lease, LeaseRequest, LeaseStore, keep_lease,
    lapsed, owns_lease, with_ownership,
};
use orrery_sys::os::hostname;
use pretty_assertions::{assert_eq, assert_ne};
use tokio::time::{Instant, sleep};

use crate::support::{TempDir, assert_code, hold_once, names_in, read, time, typed, under, write};

const RUN: &str = "run:run_1";
/// Beyond any plausible pid table.
const DEAD_PID: i64 = 0x7fff_fff0;

fn req(holder: &str) -> LeaseRequest {
    req_for(holder, RUN, 60_000)
}

fn req_for(holder: &str, resource: &str, ttl_ms: i64) -> LeaseRequest {
    LeaseRequest {
        resource: resource.to_owned(),
        holder: holder.to_owned(),
        ttl_ms: Some(ttl_ms),
        note: None,
    }
}

mod keeping {
    use pretty_assertions::assert_eq;

    use super::*;

    /// The time that Tokio's stopped clock shows.
    struct TimerClock(Instant);

    impl Clock for TimerClock {
        fn now(&self) -> i64 {
            1_767_225_600_000 + self.0.elapsed().as_millis() as i64
        }
    }

    /// `vi.advanceTimersByTimeAsync(ms)`
    async fn advance(ms: u64) {
        sleep(Duration::from_millis(ms)).await;
        orrery_testkit::settle().await;
    }

    enum Renewal {
        /// It ends, with nothing, when the test says so.
        Hangs(Promise<()>),
        Fails,
    }

    /// A store in memory whose renewals the test decides.
    struct Renewals {
        store: InMemoryLeaseStore,
        renewal: Renewal,
        renewed: Cell<usize>,
        released: Cell<usize>,
    }

    fn renewals(renewal: Renewal) -> Rc<Renewals> {
        Rc::new(Renewals {
            store: InMemoryLeaseStore::new(Rc::new(TimerClock(Instant::now()))),
            renewal,
            renewed: Cell::new(0),
            released: Cell::new(0),
        })
    }

    #[async_trait(?Send)]
    impl LeaseStore for Renewals {
        fn clock(&self) -> Option<Rc<dyn Clock>> {
            self.store.clock()
        }
        async fn with_ownership(&self, lease: &Lease, write: Work<'_>) -> Result<()> {
            self.store.with_ownership(lease, write).await
        }
        async fn acquire(&self, request: LeaseRequest) -> Result<Lease> {
            self.store.acquire(request).await
        }
        async fn renew(&self, _: &Lease) -> Result<Option<Lease>> {
            self.renewed.set(self.renewed.get() + 1);
            match &self.renewal {
                Renewal::Hangs(until) => until.clone().await,
                Renewal::Fails => return Err(OrreryError::plain("I/O unavailable")),
            }
            Ok(None)
        }
        async fn release(&self, lease: &Lease) -> Result<()> {
            self.released.set(self.released.get() + 1);
            self.store.release(lease).await
        }
        async fn get(&self, resource: &str) -> Result<Option<Lease>> {
            self.store.get(resource).await
        }
        async fn list(&self) -> Result<Vec<Lease>> {
            self.store.list().await
        }
        async fn force_release(&self, resource: &str) -> Result<Option<Lease>> {
            self.store.force_release(resource).await
        }
    }

    fn every(ms: i64) -> KeepLeaseOptions {
        KeepLeaseOptions {
            renew_ms: Some(ms),
            ..KeepLeaseOptions::default()
        }
    }

    fn counting_losses(ms: i64) -> (KeepLeaseOptions, Rc<Cell<usize>>) {
        let lost = Rc::new(Cell::new(0));
        let counted = lost.clone();
        let options = KeepLeaseOptions {
            on_lost: Some(Rc::new(move || counted.set(counted.get() + 1))),
            ..every(ms)
        };
        (options, lost)
    }

    #[tokio::test(flavor = "local", start_paused = true)]
    async fn release_before_expiry_stops_waiting_at_the_last_confirmed_ttl_when_renewal_never_settles() {
        let (until, end) = Promise::with_resolver();
        let store = renewals(Renewal::Hangs(until));
        let lease = store.acquire(req_for("a", "run:shutdown", 20)).await.unwrap();
        let held = keep_lease(store.clone(), lease.clone(), every(5));
        advance(5).await;
        assert_eq!(store.renewed.get(), 1);
        let releasing = held.clone();
        let shutdown = tokio::task::spawn_local(async move { releasing.release().await });
        advance(14).await;
        assert!(!shutdown.is_finished());
        advance(1).await;
        shutdown.await.unwrap().unwrap();
        assert!(!held.held());
        assert_eq!(store.released.get(), 0);
        assert_eq!(store.get("run:shutdown").await.unwrap(), Some(lease));
        let successor = store.acquire(req_for("b", "run:shutdown", 60_000)).await.unwrap();
        assert!(!held.renewal_settled().is_settled());
        end.resolve(());
        held.renewal_settled().await;
        advance(1).await;
        held.release().await.unwrap();
        assert_eq!(store.released.get(), 0);
        // Nothing renews any more.
        advance(1_000).await;
        assert_eq!(store.renewed.get(), 1);
        assert_eq!(store.get("run:shutdown").await.unwrap(), Some(successor));
    }

    #[tokio::test(flavor = "local", start_paused = true)]
    async fn expiry_stops_local_ownership_once_even_when_renewals_reject_or_never_settle() {
        for hangs in [false, true] {
            let (until, end) = Promise::with_resolver();
            let store = renewals(if hangs { Renewal::Hangs(until) } else { Renewal::Fails });
            let lease = store.acquire(req_for("a", "run:ttl", 20)).await.unwrap();
            let (options, lost) = counting_losses(5);
            let held = keep_lease(store.clone(), lease, options);
            advance(21).await;
            assert!(!held.held());
            assert_eq!(lost.get(), 1);
            advance(100).await;
            assert_eq!(lost.get(), 1);
            let successor = store.acquire(req_for("b", "run:ttl", 60_000)).await.unwrap();
            end.resolve(());
            held.release().await.unwrap();
            assert_eq!(store.get("run:ttl").await.unwrap(), Some(successor));
        }
    }

    /// The keeper's timers stand still while a Mac sleeps, and the clock on the wall goes on.
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "local", start_paused = true)]
    async fn a_lease_that_ran_out_while_the_mac_slept_is_lost_right_after_it_wakes() {
        let clock = FakeClock::new();
        let store = Rc::new(InMemoryLeaseStore::new(Rc::new(clock.clone())));
        let lease = store.acquire(req("orc_a")).await.unwrap();
        let (options, lost) = counting_losses(20_000);
        let held = keep_lease(store, lease, options);
        advance(1).await;
        assert!(held.held());

        clock.advance(60_000);
        advance(1_000).await;
        assert_eq!(lost.get(), 1);
        assert!(!held.held());
    }

    /// And one that has not run out is renewed then, not when the rest of the timer has passed.
    #[cfg(target_os = "macos")]
    #[tokio::test(flavor = "local", start_paused = true)]
    async fn a_lease_is_renewed_right_after_the_mac_wakes() {
        let clock = FakeClock::new();
        let store = Rc::new(InMemoryLeaseStore::new(Rc::new(clock.clone())));
        let lease = store.acquire(req("orc_a")).await.unwrap();
        let (options, lost) = counting_losses(20_000);
        let held = keep_lease(store, lease, options);
        for _ in 0..3 {
            advance(1).await;
            clock.advance(59_999);
            advance(1_000).await;
            assert_eq!(time(&held.lease().renewed_at), clock.now());
        }
        assert_eq!(lost.get(), 0);
        assert!(held.held());

        // Awake, and with a clock that stands still, the beat comes after its own time.
        let before = clock.now();
        clock.advance(-5_000);
        advance(18_000).await;
        assert_eq!(time(&held.lease().renewed_at), before);
        advance(2_000).await;
        assert_eq!(time(&held.lease().renewed_at), before - 5_000);
    }

    #[tokio::test(flavor = "local", start_paused = true)]
    async fn heartbeats_until_release_and_says_so_when_the_lease_is_taken_away() {
        let store = Rc::new(InMemoryLeaseStore::new(Rc::new(TimerClock(Instant::now()))));
        let lease = store.acquire(req_for("orc_a", RUN, 60)).await.unwrap();
        let (options, lost) = counting_losses(2);
        let held = keep_lease(store.clone(), lease.clone(), options);

        // Longer than the lease lasts by itself.
        advance(90).await;
        assert!(held.held());
        assert!(time(&held.lease().renewed_at) > time(&lease.renewed_at));

        store.force_release(RUN).await.unwrap();
        advance(30).await;
        assert_eq!(lost.get(), 1);
        assert!(!held.held());

        // Release after the lease is gone must not evict whoever holds it now.
        store.acquire(req("orc_b")).await.unwrap();
        held.release().await.unwrap();
        assert_eq!(store.get(RUN).await.unwrap().unwrap().holder, "orc_b");
    }

    #[tokio::test(flavor = "local")]
    async fn releases_the_lease_it_holds_once() {
        let store = Rc::new(InMemoryLeaseStore::default());
        let lease = store.acquire(req("orc_a")).await.unwrap();
        let held: HeldLease = keep_lease(store.clone(), lease, every(5));
        held.release().await.unwrap();
        assert_eq!(store.get(RUN).await.unwrap(), None);
        held.release().await.unwrap();
        assert!(owns_lease(&store.acquire(req("orc_b")).await.unwrap(), "orc_b"));
    }
}

/// Work that says when it has begun, and ends when it is let go.
struct Gate {
    entered: (Promise<()>, Resolver<()>),
    go: (Promise<()>, Resolver<()>),
}

impl Gate {
    fn new() -> Rc<Self> {
        Rc::new(Gate {
            entered: Promise::with_resolver(),
            go: Promise::with_resolver(),
        })
    }

    async fn pass(&self) {
        self.entered.1.resolve(());
        self.go.0.clone().await;
    }
}

#[tokio::test(flavor = "local")]
async fn file_takeover_cannot_interleave_a_paused_ownership_checked_append() {
    let dir = TempDir::new();
    let clock = FakeClock::new();
    let first = FileLeaseStore::new(dir.path(), Rc::new(clock.clone()));
    let second = FileLeaseStore::new(dir.path(), Rc::new(clock.clone()));
    let lease = first.acquire(req_for("a", "run:guard", 10)).await.unwrap();
    let gate = Gate::new();
    let write = tokio::task::spawn_local({
        let (first, lease, gate) = (first.clone(), lease.clone(), gate.clone());
        async move {
            with_ownership(&first, &lease, async || {
                gate.pass().await;
                Ok("written")
            })
            .await
        }
    });
    gate.entered.0.clone().await;
    clock.advance(11);
    let acquisition = tokio::task::spawn_local({
        let second = second.clone();
        async move { second.acquire(req_for("b", "run:guard", 10)).await }
    });
    sleep(Duration::from_millis(20)).await;
    assert!(!acquisition.is_finished());
    gate.go.1.resolve(());
    assert_eq!(write.await.unwrap().unwrap(), "written");
    let successor = acquisition.await.unwrap().unwrap();
    assert_eq!(successor.holder, "b");
    assert_code(
        with_ownership(&first, &lease, async || Ok("obsolete")).await,
        ErrorCode::RunLeased,
    );
    assert_eq!(first.renew(&lease).await.unwrap(), None);
    first.release(&lease).await.unwrap();
    assert_eq!(second.get("run:guard").await.unwrap(), Some(successor));
}

async fn on_each(check: impl AsyncFn(&dyn LeaseStore, &FakeClock)) {
    let dir = TempDir::new();
    let clock = FakeClock::new();
    check(&InMemoryLeaseStore::new(Rc::new(clock.clone())), &clock).await;
    let clock = FakeClock::new();
    check(&FileLeaseStore::new(dir.path(), Rc::new(clock.clone())), &clock).await;
}

#[tokio::test(flavor = "local")]
async fn the_first_holder_wins_and_the_second_is_told_who_has_it() {
    on_each(async |store, _| {
        assert_eq!(store.get(RUN).await.unwrap(), None);
        let mine = store.acquire(req("orc_a")).await.unwrap();
        assert!(owns_lease(&mine, "orc_a"));

        let theirs = store.acquire(req("orc_b")).await.unwrap();
        assert!(!owns_lease(&theirs, "orc_b"));
        assert_eq!(theirs.holder, "orc_a");
        // A different resource is unaffected.
        let other = store.acquire(req_for("orc_b", "run:run_2", 60_000)).await.unwrap();
        assert!(owns_lease(&other, "orc_b"));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn re_acquiring_as_the_same_holder_refreshes_rather_than_conflicts() {
    on_each(async |store, clock| {
        let first = store.acquire(req("orc_a")).await.unwrap();
        clock.advance(5_000);
        let again = store.acquire(req("orc_a")).await.unwrap();
        assert!(owns_lease(&again, "orc_a"));
        assert_eq!(again.acquired_at, first.acquired_at);
        assert_eq!(again.guarded_id, first.guarded_id);
        assert!(time(&again.renewed_at) > time(&first.renewed_at));
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn renew_extends_the_lease_and_reports_it_gone_once_someone_else_holds_it() {
    on_each(async |store, clock| {
        let mine = store.acquire(req("orc_a")).await.unwrap();
        clock.advance(1_000);
        let renewed = store.renew(&mine).await.unwrap().unwrap();
        assert_ne!(renewed.renewed_at, mine.renewed_at);

        store.force_release(RUN).await.unwrap();
        store.acquire(req("orc_b")).await.unwrap();
        assert_eq!(store.renew(&mine).await.unwrap(), None);
        // Releasing a lease we no longer hold must not evict the new holder.
        store.release(&mine).await.unwrap();
        assert_eq!(store.get(RUN).await.unwrap().unwrap().holder, "orc_b");
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn a_lease_nobody_heartbeats_for_lapses_and_is_taken_over_without_asking() {
    on_each(async |store, clock| {
        let abandoned = store.acquire(req_for("orc_a", RUN, 30_000)).await.unwrap();
        assert!(!lapsed(&abandoned, clock.now()));

        clock.advance(30_000);
        assert!(lapsed(&abandoned, clock.now()));
        let taken = store.acquire(req_for("orc_b", RUN, 30_000)).await.unwrap();
        assert!(owns_lease(&taken, "orc_b"));
        assert_eq!(store.renew(&abandoned).await.unwrap(), None);
    })
    .await;
}

#[tokio::test(flavor = "local")]
async fn release_frees_the_resource_and_list_shows_what_is_held() {
    on_each(async |store, _| {
        let first = store.acquire(req("orc_a")).await.unwrap();
        store.acquire(req_for("orc_a", "run:run_2", 60_000)).await.unwrap();
        let mut held: Vec<_> = store
            .list()
            .await
            .unwrap()
            .into_iter()
            .map(|own| own.resource)
            .collect();
        held.sort();
        assert_eq!(held, ["run:run_1", "run:run_2"]);
        store.release(&first).await.unwrap();
        assert_eq!(store.get(RUN).await.unwrap(), None);
        assert!(owns_lease(&store.acquire(req("orc_b")).await.unwrap(), "orc_b"));
    })
    .await;
}

#[test]
fn a_dead_holder_on_this_host_lapses_at_once_without_waiting_out_the_ttl() {
    let now = system_clock().now();
    let base: Lease = typed(json!({
        "resource": RUN,
        "holder": "orc_a",
        "pid": DEAD_PID,
        "host": hostname(),
        "acquiredAt": "2026-01-01T00:00:00.000Z",
        "renewedAt": orrery_js::date::to_iso_string(now),
        "ttlMs": 3_600_000,
    }));
    assert!(lapsed(&base, now));
    // The same record from somewhere else is judged only by its heartbeat: pids do not travel.
    let elsewhere = Lease {
        host: "another-host".to_owned(),
        ..base.clone()
    };
    assert!(!lapsed(&elsewhere, now));
    // Ours, beating: good.
    let ours = Lease {
        pid: std::process::id().into(),
        ..base
    };
    assert!(!lapsed(&ours, now));
}

#[tokio::test(flavor = "local")]
async fn file_two_processes_racing_for_one_run_leave_exactly_one_holder() {
    let dir = TempDir::new();
    let holders = ["orc_a", "orc_b", "orc_c", "orc_d"];
    let race = holders.map(|holder| {
        let store = FileLeaseStore::new(dir.path(), system_clock());
        async move { store.acquire(req(holder)).await.unwrap().holder }
    });
    let mut winners = join_all(race).await;
    winners.dedup();
    assert_eq!(winners.len(), 1);
    assert!(holders.contains(&&*winners[0]));
}

fn file_of(dir: &TempDir) -> String {
    dir.join("leases/run%3Arun_1.json")
}

fn on_disk(dir: &TempDir) -> Lease {
    typed(orrery_js::json::parse(&read(&file_of(dir))).unwrap())
}

#[tokio::test(flavor = "local")]
async fn file_an_unreadable_lease_record_refuses_takeover_rather_than_guessing_that_its_writer_is_dead() {
    let dir = TempDir::new();
    let store = FileLeaseStore::new(dir.path(), system_clock());
    store.acquire(req("orc_a")).await.unwrap();
    assert_eq!(names_in(&dir.join("leases")), ["run%3Arun_1.json"]);
    write(&file_of(&dir), r#"{"resource":"run:run_1""#);
    assert_code(store.acquire(req("orc_b")).await, ErrorCode::RunLeased);
    assert_eq!(read(&file_of(&dir)), r#"{"resource":"run:run_1""#);
}

#[tokio::test(flavor = "local")]
async fn keeps_the_legacy_visible_ttl_non_expiring_while_upgraded_readers_enforce_the_actual_deadline() {
    const NEVER: i64 = 9_007_199_254_740_991;
    let dir = TempDir::new();
    let clock = FakeClock::new();
    let store = FileLeaseStore::new(dir.path(), Rc::new(clock.clone()));
    let first = store.acquire(req_for("a", RUN, 10)).await.unwrap();
    let raw = on_disk(&dir);
    assert_eq!(raw.ttl_ms, NEVER);
    assert_eq!(raw.host, "\0orrery-guarded-lease");
    assert_eq!(raw.guarded_host, Some(first.host.clone()));
    let dead = Lease {
        pid: DEAD_PID,
        ..raw.clone()
    };
    assert!(!lapsed(&dead, clock.now()));
    assert_eq!(raw.guarded_ttl_ms, Some(10));
    assert_eq!(raw.guarded_id, first.guarded_id);
    clock.advance(11);
    // This is the old binary's exact heartbeat calculation, which ignores the extension.
    assert!(clock.now() - time(&raw.renewed_at) < raw.ttl_ms);
    assert!(lapsed(&store.get(RUN).await.unwrap().unwrap(), clock.now()));
    assert_eq!(store.acquire(req_for("b", RUN, 10)).await.unwrap().holder, "b");
    assert_eq!(on_disk(&dir).ttl_ms, NEVER);
    clock.advance(1);
    let current = store.get(RUN).await.unwrap().unwrap();
    store.renew(&current).await.unwrap().unwrap();
    assert_eq!(on_disk(&dir).ttl_ms, NEVER);
}

/// The TypeScript store reads and writes the same record: its fields, in its order, as it writes
/// them.
#[tokio::test(flavor = "local")]
async fn writes_the_record_the_typescript_store_writes() {
    let dir = TempDir::new();
    let store = FileLeaseStore::new(dir.path(), Rc::new(FakeClock::new()));
    let request = LeaseRequest {
        note: Some("orrery run".to_owned()),
        ..req("orc_a")
    };
    let lease = store.acquire(request).await.unwrap();
    let expected = format!(
        r#"{{
  "resource": "run:run_1",
  "holder": "orc_a",
  "pid": {pid},
  "host": "\u0000orrery-guarded-lease",
  "acquiredAt": "2026-01-01T00:00:00.000Z",
  "renewedAt": "2026-01-01T00:00:00.000Z",
  "ttlMs": 9007199254740991,
  "guardedTtlMs": 60000,
  "guardedHost": "{host}",
  "guardedId": "{id}",
  "note": "orrery run"
}}"#,
        pid = std::process::id(),
        host = hostname(),
        id = lease.guarded_id.unwrap(),
    );
    assert_eq!(read(&file_of(&dir)), expected);
}

#[tokio::test(flavor = "local")]
async fn refuses_legacy_leases_even_after_expiry_same_holder_reacquisition_and_force() {
    for kind in ["live-local", "remote", "dead-local"] {
        let dir = TempDir::new();
        let clock = FakeClock::new();
        let store = FileLeaseStore::new(dir.path(), Rc::new(clock.clone()));
        let created = store.acquire(req_for("legacy", RUN, 10)).await.unwrap();
        let mut legacy = Lease {
            guarded_ttl_ms: None,
            guarded_id: None,
            guarded_host: None,
            ..created.clone()
        };
        if kind == "remote" {
            legacy.host = "unobservable-host".to_owned();
        }
        if kind == "dead-local" {
            legacy.pid = DEAD_PID;
        }
        let contents = orrery_js::json::stringify(&legacy);
        write(&file_of(&dir), &contents);
        assert_code(store.renew(&created).await, ErrorCode::RunLeased);
        clock.advance(100);
        assert_code(store.acquire(req("new")).await, ErrorCode::RunLeased);
        assert_code(store.acquire(req("legacy")).await, ErrorCode::RunLeased);
        assert_code(store.force_release(RUN).await, ErrorCode::RunLeased);
        let wrote = with_ownership(&store, &created, async || Ok("unsafe")).await;
        assert_code(wrote, ErrorCode::RunLeased);
        assert_eq!(read(&file_of(&dir)), contents);
    }
}

#[tokio::test(flavor = "local")]
async fn refuses_an_active_same_holder_acquisition_from_a_different_pid_or_host() {
    for field in ["pid", "host"] {
        let dir = TempDir::new();
        let store = FileLeaseStore::new(dir.path(), system_clock());
        store.acquire(req("same")).await.unwrap();
        let mut raw = on_disk(&dir);
        if field == "pid" {
            // This process's group: alive on every system.
            raw.pid = 0;
        } else {
            raw.guarded_host = Some("other-host".to_owned());
        }
        let contents = orrery_js::json::stringify(&raw);
        write(&file_of(&dir), &contents);
        assert_code(store.acquire(req("same")).await, ErrorCode::RunLeased);
        assert_eq!(read(&file_of(&dir)), contents);
    }
}

#[tokio::test(flavor = "local")]
async fn preserves_an_unreadable_record_on_force_release_too() {
    let dir = TempDir::new();
    let store = FileLeaseStore::new(dir.path(), system_clock());
    store.acquire(req("a")).await.unwrap();
    write(&file_of(&dir), "{torn");
    assert_code(store.force_release(RUN).await, ErrorCode::RunLeased);
    assert_eq!(read(&file_of(&dir)), "{torn");
}

#[tokio::test(flavor = "local")]
async fn linearizes_a_renewal_paused_after_ownership_validation_before_its_successor() {
    let dir = TempDir::new();
    let clock = FakeClock::new();
    let first = FileLeaseStore::new(dir.path(), Rc::new(clock.clone()));
    let second = FileLeaseStore::new(dir.path(), Rc::new(clock.clone()));
    let lease = first.acquire(req_for("a", RUN, 10)).await.unwrap();
    // Pause the filesystem replacement, after renew has read and validated its owner.
    let replacement = hold_once("rename", under(&dir.join("leases"), ".tmp"));
    clock.advance(1);
    let renewing = tokio::task::spawn_local({
        let (first, lease) = (first.clone(), lease.clone());
        async move { first.renew(&lease).await }
    });
    replacement.reached().await;
    clock.advance(11);
    let acquiring = tokio::task::spawn_local({
        let second = second.clone();
        async move { second.acquire(req_for("b", RUN, 10)).await }
    });
    sleep(Duration::from_millis(20)).await;
    assert!(!acquiring.is_finished());
    replacement.release();
    renewing.await.unwrap().unwrap().unwrap();
    let successor = acquiring.await.unwrap().unwrap();
    assert_eq!(successor.holder, "b");
    assert_eq!(first.renew(&lease).await.unwrap(), None);
    assert_eq!(second.get(RUN).await.unwrap(), Some(successor));
}

async fn is_fenced_off(store: &FileLeaseStore, obsolete: &Lease, current: Lease) {
    assert_eq!(store.renew(obsolete).await.unwrap(), None);
    let ran = RefCell::new(false);
    let wrote = with_ownership(store, obsolete, async || {
        *ran.borrow_mut() = true;
        Ok("obsolete")
    });
    assert_code(wrote.await, ErrorCode::RunLeased);
    assert!(!*ran.borrow());
    store.release(obsolete).await.unwrap();
    assert_eq!(store.get(&obsolete.resource).await.unwrap(), Some(current));
}

#[tokio::test(flavor = "local")]
async fn fences_immediate_same_holder_reuse_even_when_acquisition_timestamps_are_identical() {
    let dir = TempDir::new();
    let store = FileLeaseStore::new(dir.path(), Rc::new(FakeClock::new()));
    let obsolete = store.acquire(req("same")).await.unwrap();
    store.force_release(RUN).await.unwrap();
    let successor = store.acquire(req("same")).await.unwrap();
    assert_eq!(successor.acquired_at, obsolete.acquired_at);
    assert_ne!(successor.guarded_id, obsolete.guarded_id);
    is_fenced_off(&store, &obsolete, successor).await;
}

#[tokio::test(flavor = "local")]
async fn refuses_an_obsolete_incarnation_after_the_same_holder_reacquires_an_expired_lease() {
    let dir = TempDir::new();
    let clock = FakeClock::new();
    let store = FileLeaseStore::new(dir.path(), Rc::new(clock.clone()));
    let obsolete = store.acquire(req_for("same", RUN, 10)).await.unwrap();
    clock.advance(11);
    let current = store.acquire(req_for("same", RUN, 10)).await.unwrap();
    assert_ne!(current.acquired_at, obsolete.acquired_at);
    is_fenced_off(&store, &obsolete, current).await;
}
