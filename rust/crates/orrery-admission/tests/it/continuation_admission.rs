//! From packages/engine/test/continuation-admission.test.ts: the service over explicitly simulated
//! journal and runtime adapters. The retry claims are the daemon's own, in files.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::admission_retry::RegisteredRetryClaims;
use orrery_admission::continuation_admission::{
    ContinuationAdmissionService, ContinuationBoundary, ContinuationCommit, ContinuationDispatch, ContinuationEntry,
    ContinuationJournal, ContinuationKind, ContinuationRuntime, Repeatable,
};
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_js::json::to_value;
use orrery_model::admission_retry::{
    AdmissionRetryFaults, RetryAuthority, RetryClaimStore, RetryContext, RetryOptions, RetryResult,
};
use orrery_model::continuation_admission::{
    ContinuationBlock, ContinuationCommand, ContinuationDecision, ContinuationReceipt, ContinuationService,
    ContinuationState,
};
use orrery_store::{FileExecutionStore, FileRetryClaimStore, RetryClaimStoreOptions};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

fn command() -> ContinuationCommand {
    ContinuationCommand {
        run_id: "run".to_owned(),
        expected_boundary: "server-issued-boundary".to_owned(),
        decision: Some(ContinuationDecision {
            request_id: "request".to_owned(),
            option_id: "retry".to_owned(),
            note: Some("private rationale".to_owned()),
        }),
    }
}

fn refused(message: &str) -> OrreryError {
    OrreryError::new(ErrorCode::RunState, message)
}

struct Caller {
    principal: &'static str,
    workspace: &'static str,
    allowed: Rc<Cell<bool>>,
    asked: RefCell<Vec<Json>>,
}

#[async_trait(?Send)]
impl RetryAuthority for Caller {
    fn principal_id(&self) -> &str {
        self.principal
    }
    fn workspace_id(&self) -> &str {
        self.workspace
    }
    async fn authorize(&self, command: &Json) -> Result<()> {
        self.asked.borrow_mut().push(command.clone());
        if self.allowed.get() {
            Ok(())
        } else {
            Err(refused("revoked"))
        }
    }
}

fn caller(principal: &'static str, workspace: &'static str, allowed: &Rc<Cell<bool>>) -> Rc<Caller> {
    Rc::new(Caller {
        principal,
        workspace,
        allowed: allowed.clone(),
        asked: RefCell::default(),
    })
}

fn alice() -> Rc<Caller> {
    caller("alice", "workspace", &Rc::new(Cell::new(true)))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    appends: usize,
    answers: usize,
    runtime_calls: usize,
}

/// One cell simulates one protected atomic continuation event. It has no writer lease and issues no
/// boundary.
#[derive(Default)]
struct Journal {
    entry: RefCell<Option<ContinuationEntry>>,
    counts: Cell<Counts>,
    commits: Cell<usize>,
    /// Revokes this caller when it commits, or when the entry is read.
    revoke_on_commit: RefCell<Option<Rc<Cell<bool>>>>,
    revoke_on_read: RefCell<Option<Rc<Cell<bool>>>>,
    crash_before_append: Cell<bool>,
    crash_after_append: Cell<bool>,
    bound: RefCell<Vec<String>>,
}

#[async_trait(?Send)]
impl ContinuationJournal for Journal {
    async fn read(&self, continuation_id: &str) -> Result<Option<ContinuationEntry>> {
        if let Some(allowed) = &*self.revoke_on_read.borrow() {
            allowed.set(false);
        }
        let entry = self.entry.borrow().clone();
        Ok(entry.filter(|entry| entry.receipt.continuation_id == continuation_id))
    }

    async fn with_admission(&self, _run_id: &str, work: Repeatable<'_>) -> Result<()> {
        work().await
    }

    async fn validate_fresh(&self, value: ContinuationCommand) -> Result<()> {
        if value.expected_boundary == command().expected_boundary {
            Ok(())
        } else {
            Err(refused("stale"))
        }
    }

    async fn commit(&self, input: ContinuationCommit, context: Rc<dyn RetryContext>) -> Result<ContinuationEntry> {
        self.commits.set(self.commits.get() + 1);
        self.bound.borrow_mut().push(input.continuation_id.clone());
        if self.crash_before_append.get() {
            return Err(OrreryError::plain("fixture crash before append"));
        }
        let prior = self.entry.borrow().clone();
        if let Some(prior) = prior {
            if prior.receipt.continuation_id != input.continuation_id {
                return Err(refused("stale"));
            }
            return Ok(prior);
        }
        if let Some(allowed) = &*self.revoke_on_commit.borrow() {
            allowed.set(false);
        }
        context.reauthorize().await?;
        let entry = ContinuationEntry {
            schema_version: 1,
            kind: ContinuationKind::Continuation,
            revision: 0,
            principal_id: input.principal_id,
            workspace_id: input.workspace_id,
            receipt: ContinuationReceipt {
                operation_id: input.operation_id,
                continuation_id: input.continuation_id,
                run_id: input.command.run_id.clone(),
                expected_boundary: input.command.expected_boundary.clone(),
                state: ContinuationState::Accepted,
                blocked_reason: None,
            },
            command: input.command,
            actor: None,
            boundary: ContinuationBoundary {
                event_id: "event".to_owned(),
                event_seq: 12,
                workflow_id: "wf".to_owned(),
                workflow_version: "v1".to_owned(),
                workflow_revision: "revision".to_owned(),
                config_generation: "generation".to_owned(),
                step_run_id: Some("step".to_owned()),
                attempt_id: Some("attempt".to_owned()),
                request_id: Some("request".to_owned()),
                revision_id: None,
            },
            dispatch: ContinuationDispatch::Needed,
        };
        let mut counts = self.counts.get();
        counts.appends += 1;
        counts.answers += usize::from(entry.command.decision.is_some());
        self.counts.set(counts);
        *self.entry.borrow_mut() = Some(entry.clone());
        if self.crash_after_append.get() {
            return Err(OrreryError::plain("fixture crash after append"));
        }
        Ok(entry)
    }
}

struct Runtime {
    journal: Rc<Journal>,
    read_allowed: Cell<bool>,
    blocked: Cell<Option<ContinuationBlock>>,
}

#[async_trait(?Send)]
impl ContinuationRuntime for Runtime {
    async fn authorize_read(&self, _entry: &ContinuationEntry) -> Result<()> {
        if self.read_allowed.get() {
            Ok(())
        } else {
            Err(refused("denied"))
        }
    }

    async fn reconcile(
        &self,
        entry: ContinuationEntry,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<ContinuationReceipt> {
        let mut counts = self.journal.counts.get();
        counts.runtime_calls += 1;
        self.journal.counts.set(counts);
        authority.authorize(&to_value(&entry.command)).await?;
        let blocked = self.blocked.get();
        let receipt = ContinuationReceipt {
            state: match blocked {
                Some(_) => ContinuationState::Blocked,
                None => ContinuationState::Accepted,
            },
            blocked_reason: blocked,
            ..entry.receipt.clone()
        };
        *self.journal.entry.borrow_mut() = Some(ContinuationEntry {
            receipt: receipt.clone(),
            revision: entry.revision + 1,
            dispatch: match blocked {
                Some(_) => entry.dispatch,
                None => ContinuationDispatch::Attached,
            },
            ..entry
        });
        Ok(receipt)
    }
}

struct Fixture {
    journal: Rc<Journal>,
    runtime: Rc<Runtime>,
    dir: TempWorkspace,
}

fn fixture() -> Fixture {
    let journal = Rc::new(Journal::default());
    Fixture {
        runtime: Rc::new(Runtime {
            journal: journal.clone(),
            read_allowed: Cell::new(true),
            blocked: Cell::new(None),
        }),
        journal,
        dir: TempWorkspace::new(),
    }
}

impl Fixture {
    /// The service of a daemon that has just started over the same files.
    fn boot(&self) -> ContinuationAdmissionService {
        let claims = RegisteredRetryClaims::new(Rc::new(self.claims()), Rc::new(AdmissionRetryFaults));
        ContinuationAdmissionService::new(Rc::new(claims), self.journal.clone(), self.runtime.clone()).unwrap()
    }

    fn claims(&self) -> FileRetryClaimStore {
        let store_dir = self.dir.path().to_str().unwrap().to_owned();
        FileRetryClaimStore::new(RetryClaimStoreOptions {
            execution: Rc::new(FileExecutionStore::new(&store_dir)),
            store_dir,
            faults: Rc::new(AdmissionRetryFaults),
            limits: None,
            lock_timeout_ms: Some(200),
        })
        .unwrap()
    }

    fn entry(&self) -> ContinuationEntry {
        self.journal.entry.borrow().clone().unwrap()
    }

    fn save(&self, entry: ContinuationEntry) {
        *self.journal.entry.borrow_mut() = Some(entry);
    }

    fn counts(&self) -> (usize, usize, usize) {
        let counts = self.journal.counts.get();
        (counts.appends, counts.answers, counts.runtime_calls)
    }
}

type Admitted = Result<RetryResult<ContinuationReceipt>>;

async fn admit(service: &ContinuationAdmissionService, value: ContinuationCommand, who: Rc<Caller>) -> Admitted {
    service.admit(value, RetryOptions::keyed("intent"), who).await
}

fn replayed(first: &RetryResult<ContinuationReceipt>) -> RetryResult<ContinuationReceipt> {
    RetryResult::Resolved {
        operation_id: first.operation_id().to_owned(),
        replayed: true,
        result: first.result().unwrap().clone(),
    }
}

fn message<T>(answer: Result<T>) -> String {
    answer.err().expect("a refusal").message().to_owned()
}

#[test]
fn returns_a_durable_accepted_intent_without_starting_execution() {
    local(async {
        let f = fixture();
        let service = f.boot();
        let first = admit(&service, command(), alice()).await.unwrap();
        let receipt = first.result().unwrap();
        assert_eq!(receipt.state, ContinuationState::Accepted);
        assert!(receipt.continuation_id.starts_with("ct_"));
        assert_eq!(f.entry().receipt, *receipt);
        assert_eq!(f.entry().dispatch, ContinuationDispatch::Needed);
        assert_eq!(f.entry().command, command());
        assert_eq!(f.counts(), (1, 1, 0));
        assert_eq!(admit(&service, command(), alice()).await.unwrap(), replayed(&first));
        assert_eq!(f.counts(), (1, 1, 0));
    });
}

#[test]
fn refuses_a_replay_after_the_marker_is_rewound_without_recreating_it() {
    local(async {
        let f = fixture();
        let first = admit(&f.boot(), command(), alice()).await.unwrap();
        let original = f.journal.entry.take();
        let service = f.boot();
        let before = f.claims().read(first.operation_id()).await.unwrap();
        assert_eq!(
            message(admit(&service, command(), alice()).await),
            "Continuation is unavailable"
        );
        assert!(f.journal.entry.borrow().is_none());
        assert_eq!(f.journal.commits.get(), 1);
        assert_eq!(f.claims().read(first.operation_id()).await.unwrap(), before);
        assert_eq!(f.counts(), (1, 1, 0));
        *f.journal.entry.borrow_mut() = original;
        assert_eq!(admit(&service, command(), alice()).await.unwrap(), replayed(&first));
    });
}

#[test]
fn refuses_a_replay_with_any_sealed_field_changed() {
    let changes: [(&str, fn(&mut ContinuationEntry)); 7] = [
        ("principalId", |entry| entry.principal_id = "other".to_owned()),
        ("workspaceId", |entry| entry.workspace_id = "other".to_owned()),
        ("operationId", |entry| entry.receipt.operation_id = "other".to_owned()),
        ("continuationId", |entry| {
            entry.receipt.continuation_id = "other".to_owned();
        }),
        ("runId", |entry| entry.receipt.run_id = "other".to_owned()),
        ("expectedBoundary", |entry| {
            entry.receipt.expected_boundary = "other".to_owned();
        }),
        ("command", |entry| {
            entry.command.decision.as_mut().unwrap().option_id = "other".to_owned();
        }),
    ];
    for (field, change) in changes {
        local(async {
            let f = fixture();
            let service = f.boot();
            let first = admit(&service, command(), alice()).await.unwrap();
            let original = f.entry();
            let mut changed = original.clone();
            change(&mut changed);
            f.save(changed);
            let before = f.claims().read(first.operation_id()).await.unwrap();
            let answer = message(admit(&service, command(), alice()).await);
            assert_eq!(answer, "Continuation is unavailable", "{field}");
            assert_eq!(f.journal.commits.get(), 1, "{field}");
            assert_eq!(f.claims().read(first.operation_id()).await.unwrap(), before, "{field}");
            f.save(original);
            assert_eq!(admit(&service, command(), alice()).await.unwrap(), replayed(&first));
        });
    }
}

#[test]
fn reauthorizes_after_reading_the_marker_before_acknowledging_a_replay() {
    local(async {
        let f = fixture();
        let service = f.boot();
        admit(&service, command(), alice()).await.unwrap();
        let allowed = Rc::new(Cell::new(true));
        *f.journal.revoke_on_read.borrow_mut() = Some(allowed.clone());
        let who = caller("alice", "workspace", &allowed);
        assert_eq!(message(admit(&service, command(), who).await), "revoked");
        assert_eq!(f.counts(), (1, 1, 0));
    });
}

#[test]
fn recovers_the_same_continuation_after_a_crash_between_append_and_answer() {
    local(async {
        let f = fixture();
        f.journal.crash_after_append.set(true);
        assert_eq!(
            message(admit(&f.boot(), command(), alice()).await),
            "fixture crash after append"
        );
        let original = f.entry();
        f.journal.crash_after_append.set(false);
        let retry = admit(&f.boot(), command(), alice()).await.unwrap();
        assert_eq!(*retry.result().unwrap(), original.receipt);
        assert_eq!(f.counts(), (1, 1, 0));
    });
}

#[test]
fn keeps_the_bound_ids_across_a_crash_before_the_append() {
    local(async {
        let f = fixture();
        f.journal.crash_before_append.set(true);
        assert_eq!(
            message(admit(&f.boot(), command(), alice()).await),
            "fixture crash before append"
        );
        assert!(f.journal.entry.borrow().is_none());
        f.journal.crash_before_append.set(false);
        let retry = admit(&f.boot(), command(), alice()).await.unwrap();
        let bound = f.journal.bound.borrow();
        assert_eq!(bound[0], bound[1]);
        assert_eq!(retry.result().unwrap().continuation_id, bound[0]);
        assert_eq!(f.counts(), (1, 1, 0));
    });
}

#[test]
fn a_stale_boundary_does_not_use_up_its_key() {
    local(async {
        let f = fixture();
        let service = f.boot();
        let old = ContinuationCommand {
            expected_boundary: "old".to_owned(),
            ..command()
        };
        assert_eq!(message(admit(&service, old.clone(), alice()).await), "stale");
        assert_eq!(f.counts(), (0, 0, 0));
        assert!(f.claims().batch().await.unwrap().is_empty());
        let first = admit(&service, command(), alice()).await.unwrap();
        assert!(matches!(first, RetryResult::Resolved { replayed: false, .. }));
        let conflict = admit(&service, old, alice()).await.unwrap_err();
        assert!(conflict.is(ErrorCode::RetryConflict));
        assert_eq!(admit(&service, command(), alice()).await.unwrap(), replayed(&first));
        assert_eq!(f.counts(), (1, 1, 0));
    });
}

#[test]
fn reauthorizes_just_before_the_commit_and_refuses_a_revoked_replay() {
    local(async {
        let f = fixture();
        let service = f.boot();
        let allowed = Rc::new(Cell::new(true));
        let who = caller("alice", "workspace", &allowed);
        *f.journal.revoke_on_commit.borrow_mut() = Some(allowed.clone());
        assert_eq!(message(admit(&service, command(), who.clone()).await), "revoked");
        assert_eq!(f.counts(), (0, 0, 0));
        f.journal.revoke_on_commit.take();
        allowed.set(true);
        admit(&service, command(), who.clone()).await.unwrap();
        allowed.set(false);
        assert_eq!(message(admit(&service, command(), who).await), "revoked");
        assert_eq!(f.counts(), (1, 1, 0));
    });
}

#[test]
fn inspection_checks_live_read_authority() {
    local(async {
        let f = fixture();
        let service = f.boot();
        let first = admit(&service, command(), alice()).await.unwrap();
        let receipt = first.result().unwrap();
        let mut inspected = service.inspect(&receipt.continuation_id).await.unwrap();
        assert_eq!(inspected, *receipt);
        assert!(!to_value(&inspected).to_string().contains("private rationale"));
        // A caller's copy is its own.
        inspected.state = ContinuationState::Settled;
        assert_eq!(service.inspect(&receipt.continuation_id).await.unwrap(), *receipt);
        f.runtime.read_allowed.set(false);
        assert_eq!(message(service.inspect(&receipt.continuation_id).await), "denied");
        assert_eq!(message(service.inspect("unknown").await), "Continuation is unavailable");
    });
}

#[test]
fn reconcile_seals_the_owner_and_authorizes_the_original_decision() {
    local(async {
        let f = fixture();
        let service = f.boot();
        let first = admit(&service, command(), alice()).await.unwrap();
        let id = &first.result().unwrap().continuation_id;
        let allowed = Rc::new(Cell::new(true));
        for other in [caller("bob", "workspace", &allowed), caller("alice", "other", &allowed)] {
            assert_eq!(
                message(service.reconcile(id, other).await),
                "Continuation is unavailable"
            );
        }
        let who = alice();
        service.reconcile(id, who.clone()).await.unwrap();
        assert!(who.asked.borrow().contains(&to_value(&command())));
        assert_eq!(f.counts(), (1, 1, 1));
    });
}

#[test]
fn keeps_the_runtimes_refusal_without_answering_again() {
    for reason in [
        ContinuationBlock::AuthorityUnavailable,
        ContinuationBlock::Leased,
        ContinuationBlock::UnsafeBoundary,
        ContinuationBlock::GenerationUnavailable,
    ] {
        local(async {
            let f = fixture();
            let service = f.boot();
            let first = admit(&service, command(), alice()).await.unwrap();
            let id = &first.result().unwrap().continuation_id;
            f.runtime.blocked.set(Some(reason));
            for receipt in [
                service.reconcile(id, alice()).await.unwrap(),
                service.inspect(id).await.unwrap(),
            ] {
                assert_eq!(receipt.state, ContinuationState::Blocked);
                assert_eq!(receipt.blocked_reason, Some(reason));
            }
            assert_eq!(f.counts(), (1, 1, 1));
        });
    }
}

#[test]
fn settled_work_is_not_driven_again_but_authority_is_checked() {
    local(async {
        let f = fixture();
        let service = f.boot();
        let first = admit(&service, command(), alice()).await.unwrap();
        let id = &first.result().unwrap().continuation_id;
        let mut entry = f.entry();
        entry.dispatch = ContinuationDispatch::Settled;
        entry.receipt.state = ContinuationState::Settled;
        f.save(entry);
        let receipt = service.reconcile(id, alice()).await.unwrap();
        assert_eq!(receipt.state, ContinuationState::Settled);
        let revoked = caller("alice", "workspace", &Rc::new(Cell::new(false)));
        assert_eq!(message(service.reconcile(id, revoked).await), "revoked");
        assert_eq!(f.counts(), (1, 1, 0));
    });
}

#[test]
fn refuses_extra_fields_and_an_oversized_intent_before_any_effect() {
    local(async {
        let f = fixture();
        let service = f.boot();
        let wire = |change: &dyn Fn(&mut Json)| {
            let mut wire = to_value(&command());
            change(&mut wire);
            wire
        };
        for value in [
            wire(&|wire| wire["decision"]["always"] = json!(true)),
            wire(&|wire| wire["callback"] = json!("live-target")),
            wire(&|wire| wire["decision"]["note"] = json!("x".repeat(270_000))),
            wire(&|wire| wire["decision"]["note"] = json!(null)),
            wire(&|wire| wire["runId"] = json!("")),
        ] {
            let refusal = service.admit_json(&value, RetryOptions::default(), alice()).await;
            assert!(refusal.unwrap_err().is(ErrorCode::WorkflowInputInvalid));
        }
        assert_eq!(f.counts(), (0, 0, 0));
    });
}

#[test]
fn continues_without_a_decision() {
    local(async {
        let f = fixture();
        let service = f.boot();
        let value = ContinuationCommand {
            decision: None,
            ..command()
        };
        admit(&service, value.clone(), alice()).await.unwrap();
        assert_eq!(f.counts(), (1, 0, 0));
        let again = admit(&service, value, alice()).await.unwrap();
        assert!(matches!(again, RetryResult::Resolved { replayed: true, .. }));
    });
}
