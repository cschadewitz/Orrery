//! From packages/engine/test/live-input.test.ts and its -observation, -note-1122, -note-1174 and
//! -question-1133 companions, and what owned-file-read-delivery-ack.test.ts and
//! post-approval-owned-read.test.ts say of the port itself.

use std::future::Future;

use orrery_base::{AbortController, FakeClock, JsonObject, LocalBoxFuture, finish};
use orrery_model::{ELICITATION_DECLINE, ElicitationForm, GateOption};
use orrery_testkit::{local, settle, until};
use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;
use crate::human_input::{AskHumanInput, PausingHumanInput, ask_human_input, auto_human_input};
use crate::model::OrreryEventPayload;

/// A run that holds its lease until `lost`, and writes down what it is given.
#[derive(Default)]
struct Owner {
    turn: tokio::sync::Mutex<()>,
    lost: Cell<bool>,
    writes: RefCell<Vec<EventDraft>>,
    /// Runs in `emit_owned`; its error is given after the event was kept.
    on_emit: RefCell<Option<Box<dyn Fn() -> Result<()>>>>,
    /// The lease's acknowledgement, once an operation under it is done.
    acknowledge: RefCell<Option<Box<dyn Fn() -> LocalBoxFuture<'static, Result<()>>>>>,
}

#[async_trait(?Send)]
impl LiveInputOwner for Owner {
    async fn with_ownership(&self, operation: Work<'_>) -> Result<()> {
        let _turn = self.turn.lock().await;
        if self.lost.get() {
            return Err(OrreryError::new(ErrorCode::RunLeased, "run is held by new-owner"));
        }
        operation().await?;
        let acknowledged = self.acknowledge.borrow().as_ref().map(|acknowledge| acknowledge());
        match acknowledged {
            Some(acknowledged) => acknowledged.await,
            None => Ok(()),
        }
    }

    async fn emit_owned(&self, event: EventDraft) -> Result<OrreryEvent> {
        self.writes.borrow_mut().push(event.clone());
        if let Some(on_emit) = &*self.on_emit.borrow() {
            on_emit()?;
        }
        Ok(event.for_run("run").into_event("evt_1", 1, "2026-01-01T00:00:00.000Z"))
    }
}

impl Owner {
    fn emit(self: &Rc<Self>) -> impl Fn(EventDraft) -> LocalBoxFuture<'static, Result<OrreryEvent>> + 'static {
        let owner = self.clone();
        move |event| {
            let owner = owner.clone();
            Box::pin(async move { owner.emit_owned(event).await })
        }
    }

    fn answers(&self) -> Vec<HumanAnswered> {
        let writes = self.writes.borrow();
        let answered = writes.iter().filter_map(|event| match &event.payload {
            OrreryEventPayload::HumanAnswered(answered) => Some(answered.clone()),
            _ => None,
        });
        answered.collect()
    }
}

type Authorize = Box<dyn Fn(LiveDecisionTarget, bool) -> LocalBoxFuture<'static, Result<()>>>;

struct Authority {
    actor: MutationActor,
    authorize: Authorize,
}

impl Authority {
    fn new<F: Future<Output = Result<()>> + 'static>(
        authorize: impl Fn(LiveDecisionTarget, bool) -> F + 'static,
    ) -> Rc<Self> {
        let mut actor = MutationActor::new("alice".to_owned());
        actor.credential_id = Some("credential".to_owned());
        Rc::new(Authority {
            actor,
            authorize: Box::new(move |target, standing| Box::pin(authorize(target, standing))),
        })
    }

    fn yes() -> Rc<Self> {
        Self::new(async |_, _| Ok(()))
    }

    /// Lets the first check pass, and answers the second, made under the lease, with `then`.
    fn second<F: Future<Output = Result<()>> + 'static>(then: impl Fn() -> F + 'static) -> Rc<Self> {
        let calls = Cell::new(0);
        Self::new(move |_, _| {
            calls.set(calls.get() + 1);
            let then = (calls.get() == 2).then(&then);
            async move {
                match then {
                    Some(then) => then.await,
                    None => Ok(()),
                }
            }
        })
    }
}

#[async_trait(?Send)]
impl LiveAnswerAuthority for Authority {
    fn actor(&self) -> &MutationActor {
        &self.actor
    }
    async fn authorize(&self, target: &LiveDecisionTarget, standing: bool) -> Result<()> {
        (self.authorize)(target.clone(), standing).await
    }
}

/// Stops an answer under the lease until `resume`.
#[derive(Clone)]
struct Gate {
    entered: Resolver<()>,
    resume: Resolver<()>,
}

impl Gate {
    fn new() -> Self {
        let entered = Promise::with_resolver().1;
        let resume = Promise::with_resolver().1;
        Gate { entered, resume }
    }

    fn authority(&self, outcome: Result<()>) -> Rc<Authority> {
        let gate = self.clone();
        Authority::second(move || {
            let (gate, outcome) = (gate.clone(), outcome.clone());
            async move {
                gate.entered.resolve(());
                gate.resume.promise().await;
                outcome
            }
        })
    }
}

fn identity() -> LiveDecisionIdentity {
    LiveDecisionIdentity {
        instance_id: "boot".to_owned(),
        session_id: "session".to_owned(),
        turn_id: "turn".to_owned(),
        invocation_id: "invocation".to_owned(),
    }
}

fn target(request_id: &str) -> LiveDecisionTarget {
    LiveDecisionTarget {
        identity: identity(),
        run_id: "run".to_owned(),
        step_run_id: "step".to_owned(),
        request_id: request_id.to_owned(),
    }
}

fn options(ids: &[&str]) -> Vec<GateOption> {
    ids.iter()
        .map(|id| GateOption::new((*id).to_owned(), (*id).to_owned()))
        .collect()
}

/// A port with one question already asked of it, without the events around it.
struct Fixture {
    port: Rc<LiveHumanInput>,
    owner: Rc<Owner>,
    /// The turn's signal.
    abort: AbortController,
    /// The run's signal, which is on the query.
    run_abort: AbortController,
    query: Rc<HumanInputQuery>,
    target: LiveDecisionTarget,
    empty_revision: String,
    result: HumanAnswer,
    /// What was told about the question, in order.
    invalidated: Rc<RefCell<Vec<LiveDecisionTarget>>>,
}

impl Fixture {
    fn new() -> Self {
        Self::with(|_| {})
    }

    fn with(change: impl FnOnce(&mut HumanInputQuery)) -> Self {
        let port = Rc::new(LiveHumanInput::new("boot").unwrap());
        let (owner, abort, run_abort) = (
            Rc::new(Owner::default()),
            AbortController::new(),
            AbortController::new(),
        );
        let mut query = HumanInputQuery {
            run_id: "run".to_owned(),
            step_run_id: "step".to_owned(),
            request_id: "request".to_owned(),
            kind: HumanInputKind::Permission,
            question: "Execute?".to_owned(),
            options: options(&["yes", "no"]),
            permission_options: None,
            elicitation: None,
            needs_person: false,
            context: JsonObject::new(),
            presentation: RefCell::default(),
            signal: Some(run_abort.signal()),
            answer_note: RefCell::default(),
            live: RefCell::new(Some(LiveInputBinding {
                identity: identity(),
                signal: abort.signal(),
                owner: owner.clone(),
            })),
            on_note: None,
        };
        change(&mut query);
        let query = Rc::new(query);
        let empty_revision = port.observation_revision();
        let result = port.ask(query.clone()).unwrap();
        let invalidated = Rc::<RefCell<Vec<_>>>::default();
        let seen = invalidated.clone();
        port.on_invalidated(move |target| seen.borrow_mut().push(target.clone()))
            .detach();
        Fixture {
            port,
            owner,
            abort,
            run_abort,
            query,
            target: target("request"),
            empty_revision,
            result,
            invalidated,
        }
    }

    fn changed(&self, change: impl FnOnce(&mut HumanInputQuery)) -> Rc<HumanInputQuery> {
        let mut query = HumanInputQuery::clone(&self.query);
        change(&mut query);
        Rc::new(query)
    }

    async fn answer(&self, option: &str) -> Result<LiveAnswered> {
        self.answer_as(option, Authority::yes()).await
    }

    async fn answer_as(&self, option: &str, authority: Rc<Authority>) -> Result<LiveAnswered> {
        self.port.answer(answer(&self.target, option), &*authority, None).await
    }

    /// An answer on its way, in a task of its own.
    fn answering(&self, authority: Rc<Authority>) -> Promise<Result<LiveAnswered>> {
        let (port, answer) = (self.port.clone(), answer(&self.target, "yes"));
        Promise::spawn(async move { port.answer(answer, &*authority, None).await })
    }

    fn state(&self) -> LiveInputState {
        self.port.inspect(&self.target)
    }
}

fn answer(target: &LiveDecisionTarget, option: &str) -> LiveAnswer {
    LiveAnswer {
        target: target.clone(),
        option_id: option.to_owned(),
        note: None,
        standing: false,
    }
}

fn standing(target: &LiveDecisionTarget) -> LiveAnswer {
    LiveAnswer {
        standing: true,
        ..answer(target, "yes")
    }
}

#[track_caller]
fn refused<T>(result: Result<T>, state: LiveInputState) {
    let Err(error) = result else {
        panic!("the answer was taken")
    };
    assert!(error.is(ErrorCode::RunState), "{error}");
    assert_eq!(error.detail("liveInputState"), Some(&json!(state.as_str())));
}

#[track_caller]
fn failed<T>(result: Result<T>, message: &str) {
    let Err(error) = result else { panic!("it did not fail") };
    assert_eq!(error.message(), message);
}

/// The whole protocol around a question on `port`, with `emit` recording its opening.
fn ask(
    port: &Rc<LiveHumanInput>,
    owner: &Rc<Owner>,
    signal: AbortSignal,
    emit: impl Fn(EventDraft) -> LocalBoxFuture<'static, Result<OrreryEvent>> + 'static,
    change: impl FnOnce(&mut AskHumanInput<'static>),
) -> HumanAnswer {
    let clock = Rc::new(FakeClock::default());
    let kind = HumanInputKind::Permission;
    let mut asked = AskHumanInput::new(port.clone(), emit, clock, ("run", "step"), kind, "Execute?");
    asked.options = options(&["yes", "no"]);
    asked.live = Some(LiveInputBinding {
        identity: identity(),
        signal,
        owner: owner.clone(),
    });
    change(&mut asked);
    Promise::spawn(ask_human_input(asked))
}

/// [`Fixture`], asked through [`ask_human_input`].
async fn asked(change: impl FnOnce(&mut AskHumanInput<'static>)) -> Fixture {
    let mut fixture = Fixture::new();
    fixture.port.close();
    fixture.port = Rc::new(LiveHumanInput::new("boot").unwrap());
    fixture.owner = Rc::new(Owner::default());
    let query = Rc::new(RefCell::new(None));
    let seen = query.clone();
    let signal = fixture.abort.signal();
    fixture.result = ask(
        &fixture.port,
        &fixture.owner,
        signal,
        fixture.owner.emit(),
        move |asked| {
            asked.on_requested = Some(Box::new(move |query| {
                *seen.borrow_mut() = Some(query);
                Box::pin(async { Ok(()) })
            }));
            change(asked);
        },
    );
    until(|| fixture.owner.writes.borrow().len() == 2).await;
    fixture.query = query.take().unwrap();
    fixture.target = target(&fixture.query.request_id);
    assert_eq!(fixture.state(), LiveInputState::Pending);
    let seen = fixture.invalidated.clone();
    let on_invalidated = move |target: &LiveDecisionTarget| seen.borrow_mut().push(target.clone());
    fixture.port.on_invalidated(on_invalidated).detach();
    fixture.invalidated.borrow_mut().clear();
    fixture
}

type Change = fn(&mut LiveDecisionTarget);

/// One change to each part of a target.
const MISMATCHES: [Change; 7] = [
    |target| target.identity.instance_id = "stale".to_owned(),
    |target| target.identity.session_id = "stale".to_owned(),
    |target| target.identity.turn_id = "stale".to_owned(),
    |target| target.identity.invocation_id = "stale".to_owned(),
    |target| target.run_id = "stale".to_owned(),
    |target| target.step_run_id = "stale".to_owned(),
    |target| target.request_id = "stale".to_owned(),
];

#[test]
fn accepts_once_under_the_original_lease_attributes_the_actor_and_does_not_append_a_second_answer() {
    local(async {
        let f = asked(|_| {}).await;
        let answers = tokio::join!(f.answer("yes"), f.answer("no"));
        assert_eq!(answers.0.unwrap(), LiveAnswered { delivered: true });
        assert!(answers.1.is_err());
        assert_eq!(f.result.clone().await.unwrap().as_deref(), Some("yes"));
        let mut expected = HumanAnswered::new("step".to_owned(), f.target.request_id.clone(), "yes".to_owned());
        expected.actor = Some(Authority::yes().actor.clone());
        assert_eq!(f.owner.answers(), [expected]);
        refused(f.answer("yes").await, LiveInputState::Expired);
        assert_eq!(*f.invalidated.borrow(), []);
    });
}

#[test]
fn rejects_a_mismatched_target_without_consuming_the_callback() {
    local(async {
        for change in MISMATCHES {
            let f = Fixture::new();
            let revision = f.port.observation_revision();
            let mut wrong = f.target.clone();
            change(&mut wrong);
            let state = if wrong.identity.instance_id == "stale" {
                LiveInputState::OwnerUnavailable
            } else {
                LiveInputState::Expired
            };
            assert_eq!(f.port.inspect(&wrong), state);
            let authority = Authority::yes();
            refused(f.port.answer(answer(&wrong, "yes"), &*authority, None).await, state);
            assert_eq!(f.port.observation_revision(), revision);
            assert_eq!(f.owner.answers(), []);
            f.answer("yes").await.unwrap();
            assert_eq!(f.result.await.unwrap().as_deref(), Some("yes"));
        }
    });
}

#[test]
fn checks_authority_before_revealing_owner_state_and_again_after_waiting_for_the_lease() {
    local(async {
        let f = Fixture::new();
        let revoked = Authority::second(async || Err(OrreryError::plain("revoked")));
        failed(f.answer_as("yes", revoked).await, "revoked");
        assert_eq!(f.state(), LiveInputState::Pending);
        assert_eq!(f.owner.answers(), []);
        let mut elsewhere = f.target.clone();
        elsewhere.identity.instance_id = "elsewhere".to_owned();
        let never = Authority::new(async |_, _| Err(OrreryError::plain("revoked")));
        let result = f.port.answer(answer(&elsewhere, "yes"), &*never, None).await;
        failed(result, "revoked");
        f.answer("yes").await.unwrap();
        assert_eq!(f.result.await.unwrap().as_deref(), Some("yes"));
    });
}

#[test]
fn an_invalid_option_does_not_consume_the_ask() {
    local(async {
        let f = Fixture::new();
        failed(f.answer("maybe").await, "the answer is not an offered option");
        f.answer("no").await.unwrap();
        assert_eq!(f.result.await.unwrap().as_deref(), Some("no"));
    });
}

#[test]
fn losing_the_lease_refuses_the_answer_before_any_event_or_standing_write() {
    local(async {
        let f = Fixture::new();
        let pending = f.port.observation_revision();
        f.owner.lost.set(true);
        let written = Cell::new(false);
        let write: Work<'_> = Box::new(|| {
            written.set(true);
            Box::pin(async { Ok(()) })
        });
        let result = f
            .port
            .answer(standing(&f.target), &*Authority::yes(), Some(write))
            .await;
        assert!(result.unwrap_err().is(ErrorCode::RunLeased));
        assert!(!written.get());
        assert_eq!(f.result.clone().await.unwrap(), None);
        assert_eq!(f.state(), LiveInputState::Expired);
        assert_ne!(f.port.observation_revision(), pending);
        assert_eq!(*f.owner.writes.borrow(), []);
        assert_eq!(*f.invalidated.borrow(), std::slice::from_ref(&f.target));
    });
}

#[test]
fn expires_without_approval_when_the_turn_ends() {
    local(async {
        let reasons = [
            "owner died",
            "agent died",
            "lease lost",
            "cancelled",
            "timeout",
            "execution authority revoked",
        ];
        for reason in reasons {
            let f = asked(|_| {}).await;
            f.abort.abort(reason);
            assert_eq!(f.result.clone().await.unwrap(), None);
            assert_eq!(*f.invalidated.borrow(), std::slice::from_ref(&f.target));
            f.port.close();
            assert_eq!(f.invalidated.borrow().len(), 1);
            refused(f.answer("yes").await, LiveInputState::Expired);
            assert_eq!(f.owner.answers(), []);
        }
    });
}

#[test]
fn checks_cancellation_again_after_asynchronous_authorization() {
    local(async {
        let f = Fixture::new();
        let abort = f.abort.clone();
        let authority = Authority::new(move |_, _| {
            abort.abort_default();
            async { Ok(()) }
        });
        assert!(f.answer_as("yes", authority).await.unwrap_err().is(ErrorCode::RunState));
        assert_eq!(f.result.await.unwrap(), None);
        assert_eq!(f.owner.answers(), []);
    });
}

#[test]
fn a_restarted_daemon_cannot_deliver_or_replay_an_old_approval() {
    local(async {
        let f = Fixture::new();
        let restarted = LiveHumanInput::new("next-boot").unwrap();
        let authority = Authority::yes();
        let result = restarted.answer(answer(&f.target, "yes"), &*authority, None).await;
        refused(result, LiveInputState::OwnerUnavailable);
        f.port.close();
        assert_eq!(f.result.clone().await.unwrap(), None);
        refused(f.answer("yes").await, LiveInputState::Expired);
        assert!(LiveHumanInput::new("").is_err());
    });
}

#[test]
fn reads_do_not_settle_the_callback_and_a_retry_has_a_new_identity() {
    local(async {
        let (f, retry) = (asked(|_| {}).await, asked(|_| {}).await);
        assert_eq!(f.state(), LiveInputState::Pending);
        assert_eq!(f.state(), LiveInputState::Pending);
        assert_ne!(retry.target.request_id, f.target.request_id);
        let authority = Authority::yes();
        let result = retry.port.answer(answer(&f.target, "yes"), &*authority, None).await;
        refused(result, LiveInputState::Expired);
        retry.answer("yes").await.unwrap();
        f.answer("yes").await.unwrap();
    });
}

#[test]
fn writes_standing_policy_after_acceptance_and_before_releasing_the_callback() {
    local(async {
        let f = Fixture::new();
        let order = Rc::new(RefCell::new(Vec::new()));
        let (delivered, result) = (order.clone(), f.result.clone());
        orrery_base::spawn(async move {
            result.await.unwrap();
            delivered.borrow_mut().push("delivered".to_owned());
        });
        let asked = order.clone();
        let authority = Authority::new(move |target, standing| {
            asked.borrow_mut().push(format!("{} {standing}", target.request_id));
            async { Ok(()) }
        });
        let write: Work<'_> = Box::new(|| {
            assert_eq!(f.owner.answers().len(), 1);
            order.borrow_mut().push("policy".to_owned());
            Box::pin(async { Ok(()) })
        });
        f.port
            .answer(standing(&f.target), &*authority, Some(write))
            .await
            .unwrap();
        settle().await;
        assert_eq!(*order.borrow(), ["request true", "request true", "policy", "delivered"]);
    });
}

#[test]
fn a_failed_standing_write_keeps_the_audit_parks_the_prompt_and_never_delivers_approval() {
    local(async {
        let f = Fixture::new();
        let pending = f.port.observation_revision();
        let write: Work<'_> = Box::new(|| Box::pin(async { Err(OrreryError::plain("disk full")) }));
        let result = f
            .port
            .answer(standing(&f.target), &*Authority::yes(), Some(write))
            .await;
        let error = result.unwrap_err();
        assert_eq!(
            error.message(),
            "answer recorded; standing permission failed; run must remain paused"
        );
        let details = json!({ "answerRecorded": true, "runId": "run", "requestId": "request" });
        assert_eq!(json!(error.details()), details);
        let parked = f.result.clone().await.unwrap_err();
        assert_eq!(parked.attached::<HumanInputPending>().unwrap().request_id, "request");
        assert_eq!(f.owner.answers().len(), 1);
        refused(f.answer("yes").await, LiveInputState::Expired);
        let removed = f.port.observation_revision();
        assert_ne!(removed, pending);
        f.abort.abort_default();
        assert_eq!(f.port.observation_revision(), removed);
        assert_eq!(*f.invalidated.borrow(), std::slice::from_ref(&f.target));
    });
}

#[test]
fn still_parks_durable_workflow_gates_and_cancels_unsupported_transports() {
    local(async {
        let f = Fixture::new();
        let ask = async |change: fn(&mut HumanInputQuery)| f.port.ask(f.changed(change)).unwrap().await;
        let parked = ask(|query| query.kind = HumanInputKind::Decision).await;
        assert!(parked.unwrap_err().attached::<HumanInputPending>().is_some());
        assert_eq!(ask(|query| query.live = RefCell::default()).await.unwrap(), None);
        f.port.close();
        assert_eq!(f.result.await.unwrap(), None);
    });
}

#[test]
fn publishes_a_registered_callback_but_waits_for_durable_opening_before_accepting() {
    local(async {
        let (port, owner) = (Rc::new(LiveHumanInput::new("boot").unwrap()), Rc::new(Owner::default()));
        let opened = Rc::new(RefCell::new(Vec::new()));
        let accepted = Rc::new(RefCell::new(None));
        let emit = {
            let (port, owner, opened, accepted) = (port.clone(), owner.clone(), opened.clone(), accepted.clone());
            move |event: EventDraft| -> LocalBoxFuture<'static, Result<OrreryEvent>> {
                opened.borrow_mut().push(event.event_type().as_str());
                let (port, owner, accepted) = (port.clone(), owner.clone(), accepted.clone());
                Box::pin(async move {
                    if let OrreryEventPayload::HumanRequested(request) = &event.payload {
                        let target = target(&request.request_id);
                        assert_eq!(port.inspect(&target), LiveInputState::Pending);
                        let port = port.clone();
                        *accepted.borrow_mut() = Some(Promise::spawn(async move {
                            port.answer(answer(&target, "yes"), &*Authority::yes(), None).await
                        }));
                        settle().await;
                        assert_eq!(owner.answers(), []);
                    }
                    Ok(event.for_run("run").into_event("evt", 1, ""))
                })
            }
        };
        let result = ask(&port, &owner, AbortController::new().signal(), emit, |_| {});
        assert_eq!(result.await.unwrap().as_deref(), Some("yes"));
        let accepted = accepted.take().unwrap().await;
        assert_eq!(accepted.unwrap(), LiveAnswered { delivered: true });
        assert_eq!(*opened.borrow(), ["human.requested", "step.waiting"]);
        assert_eq!(owner.answers().len(), 1);
        assert_eq!(port.pending_count(), 0);
    });
}

#[test]
fn failed_publication_removes_its_callback_without_recording_an_answer() {
    local(async {
        let (port, owner) = (Rc::new(LiveHumanInput::new("boot").unwrap()), Rc::new(Owner::default()));
        let emit = |_| -> LocalBoxFuture<'static, Result<OrreryEvent>> {
            Box::pin(async { Err(OrreryError::plain("disk full")) })
        };
        let result = ask(&port, &owner, AbortController::new().signal(), emit, |_| {});
        failed(result.await, "disk full");
        assert_eq!(port.pending_count(), 0);
        assert_eq!(owner.answers(), []);
    });
}

#[test]
fn does_not_retry_an_identity_when_its_answer_append_reports_an_uncertain_failure() {
    local(async {
        let f = Fixture::new();
        let pending = f.port.observation_revision();
        let accepting = Rc::new(RefCell::new(String::new()));
        let (port, seen) = (f.port.clone(), accepting.clone());
        *f.owner.on_emit.borrow_mut() = Some(Box::new(move || {
            *seen.borrow_mut() = port.observation_revision();
            Err(OrreryError::plain("append completion unknown"))
        }));
        let written = Cell::new(false);
        let write: Work<'_> = Box::new(|| {
            written.set(true);
            Box::pin(async { Ok(()) })
        });
        let result = f
            .port
            .answer(standing(&f.target), &*Authority::yes(), Some(write))
            .await;
        failed(result, "append completion unknown");
        failed(f.result.clone().await, "append completion unknown");
        assert!(!written.get());
        refused(f.answer("yes").await, LiveInputState::Expired);
        assert_ne!(*accepting.borrow(), pending);
        assert_ne!(f.port.observation_revision(), *accepting.borrow());
        assert_eq!(*f.invalidated.borrow(), std::slice::from_ref(&f.target));
    });
}

#[test]
fn an_answer_that_was_delivered_still_fails_when_the_leases_final_acknowledgement_is_lost() {
    local(async {
        for lost in [false, true] {
            let f = Fixture::new();
            let gate = Gate::new();
            let held = gate.clone();
            *f.owner.acknowledge.borrow_mut() = Some(Box::new(move || {
                let held = held.clone();
                Box::pin(async move {
                    held.entered.resolve(());
                    held.resume.promise().await;
                    if lost {
                        return Err(OrreryError::plain("outer lease acknowledgement lost"));
                    }
                    Ok(())
                })
            }));
            let answering = f.answering(Authority::yes());
            gate.entered.promise().await;
            // The asker has its answer, but who gave it is not told so before the lease says it held.
            assert_eq!(f.result.clone().await.unwrap().as_deref(), Some("yes"));
            settle().await;
            assert!(!answering.is_settled());
            gate.resume.resolve(());
            let answered = answering.await;
            if lost {
                failed(answered, "outer lease acknowledgement lost");
            } else {
                assert_eq!(answered.unwrap(), LiveAnswered { delivered: true });
            }
            // Either way the answer is recorded once and the question takes no other.
            refused(f.answer("no").await, LiveInputState::Expired);
            assert_eq!(f.owner.answers().len(), 1);
            assert_eq!(*f.invalidated.borrow(), []);
        }
    });
}

#[test]
fn ending_an_observer_expires_nothing() {
    local(async {
        let f = Fixture::new();
        let seen = Rc::new(Cell::new(0));
        let count = seen.clone();
        f.port.on_invalidated(move |_| count.set(count.get() + 1)).end();
        assert_eq!(f.state(), LiveInputState::Pending);
        f.port.close();
        assert_eq!(f.result.await.unwrap(), None);
        assert_eq!(seen.get(), 0);
        assert_eq!(f.owner.answers(), []);
    });
}

#[test]
fn a_revision_belongs_to_one_port() {
    local(async {
        let (first, replacement) = (Fixture::new(), Fixture::new());
        let revision = first.port.observation_revision();
        assert_ne!(revision, first.empty_revision);
        assert!(revision.contains(first.port.instance_id()));
        assert_ne!(first.empty_revision, replacement.empty_revision);
        assert_ne!(revision, replacement.port.observation_revision());
        assert_eq!(first.state(), LiveInputState::Pending);
        assert!(first.port.records_answer(&first.query));
        assert_eq!(first.port.observation_revision(), revision);
    });
}

#[test]
fn the_revision_changes_when_an_answer_is_accepted_and_when_it_is_delivered() {
    local(async {
        let f = Fixture::new();
        let gate = Gate::new();
        let pending = f.port.observation_revision();
        let answer = f.answering(gate.authority(Ok(())));
        gate.entered.promise().await;
        let accepting = f.port.observation_revision();
        assert_eq!(f.state(), LiveInputState::Accepting);
        assert_ne!(accepting, pending);
        assert_eq!(*f.owner.writes.borrow(), []);
        refused(f.answer("yes").await, LiveInputState::Accepting);
        assert_eq!(f.port.observation_revision(), accepting);
        gate.resume.resolve(());
        assert_eq!(answer.await.unwrap(), LiveAnswered { delivered: true });
        assert_eq!(f.result.clone().await.unwrap().as_deref(), Some("yes"));
        assert_eq!(f.state(), LiveInputState::Expired);
        let expired = f.port.observation_revision();
        assert!(expired != accepting && expired != pending);
        assert_eq!(*f.invalidated.borrow(), []);
        refused(f.answer("yes").await, LiveInputState::Expired);
        assert_eq!(f.port.observation_revision(), expired);
    });
}

#[test]
fn a_refused_responder_does_not_bring_the_pending_revision_back() {
    local(async {
        let f = Fixture::new();
        let gate = Gate::new();
        let pending = f.port.observation_revision();
        let answer = f.answering(gate.authority(Err(OrreryError::plain("authority revoked while waiting"))));
        gate.entered.promise().await;
        let accepting = f.port.observation_revision();
        gate.resume.resolve(());
        failed(answer.await, "authority revoked while waiting");
        assert_eq!(f.state(), LiveInputState::Pending);
        let again = f.port.observation_revision();
        assert!(again != pending && again != accepting);
        assert_eq!(*f.invalidated.borrow(), []);
        assert_eq!(*f.owner.writes.borrow(), []);
        f.answer("yes").await.unwrap();
        assert_eq!(f.result.await.unwrap().as_deref(), Some("yes"));
    });
}

#[test]
fn the_revision_changes_before_abort_observers_run_and_once_for_each_removal() {
    local(async {
        for run_aborts in [false, true] {
            let f = Fixture::new();
            let pending = f.port.observation_revision();
            let seen = Rc::new(RefCell::new(Vec::new()));
            let (port, seen_there) = (f.port.clone(), seen.clone());
            let observer = move |target: &LiveDecisionTarget| {
                assert_eq!(port.inspect(target), LiveInputState::Expired);
                seen_there.borrow_mut().push(port.observation_revision());
            };
            let _observing = f.port.on_invalidated(observer);
            (if run_aborts { &f.run_abort } else { &f.abort }).abort_default();
            assert_eq!(f.result.await.unwrap(), None);
            let removed = f.port.observation_revision();
            assert_eq!(*seen.borrow(), std::slice::from_ref(&removed));
            assert_ne!(removed, pending);
            f.abort.abort_default();
            f.run_abort.abort_default();
            assert_eq!(f.port.observation_revision(), removed);
        }
    });
}

#[test]
fn an_accepting_answer_that_unwinds_after_its_callback_ended_changes_nothing() {
    local(async {
        let f = Fixture::new();
        let gate = Gate::new();
        let answer = f.answering(gate.authority(Ok(())));
        gate.entered.promise().await;
        let accepting = f.port.observation_revision();
        f.abort.abort_default();
        assert_eq!(f.result.await.unwrap(), None);
        let removed = f.port.observation_revision();
        assert_ne!(removed, accepting);
        gate.resume.resolve(());
        refused(answer.await, LiveInputState::Expired);
        assert_eq!(f.port.observation_revision(), removed);
        assert_eq!(*f.owner.writes.borrow(), []);
    });
}

#[test]
fn shutdown_removes_each_callback_once() {
    local(async {
        let f = Fixture::new();
        let second = f
            .port
            .ask(f.changed(|query| query.request_id = "second".to_owned()))
            .unwrap();
        assert_eq!(f.port.pending_count(), 2);
        let mut revisions = std::collections::HashSet::from([f.port.observation_revision()]);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let (port, seen_there) = (f.port.clone(), seen.clone());
        let _observing = f
            .port
            .on_invalidated(move |_| seen_there.borrow_mut().push(port.observation_revision()));
        f.port.close();
        assert_eq!(f.result.clone().await.unwrap(), None);
        assert_eq!(second.await.unwrap(), None);
        revisions.extend(seen.borrow().iter().cloned());
        assert_eq!((seen.borrow().len(), revisions.len()), (2, 3));
        let closed = f.port.observation_revision();
        f.port.close();
        f.abort.abort_default();
        let late = f.port.ask(f.changed(|query| query.request_id = "late".to_owned()));
        assert_eq!(late.unwrap().await.unwrap(), None);
        assert_eq!(f.port.observation_revision(), closed);
        assert_eq!(seen.borrow().len(), 2);

        let empty = LiveHumanInput::new("boot").unwrap();
        let open = empty.observation_revision();
        empty.close();
        let closed = empty.observation_revision();
        assert_ne!(closed, open);
        assert!(!empty.available());
        empty.close();
        assert_eq!(empty.observation_revision(), closed);
    });
}

#[test]
fn a_refused_registration_or_answer_does_not_change_the_revision() {
    local(async {
        let f = Fixture::new();
        let revision = f.port.observation_revision();
        let ask = async |query| f.port.ask(query).unwrap().await;
        refused(ask(f.query.clone()).await, LiveInputState::Accepting);
        assert!(
            ask(f.changed(|query| query.kind = HumanInputKind::Decision))
                .await
                .is_err()
        );
        assert_eq!(
            ask(f.changed(|query| query.live = RefCell::default())).await.unwrap(),
            None
        );
        let aborted = AbortController::new();
        aborted.abort_default();
        let query = f.changed(|query| query.signal = Some(aborted.signal()));
        assert_eq!(ask(query).await.unwrap(), None);
        let query = f.changed(|query| {
            let live = query.live.get_mut().as_mut().unwrap();
            live.identity.instance_id = "elsewhere".to_owned();
        });
        refused(ask(query).await, LiveInputState::OwnerUnavailable);
        assert!(f.answer("unknown").await.unwrap_err().is(ErrorCode::RunState));
        let result = f.port.answer(standing(&f.target), &*Authority::yes(), None).await;
        assert!(result.unwrap_err().is(ErrorCode::NotSupported));
        let refusing = Authority::new(async |_, _| Err(OrreryError::plain("not authorized")));
        failed(f.answer_as("yes", refusing).await, "not authorized");
        assert_eq!(f.port.observation_revision(), revision);
        assert_eq!(f.state(), LiveInputState::Pending);
        assert_eq!(*f.owner.writes.borrow(), []);
    });
}

#[test]
fn the_note_goes_to_the_asker_and_the_log_with_a_delivered_answer() {
    local(async {
        let notes = Rc::new(RefCell::new(Vec::new()));
        let noted = |kind: &'static str| -> Rc<dyn Fn(&str)> {
            let notes = notes.clone();
            Rc::new(move |note: &str| notes.borrow_mut().push(format!("{kind}: {note}")))
        };
        let note = |asked: &mut AskHumanInput<'static>| {
            asked.on_note = Some(noted("session"));
            asked.on_answer_note = Some(noted("asker"));
        };
        let with_note = |f: &Fixture| LiveAnswer {
            note: Some("use make clean instead".to_owned()),
            ..answer(&f.target, "no")
        };
        let authority = Authority::yes();
        let f = asked(note).await;
        f.port.answer(with_note(&f), &*authority, None).await.unwrap();
        assert_eq!(
            *notes.borrow(),
            ["session: use make clean instead"],
            "before the answer arrives"
        );
        assert_eq!(f.result.clone().await.unwrap().as_deref(), Some("no"));
        assert_eq!(notes.borrow_mut().split_off(1), ["asker: use make clean instead"]);
        assert_eq!(f.owner.answers()[0].note.as_deref(), Some("use make clean instead"));

        notes.borrow_mut().clear();
        let f = asked(note).await;
        f.answer("no").await.unwrap();
        assert_eq!(f.result.clone().await.unwrap().as_deref(), Some("no"));
        let f = asked(note).await;
        f.abort.abort_default();
        let late = f.port.answer(with_note(&f), &*authority, None).await;
        refused(late, LiveInputState::Expired);
        assert_eq!(f.result.clone().await.unwrap(), None);
        assert_eq!(*notes.borrow(), Vec::<String>::new());
    });
}

fn form() -> ElicitationForm {
    serde_json::from_value(json!({
        "message": "Which database?",
        "fields": [{
            "key": "db",
            "kind": "choice",
            "required": true,
            "options": [{ "value": "pg", "label": "Postgres" }, { "value": "sqlite", "label": "SQLite" }],
        }],
    }))
    .unwrap()
}

#[test]
fn an_agents_question_takes_only_an_answer_that_fits_its_form() {
    local(async {
        let question = |query: &mut HumanInputQuery| {
            query.kind = HumanInputKind::Question;
            query.options = Vec::new();
            query.elicitation = Some(form());
        };
        let accept = |content| json!({ "action": "accept", "content": content }).to_string();
        for good in [accept(json!({ "db": "pg" })), ELICITATION_DECLINE.to_owned()] {
            let f = Fixture::with(question);
            assert!(f.port.records_answer(&f.query));
            let refusals = [
                "Postgres".to_owned(),
                accept(json!({ "db": "mysql" })),
                accept(json!({})),
            ];
            for bad in refusals {
                assert!(f.answer(&bad).await.unwrap_err().is(ErrorCode::RunState), "{bad}");
                assert_eq!(f.state(), LiveInputState::Pending);
            }
            let write: Work<'_> = Box::new(|| Box::pin(async { Ok(()) }));
            let command = LiveAnswer {
                standing: true,
                ..answer(&f.target, ELICITATION_DECLINE)
            };
            let result = f.port.answer(command, &*Authority::yes(), Some(write)).await;
            assert!(result.unwrap_err().is(ErrorCode::NotSupported));
            assert_eq!(f.owner.answers(), []);
            f.answer(&good).await.unwrap();
            assert_eq!(f.result.clone().await.unwrap(), Some(good.clone()));
            assert_eq!(f.owner.answers()[0].answer, good);
        }
        // Never parked, and never answered by an unattended run.
        let f = Fixture::with(question);
        for port in [
            Rc::new(PausingHumanInput) as Rc<dyn HumanInputPort>,
            auto_human_input(Some("pg".to_owned())),
        ] {
            assert_eq!(port.ask(f.query.clone()).unwrap().await.unwrap(), None);
        }
        // A workflow's own question still parks, as before.
        let gate = f.changed(|query| query.elicitation = None);
        let parked = PausingHumanInput.ask(gate).unwrap().await.unwrap_err();
        assert!(parked.is(ErrorCode::HumanInputPending));
    });
}

#[test]
fn a_question_counts_as_activity_until_it_is_settled() {
    struct Activity {
        open: Rc<Cell<i32>>,
        closed: Cell<bool>,
    }
    impl ExecutionActivity for Activity {
        fn enter(&self, reason: ExecutionActivityReason, new_admission: bool) -> Result<Subscription> {
            assert_eq!((reason, new_admission), (ExecutionActivityReason::Callback, false));
            if self.closed.get() {
                return Err(OrreryError::plain("draining"));
            }
            self.open.set(self.open.get() + 1);
            let open = self.open.clone();
            Ok(Subscription::new(move || open.set(open.get() - 1)))
        }
    }
    local(async {
        let f = Fixture::new();
        let (open, closed) = (Rc::new(Cell::new(0)), Cell::new(false));
        let activity = Rc::new(Activity {
            open: open.clone(),
            closed,
        });
        f.port.set_runtime_activity(activity.clone());
        let second = f.changed(|query| query.request_id = "second".to_owned());
        let result = f.port.ask(second).unwrap();
        assert_eq!(open.get(), 1);
        let authority = Authority::yes();
        let command = answer(&target("second"), "yes");
        f.port.answer(command, &*authority, None).await.unwrap();
        assert_eq!(result.await.unwrap().as_deref(), Some("yes"));
        assert_eq!(open.get(), 0);
        activity.closed.set(true);
        // Nothing is asked and nothing is recorded once the daemon drains.
        let emit = f.owner.emit();
        let refused = ask(&f.port, &f.owner, f.abort.signal(), emit, |_| {});
        failed(finish(refused).await, "draining");
        assert_eq!(f.owner.writes.borrow().len(), 1);
    });
}
