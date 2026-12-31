//! What ended runs left on a remote, settled by the daemon itself (#2606), against a scripted worker. From
//! the clean-up cases of packages/cli/test/delegation-lost-connection-2606.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::{Clock, Json, OrreryError, Promise, Resolver, Result, SystemClock, json};
use orrery_delegation::cleanup::*;
use orrery_delegation::daemon_session::DelegationTransport;
use orrery_delegation::enrollment::{enrollment_file, route_of};
use orrery_delegation::purposes::DEFAULT_PURPOSE;
use orrery_delegation::receipts::{
    DelegationReceipt, DelegationReceiptOutcome as Outcome, DelegationReceiptState as State, delegation_key,
};
use orrery_delegation::remote::remote_profile;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::RemoteDaemonSpec;
use orrery_protocol::remote_access::{Connection, RemoteResult, RemoteTunnel, TunnelState};
use orrery_testkit::{Lines, local, until};
use tokio::time::sleep;

use crate::session::prompt;
use crate::worker::{Fault, PRINCIPAL, Parent, Tunnel, WORKSPACE, Worker, binding, for_turn};

/// ssh to the worker.
struct Ssh {
    to: Rc<Tunnel>,
    /// Never connects until it is closed.
    hangs: bool,
    closed: (Promise<()>, Resolver<()>),
}

#[async_trait(?Send)]
impl RemoteTunnel for Ssh {
    fn state(&self) -> TunnelState {
        TunnelState::Open
    }
    fn pinned_keys(&self) -> Option<String> {
        None
    }
    async fn open(&self) -> Result<()> {
        if self.hangs {
            self.closed.0.clone().await;
            return Err(OrreryError::plain("closed"));
        }
        Ok(())
    }
    fn connect(&self) -> Result<Box<dyn Connection>> {
        self.to.connect()
    }
    async fn exec(&self, _: &[String], _: u64) -> Result<RemoteResult> {
        unreachable!("the clean-up runs no command there")
    }
    async fn close(&self) {
        self.closed.1.resolve(());
    }
}

fn spec() -> RemoteDaemonSpec {
    from_value(json!({ "id": "direct", "name": "direct", "destination": "ops@direct.example" })).unwrap()
}

/// The parent's daemon, with the worker enrolled.
struct Side {
    parent: Parent,
    worker: Rc<Worker>,
    dialled: Rc<Cell<usize>>,
    active: Rc<RefCell<Vec<&'static str>>>,
    activity: Rc<DelegationActivity>,
    hangs: Rc<Cell<bool>>,
}

impl Side {
    fn new() -> Self {
        let side = Side {
            parent: Parent::new(),
            worker: Worker::start(),
            dialled: Rc::default(),
            active: Rc::default(),
            activity: Rc::default(),
            hangs: Rc::default(),
        };
        side.worker.slow.set(true);
        side.enroll("credential-1", WORKSPACE, PRINCIPAL);
        side
    }

    fn dir(&self) -> String {
        self.parent.work.path().display().to_string()
    }

    fn enroll(&self, credential_id: &str, workspace_id: &str, principal_id: &str) {
        let file = enrollment_file(&self.dir(), "direct", DEFAULT_PURPOSE);
        let route = route_of(&remote_profile(&spec()).unwrap());
        let record = json!({
            "version": 1, "profile": "direct", "route": to_value(&route), "keys": "keys",
            "workspaceId": workspace_id, "principalId": principal_id, "credentialId": credential_id,
            "enrolledAt": "2026-12-01T00:00:00.000Z",
        });
        let token = self.parent.work.join("auth/remotes/direct.token");
        std::fs::create_dir_all(token.parent().unwrap()).unwrap();
        std::fs::write(&token, format!("orca1.{credential_id}.{}", "s".repeat(43))).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&token, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
        std::fs::write(file, stringify(&record)).unwrap();
    }

    fn start(&self) -> DelegationCleanup {
        self.start_with(|_| ())
    }

    fn start_with(&self, change: impl FnOnce(&mut DelegationCleanupOptions)) -> DelegationCleanup {
        let (worker, dialled, hangs, active) = (
            self.worker.clone(),
            self.dialled.clone(),
            self.hangs.clone(),
            self.active.clone(),
        );
        let receipts = self.parent.receipts().dir;
        let parent_active = Rc::new(move |run: &str| {
            let active = match run {
                "run_unknown" => Err(OrreryError::plain("its log could not be read")),
                run => Ok(active.borrow().contains(&run)),
            };
            Box::pin(async move { active }) as _
        });
        let mut options = DelegationCleanupOptions {
            activity: self.activity.clone(),
            tunnel: Some(Rc::new(move |_, _, _| {
                dialled.set(dialled.get() + 1);
                Rc::new(Ssh {
                    to: Tunnel::to(&worker),
                    hangs: hangs.get(),
                    closed: Promise::with_resolver(),
                })
            })),
            poll_ms: Some(5),
            look_ms: Some(10),
            ..DelegationCleanupOptions::new(Rc::new(|| vec![spec()]), self.dir(), receipts, parent_active)
        };
        change(&mut options);
        DelegationCleanup::start(options)
    }

    /// The remote run of a parent whose session ended while it was followed: its receipt stays `admitted`.
    async fn left_running(&self, run_id: &'static str) -> String {
        let session = self.parent.open(&self.worker, "remote-task").await;
        let running = prompt(&session, for_turn(self.parent.turn(run_id)));
        until(|| self.state(run_id) == Some(State::Admitted)).await;
        session.close().await.unwrap();
        running.await.unwrap().unwrap_err();
        self.parent.receipt(run_id).unwrap().remote_run_id.unwrap()
    }

    /// A receipt as a daemon that was killed left it.
    fn write(&self, run_id: &str, state: State) -> DelegationReceipt {
        let id = format!("{run_id}_step1");
        let receipt = DelegationReceipt::new(
            0,
            "direct".to_owned(),
            binding("remote-task"),
            run_id.to_owned(),
            id.clone(),
            0,
            delegation_key(run_id, &id, 0),
            state,
            String::new(),
        );
        self.parent.receipts().create(receipt).unwrap()
    }

    fn state(&self, run_id: &str) -> Option<State> {
        self.parent.receipt(run_id).map(|receipt| receipt.state)
    }

    fn status(&self, remote_run_id: &str) -> &'static str {
        self.worker.run(remote_run_id).status
    }
}

async fn pause(ms: u64) {
    sleep(Duration::from_millis(ms)).await;
}

#[test]
fn stops_what_ended_parents_left_and_leaves_alone_what_a_parent_still_uses() {
    local(async {
        let side = Side::new();
        let ended = side.left_running("run_ended").await;
        let active = side.left_running("run_active").await;
        let unknown = side.left_running("run_unknown").await;
        let open = side.left_running("run_open").await;
        let decided = side.left_running("run_decided").await;
        side.parent
            .receipts()
            .write(DelegationReceipt {
                state: State::CancelPending,
                ..side.parent.receipt("run_decided").unwrap()
            })
            .unwrap();
        side.active.borrow_mut().extend(["run_active", "run_decided"]);
        // Of another binding, so opening it settles none of these.
        let session = side
            .parent
            .open_with(&side.worker, "remote-gated", |_| ())
            .await
            .unwrap();
        side.activity.opened("direct", Some("run_open".to_owned()), &session);
        let cleanup = side.start();
        until(|| side.state("run_ended") == Some(State::Settled)).await;
        until(|| side.state("run_decided") == Some(State::Settled)).await;
        pause(100).await;
        let statuses = [&ended, &decided, &active, &unknown, &open].map(|run| side.status(run));
        assert_eq!(statuses, ["cancelled", "cancelled", "running", "running", "running"]);
        // Once its session is over it counts as left behind too.
        session.close().await.unwrap();
        until(|| side.state("run_open") == Some(State::Settled)).await;
        assert_eq!(side.status(&open), "cancelled");
        // Nothing is dialled while nothing is left to settle.
        let dialled = side.dialled.get();
        pause(100).await;
        assert_eq!(side.dialled.get(), dialled);
        cleanup.close().await;
    });
}

#[test]
fn fences_an_admission_whose_answer_never_came_and_drops_a_reservation() {
    local(async {
        let side = Side::new();
        side.write("run_never", State::Submitting);
        side.write("run_reserved", State::Reserved);
        let cleanup = side.start();
        until(|| side.state("run_never") == Some(State::Settled)).await;
        until(|| side.state("run_reserved").is_none()).await;
        cleanup.close().await;
        let never = side.parent.receipt("run_never").unwrap();
        assert_eq!(never.outcome, Some(Outcome::NeverAdmitted));
        assert_eq!(side.worker.sent("admissions.fence").len(), 1);
        assert!(side.worker.made_no_run());
    });
}

#[test]
fn waits_while_the_worker_cannot_be_reached_and_goes_on_when_a_session_opens_there() {
    local(async {
        let side = Side::new();
        let run = side.left_running("run_down").await;
        side.worker.cut();
        let cleanup = side.start();
        until(|| side.dialled.get() > 0).await;
        pause(150).await;
        // One attempt, then a wait: a worker that is down is not dialled at every look.
        assert_eq!(side.dialled.get(), 1);
        assert_eq!(side.state("run_down"), Some(State::Admitted));
        side.worker.restore();
        let session = side.parent.open(&side.worker, "remote-gated").await;
        side.activity.opened("direct", None, &session);
        until(|| side.state("run_down") == Some(State::Settled)).await;
        assert_eq!(side.status(&run), "cancelled");
        session.close().await.unwrap();
        cleanup.close().await;
    });
}

#[test]
fn acts_under_a_later_enrollment_of_the_same_workspace_only() {
    local(async {
        let side = Side::new();
        let run = side.left_running("run_known").await;
        side.write("run_unanswered", State::Submitting);
        side.enroll("credential-2", "33333333-3333-4333-8333-333333333333", "another");
        let cleanup = side.start();
        pause(100).await;
        assert_eq!((side.dialled.get(), side.status(&run)), (0, "running"));
        "another".clone_into(&mut side.worker.principal.borrow_mut());
        side.enroll("credential-2", WORKSPACE, "another");
        until(|| side.state("run_known") == Some(State::Settled)).await;
        assert_eq!(side.status(&run), "cancelled");
        // Only the principal that sent a key can fence it: this one stays for that principal.
        pause(50).await;
        assert_eq!(side.state("run_unanswered"), Some(State::Submitting));
        cleanup.close().await;
    });
}

/// Runs `then` once, when it is first asked for the time.
struct Once<F: FnOnce()>(Cell<Option<F>>);

impl<F: FnOnce()> Clock for Once<F> {
    fn now(&self) -> i64 {
        if let Some(then) = self.0.take() {
            then();
        }
        SystemClock.now()
    }
}

#[test]
fn does_not_call_work_stopped_that_an_enrollment_replaced_meanwhile_may_not_settle() {
    local(async {
        let side = Rc::new(Side::new());
        side.left_running("run_known").await;
        side.write("run_unanswered", State::Submitting);
        let lines = Lines::new();
        // The clock is asked whether a wait is over after the record was read and before the clean-up connects:
        // the enrollment is replaced in between, and may no longer fence the unanswered admission.
        let replaced = side.clone();
        let clock = Rc::new(Once(Cell::new(Some(move || {
            "another".clone_into(&mut replaced.worker.principal.borrow_mut());
            replaced.enroll("credential-2", WORKSPACE, "another");
        }))));
        let logger = lines.clone();
        let cleanup = side.start_with(|options| {
            options.clock = clock;
            options.logger = logger;
        });
        until(|| side.state("run_known") == Some(State::Settled)).await;
        until(|| lines.all().len() == 2).await;
        cleanup.close().await;
        let said = lines
            .all()
            .into_iter()
            .map(|line| (line.message, line.fields["delegations"].clone()));
        let expected = [
            ("work left on a remote by ended runs was stopped".to_owned(), json!(1)),
            (
                "work left on a remote by ended runs is not stopped yet; it is tried again".to_owned(),
                json!(1),
            ),
        ];
        assert_eq!(said.collect::<Vec<_>>(), expected);
        assert_eq!(side.state("run_unanswered"), Some(State::Submitting));
    });
}

#[test]
fn proves_the_daemon_there_before_anything_is_settled() {
    local(async {
        let side = Side::new();
        let run = side.left_running("run_1").await;
        "somebody".clone_into(&mut side.worker.principal.borrow_mut());
        let cleanup = side.start();
        until(|| side.dialled.get() > 0).await;
        pause(100).await;
        cleanup.close().await;
        assert_eq!(side.worker.sent("runs.cancel"), Vec::<Json>::new());
        assert_eq!(
            (side.state("run_1"), side.status(&run)),
            (Some(State::Admitted), "running")
        );
    });
}

#[test]
fn settles_nothing_on_a_connection_whose_daemon_did_not_prove_to_be_the_enrolled_one() {
    local(async {
        let side = Side::new();
        let run = side.left_running("run_1").await;
        side.write("run_2", State::Submitting);
        let session = side.parent.open(&side.worker, "remote-gated").await;
        // The enrolled daemon proves itself and is gone before the first cancel. From then on another workspace
        // answers at its address, and takes the same credential.
        let honest = side.worker.hello.borrow().clone();
        for method in ["runs.cancel", "admissions.fence"] {
            let worker = Rc::downgrade(&side.worker);
            side.worker.as_it_passes(method, move || {
                let worker = worker.upgrade().unwrap();
                worker.hello.borrow_mut()["identity"]["workspaceId"] = json!("33333333-3333-4333-8333-333333333333");
            });
            side.worker.next(method, Fault::Drop);
        }
        let after = side.worker.calls.borrow().len();
        let cleanup = side.start();
        until(|| {
            // A session that opened there ends the wait after a lost connection.
            side.activity.opened("direct", None, &session);
            side.worker.by_connection(after).len() > 2
        })
        .await;
        let carried = side.worker.by_connection(after);
        let first = &carried[0];
        assert_eq!(first[..2], ["hello", "operator.discover"]);
        // One call was lost with the connection, and nothing followed it there.
        assert_eq!(first.len(), 3);
        assert!(carried[1..].iter().all(|methods| *methods == ["hello"]));
        assert_eq!(side.status(&run), "running");
        for run in ["run_1", "run_2"] {
            assert_ne!(side.state(run), Some(State::Settled));
        }
        // The other method's rule was not met yet.
        side.worker.answers_again("runs.cancel");
        side.worker.answers_again("admissions.fence");
        *side.worker.hello.borrow_mut() = honest;
        until(|| {
            side.activity.opened("direct", None, &session);
            ["run_1", "run_2"]
                .iter()
                .all(|run| side.state(run) == Some(State::Settled))
        })
        .await;
        assert_eq!(side.status(&run), "cancelled");
        session.close().await.unwrap();
        cleanup.close().await;
    });
}

#[test]
fn does_not_hold_up_a_daemon_that_stops_while_the_worker_does_not_answer() {
    for hangs in [true, false] {
        local(async {
            let side = Side::new();
            side.left_running("run_1").await;
            side.hangs.set(hangs);
            let greeted = side.worker.sent("hello").len();
            side.worker.every("hello", Fault::Hold);
            let cleanup = side.start();
            until(|| side.dialled.get() > 0 && (hangs || side.worker.sent("hello").len() > greeted)).await;
            let stopped = tokio::time::timeout(Duration::from_secs(2), cleanup.close());
            stopped.await.expect("it stops at once");
            assert_eq!(side.state("run_1"), Some(State::Admitted));
        });
    }
}
