//! The `peers` session toolset and its shim's token (#1855): a call speaks for the token's participant
//! at its generation, is tied to the turn live when it arrived, and writes nothing once either is
//! over. These follow the toolset's own cases of packages/daemon/test/session-tokens-1855.test.ts,
//! through the server's `session_rpc` where the endpoint matters. Synthetic tokens and participants
//! only.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::session_tokens::{
    SessionTokenHooks, SessionTokenIssue, SessionTokenOptions, SessionTokenRequest, SessionTokenRevocation,
    SessionTokenStore, SessionToolset, SessionToolsets, SubjectRevocation,
};
use orrery_base::{AbortController, AbortSignal, Clock, FakeClock, Json, Promise, Resolver, Result, json};
use orrery_core::peers::{
    PeerAdvance, PeerCaller, PeerScopeState, PeerSendInput, PeerService, derived_peer_idempotency_key,
    peer_run_scope_id,
};
use orrery_guards::peer_tools::{
    InboxAckResult, InboxReadResult, InboxWaitResult, PeerSendResult, PeerToolBinding, PeerToolCallContext,
    PeerToolHandlers, PeerToolOutcome, PeerToolRefusalCode, PeersListResult, peer_refusal,
};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::generated::peers_tools::{InboxAckArgs, InboxReadArgs, InboxWaitArgs, PeerSendArgs, PeersListArgs};
use orrery_model::{PeerAction, PeerAttempt, PeerCloseReason, PeerDeliveryMode, PeerErrorCode, PeerEvent};
use orrery_peers::{
    JournalPeerService, JournalPeerServiceOptions, PeerLifecycleEvent, PeerLifecycleKind, PeerShimLaunch, PeerStepSeat,
};
use orrery_protocol::ProtocolFault;
use orrery_protocol::generated::peers::PEERS_TOOL_CALL_METHOD;
use orrery_protocol::generated::session_tools::{
    SESSION_DAEMON_URL_ENV, SESSION_TOKEN_ENV, SESSION_TOOLS_LIST_METHOD, SessionToolCallParams, SessionToolCallResult,
};
use orrery_protocol::session_tools::SessionToolsetName;
use orrery_server::SessionRpcOptions;
use orrery_server::session_rpc::session_rpc;
use orrery_store::{InMemoryMailboxJournal, MailboxAppendOptions, MailboxAppendResult, MailboxDecide, MailboxJournal};
use orrery_testkit::{local, local_paused, settle};
use orrery_ui::peers_toolset::{
    PeerShimLauncherOptions, PeersToolsetOptions, peer_binding_of, peer_participant_subject, peer_shim_launcher,
    peer_token_lifecycle, peers_toolset,
};
use pretty_assertions::assert_eq;

use crate::peer_support::registration;

const ROOT: &str = "run_ROOT";
const SECRET_RESULT: &str = "for the turn that asked only";
/// 2026-12-10T00:00:00Z.
const NOW: i64 = 1_796_860_800_000;

fn binding() -> PeerToolBinding {
    PeerToolBinding {
        scope_id: peer_run_scope_id(ROOT),
        participant_id: "ppt_0000000000000000000000000A".to_owned(),
        generation: 2,
        run_id: ROOT.to_owned(),
        step_run_id: "step_2".to_owned(),
        delegation_id: "step_1".to_owned(),
    }
}

fn issue(tokens: &SessionTokenStore, binding: &PeerToolBinding, can: &[PeerAction]) -> SessionTokenIssue {
    let request = SessionTokenRequest {
        toolset: SessionToolsetName::Peers,
        subject: peer_participant_subject(binding, can),
        pending: false,
    };
    tokens.issue(request).unwrap()
}

/// Whether the token is one the `peers` toolset takes now.
fn is_taken(tokens: &SessionTokenStore, secret: &str) -> bool {
    let verified = tokens.verify(secret, SessionToolsetName::Peers, false);
    if let Err(error) = &verified {
        assert_eq!(ProtocolFault::of(error).unwrap().code.as_str(), "AUTH_INVALID");
    }
    verified.is_ok()
}

/// Notes each call, and answers a read once the test lets it. A send goes to `service`.
#[derive(Default)]
struct Handlers {
    calls: RefCell<Vec<PeerToolCallContext>>,
    /// What the reads wait for, the first read's first.
    answers: RefCell<Vec<Promise<()>>>,
    /// The notice of an answer to a read.
    says: String,
    service: Option<JournalPeerService>,
}

impl Handlers {
    fn turns(&self) -> Vec<Option<String>> {
        self.calls.borrow().iter().map(|call| call.turn_id.clone()).collect()
    }
}

#[async_trait(?Send)]
impl PeerToolHandlers for Handlers {
    async fn peers_list(&self, _: PeersListArgs, _: PeerToolCallContext) -> PeerToolOutcome<PeersListResult> {
        unimplemented!()
    }
    async fn peer_send(&self, args: PeerSendArgs, context: PeerToolCallContext) -> PeerToolOutcome<PeerSendResult> {
        let from = context.binding.clone().unwrap();
        let caller = PeerCaller {
            scope_id: from.scope_id,
            participant_id: from.participant_id,
            generation: from.generation,
        };
        let key = &context.tool_call_id;
        let input = PeerSendInput {
            to: args.to,
            body: args.body,
            idempotency_key: derived_peer_idempotency_key(&caller.participant_id, caller.generation, key, None),
            ..PeerSendInput::default()
        };
        self.calls.borrow_mut().push(context);
        match self.service.as_ref().unwrap().send(&caller, input).await {
            Ok(sent) => Ok(PeerSendResult {
                message_id: sent.message_id,
                accepted: true,
                replayed: sent.replayed,
                recipients: 1,
                expires_at: sent.expires_at,
                steer: None,
            }),
            Err(_) => Err(peer_refusal(
                PeerToolRefusalCode::Peer(PeerErrorCode::PeerUnavailable),
                None,
            )),
        }
    }
    async fn inbox_read(&self, _: InboxReadArgs, context: PeerToolCallContext) -> PeerToolOutcome<InboxReadResult> {
        let call = self.calls.borrow().len();
        self.calls.borrow_mut().push(context);
        let answer = self.answers.borrow().get(call).cloned();
        if let Some(answer) = answer {
            answer.await;
        }
        Ok(InboxReadResult {
            notice: self.says.clone(),
            messages: Vec::new(),
            remaining: 0,
            receipt: None,
        })
    }
    async fn inbox_wait(&self, _: InboxWaitArgs, _: PeerToolCallContext) -> PeerToolOutcome<InboxWaitResult> {
        unimplemented!()
    }
    async fn inbox_ack(&self, _: InboxAckArgs, _: PeerToolCallContext) -> PeerToolOutcome<InboxAckResult> {
        unimplemented!()
    }
}

/// The step's live turn, as a test sets it.
type Turn = Rc<RefCell<Option<String>>>;

fn turn(id: &str) -> Turn {
    Rc::new(RefCell::new(Some(id.to_owned())))
}

fn toolset(handlers: &Rc<Handlers>, turn: &Turn) -> Rc<dyn SessionToolset> {
    let (handlers, turn): (Rc<dyn PeerToolHandlers>, _) = (handlers.clone(), turn.clone());
    peers_toolset(PeersToolsetOptions {
        handlers: Rc::new(move |_| Some(handlers.clone())),
        turn_id: Rc::new(move |_| turn.borrow().clone()),
    })
}

fn params(tool: &str, call_id: &str, arguments: Json) -> Json {
    json!({ "tool": tool, "callId": call_id, "arguments": arguments })
}

/// A call of the toolset itself, on a token that stays live.
async fn call(
    toolset: &Rc<dyn SessionToolset>,
    issued: &SessionTokenIssue,
    call: Json,
    signal: &AbortSignal,
) -> SessionToolCallResult {
    let call: SessionToolCallParams = from_value(call).unwrap();
    (toolset.call(&issued.claims, call, signal, Rc::new(|| true)))
        .await
        .unwrap()
}

// describe("POST /session-rpc")

#[test]
fn lists_the_tools_the_participants_grant_allows_and_calls_them_as_the_tokens_participant() {
    local(async {
        let tokens = SessionTokenStore::new(SessionTokenOptions::default());
        let issued = issue(&tokens, &binding(), &[PeerAction::Receive, PeerAction::Send]);
        assert_eq!(peer_binding_of(&issued.claims), Some(binding()));
        let handlers = Rc::new(Handlers::default());
        let toolset = toolset(&handlers, &turn("turn-1"));
        let live = AbortSignal::never();
        let listed = toolset.list(&issued.claims, &live).await.unwrap();
        let listed: Vec<_> = listed.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(listed, ["peer_send", "inbox_read", "inbox_wait", "inbox_ack"]);

        let read = call(&toolset, &issued, params("inbox_read", "c1", json!({})), &live).await;
        assert!(!read.is_error, "{}", read.text);
        {
            let calls = handlers.calls.borrow();
            assert_eq!(calls[0].binding, Some(binding()));
            assert_eq!(calls[0].turn_id.as_deref(), Some("turn-1"));
            assert!(calls[0].tool_call_id.ends_with(":c1"));
        }
        // Outside the grant, unknown or malformed: a tool error, and the handler is never called.
        for (tool, arguments, code) in [
            (
                "peers_list",
                json!({}),
                PeerToolRefusalCode::Peer(PeerErrorCode::PeerForbidden),
            ),
            // The grant is asked before the arguments are looked at.
            (
                "peers_list",
                json!({ "not": "checked" }),
                PeerToolRefusalCode::Peer(PeerErrorCode::PeerForbidden),
            ),
            (
                "peers_steal",
                json!({}),
                PeerToolRefusalCode::Peer(PeerErrorCode::PeerForbidden),
            ),
            ("peer_send", json!({ "to": "nobody" }), PeerToolRefusalCode::BadInput),
        ] {
            let refused = call(&toolset, &issued, params(tool, "c2", arguments), &live).await;
            assert!(refused.is_error);
            assert_eq!(refused.text, peer_refusal(code, None).text);
        }
        assert_eq!(handlers.calls.borrow().len(), 1);
    });
}

#[test]
fn passes_no_turn_when_the_step_has_none_running_so_the_handlers_refuse() {
    local(async {
        let tokens = SessionTokenStore::new(SessionTokenOptions::default());
        let issued = issue(&tokens, &binding(), &[PeerAction::Receive]);
        let handlers = Rc::new(Handlers::default());
        let toolset = toolset(&handlers, &Turn::default());
        call(
            &toolset,
            &issued,
            params("inbox_read", "c", json!({})),
            &AbortSignal::never(),
        )
        .await;
        assert_eq!(handlers.turns(), [None]);
    });
}

/// Not a case of the TypeScript suite this file follows: whose handlers a call gets.
#[test]
fn refuses_a_call_whose_step_holds_no_session_here_and_a_token_that_names_no_participant() {
    local(async {
        let tokens = SessionTokenStore::new(SessionTokenOptions::default());
        let toolset = peers_toolset(PeersToolsetOptions {
            handlers: Rc::new(|_| None),
            turn_id: Rc::new(|_| Some("turn-1".to_owned())),
        });
        let live = AbortSignal::never();
        let issued = issue(&tokens, &binding(), &[PeerAction::Receive]);
        let refused = call(&toolset, &issued, params("inbox_read", "c", json!({})), &live).await;
        assert_eq!(refused.text, peer_refusal(PeerToolRefusalCode::NoTurn, None).text);
        assert!(refused.is_error);

        // A subject without the whole binding: no tool is listed, and none is called.
        let nowhere = PeerToolBinding {
            scope_id: String::new(),
            ..binding()
        };
        let issued = issue(&tokens, &nowhere, &[PeerAction::Receive]);
        assert_eq!(toolset.list(&issued.claims, &live).await.unwrap().len(), 0);
        let refused = call(&toolset, &issued, params("inbox_read", "c", json!({})), &live).await;
        assert_eq!(
            refused.text,
            peer_refusal(PeerToolRefusalCode::NotParticipant, None).text
        );
    });
}

// describe("SessionTokenStore")

#[test]
fn revokes_a_participants_older_generations_when_it_advances_and_all_of_them_when_it_closes() {
    local(async {
        let revoked = Rc::<RefCell<Vec<(i64, SessionTokenRevocation)>>>::default();
        let notes = revoked.clone();
        let tokens = Rc::new(SessionTokenStore::new(SessionTokenOptions {
            hooks: SessionTokenHooks {
                on_revoke: Some(Rc::new(move |claims, reason| {
                    notes.borrow_mut().push((claims.subject.generation, reason));
                })),
                ..SessionTokenHooks::default()
            },
            ..SessionTokenOptions::default()
        }));
        let journal = InMemoryMailboxJournal::new(orrery_base::system_clock());
        let mut options = JournalPeerServiceOptions::new(Rc::new(journal));
        options.on_lifecycle = Some(peer_token_lifecycle(tokens.clone()));
        let service = JournalPeerService::new(options);
        let participant = service.register(registration(ROOT, ROOT, "api")).await.unwrap();
        let at = |generation| {
            let binding = PeerToolBinding {
                participant_id: participant.participant_id.clone(),
                generation,
                ..binding()
            };
            issue(&tokens, &binding, &[PeerAction::Receive]).secret
        };
        let first = at(1);
        let advance = PeerAdvance {
            scope_id: participant.scope_id.clone(),
            participant_id: participant.participant_id.clone(),
            attempt: PeerAttempt::new("step_2".to_owned()),
            delivery_mode: PeerDeliveryMode::Checkpoint,
        };
        service.advance_generation(advance).await.unwrap();
        assert!(!is_taken(&tokens, &first));
        let second = at(2);
        assert!(is_taken(&tokens, &second));
        let closed = service.close(
            &participant.scope_id,
            &participant.participant_id,
            PeerCloseReason::StepCompleted,
        );
        closed.await.unwrap();
        assert!(!is_taken(&tokens, &second));
        assert_eq!(
            *revoked.borrow(),
            [
                (1, SessionTokenRevocation::GenerationAdvanced),
                (2, SessionTokenRevocation::SubjectEnded),
            ]
        );
    });
}

// describe("peerShimLauncher")

fn launcher(tokens: &Rc<SessionTokenStore>, endpoint: Option<&'static str>) -> PeerShimLauncherOptions {
    PeerShimLauncherOptions {
        tokens: tokens.clone(),
        endpoint: Rc::new(move || endpoint.map(str::to_owned)),
        command: "node".to_owned(),
        args: Vec::new(),
        env: IndexMap::new(),
    }
}

/// The launch for the participant's next session, which may `receive`.
async fn launch(options: PeerShimLauncherOptions) -> Option<Rc<dyn PeerShimLaunch>> {
    let seat = PeerStepSeat {
        binding: PeerToolBinding {
            generation: 0,
            ..binding()
        },
        can: vec![PeerAction::Receive],
        steer: false,
    };
    peer_shim_launcher(options).launch(seat).await.unwrap()
}

const ENDPOINT: Option<&str> = Some("http://127.0.0.1:1");

#[test]
fn starts_no_shim_before_the_daemon_listens() {
    local(async {
        let tokens = Rc::new(SessionTokenStore::new(SessionTokenOptions::default()));
        assert!(launch(launcher(&tokens, None)).await.is_none());
        assert_eq!(tokens.size(), 0);
    });
}

#[test]
fn issues_a_provisional_token_that_works_only_once_bound_to_the_generation_the_open_reserved() {
    local(async {
        let tokens = Rc::new(SessionTokenStore::new(SessionTokenOptions::default()));
        let launch = launch(launcher(&tokens, ENDPOINT)).await.unwrap();
        let secret = launch.env()[SESSION_TOKEN_ENV].clone();
        assert!(!is_taken(&tokens, &secret));
        let advanced = |generation| {
            peer_token_lifecycle(tokens.clone())(&PeerLifecycleEvent {
                kind: PeerLifecycleKind::Generation,
                scope_id: binding().scope_id,
                participant_id: binding().participant_id,
                generation,
            });
        };
        // An advance of the participant meanwhile does not revoke it: it names no generation yet.
        advanced(5);
        assert!(launch.bind(5));
        let claims = tokens.verify(&secret, SessionToolsetName::Peers, false).unwrap();
        assert_eq!(claims.subject.generation, 5);
        assert!(!launch.bind(6));
        // Bound, it is revoked as any other: the next generation ends it.
        advanced(6);
        assert!(!is_taken(&tokens, &secret));
    });
}

#[test]
fn lets_a_provisional_token_list_its_tools_and_nothing_else_which_the_session_takes_as_readiness() {
    local_paused(async {
        let tokens = Rc::new(SessionTokenStore::new(SessionTokenOptions::default()));
        let handlers = Rc::new(Handlers::default());
        let options = SessionRpcOptions {
            tokens: tokens.clone(),
            toolsets: SessionToolsets::from([(SessionToolsetName::Peers, toolset(&handlers, &turn("turn-1")))]),
            audit: None,
        };
        let bound = launch(launcher(&tokens, ENDPOINT)).await.unwrap();
        let secret = bound.env()[SESSION_TOKEN_ENV].clone();
        let request = async |method: &str, params: Json| {
            let request = json!({ "kind": "request", "id": 1, "method": method, "params": params });
            let answer = session_rpc(Some(&secret), &stringify(&request), &options, &AbortSignal::never()).await;
            (answer.status, to_value(&answer.body))
        };
        let read = || params("inbox_read", "c", json!({}));
        let served = {
            let launch = bound.clone();
            orrery_base::spawn(async move { launch.served(1_000).await.unwrap() })
        };
        // A call before the open bound it: refused as an unknown token, and the handler never runs.
        assert_eq!(request(PEERS_TOOL_CALL_METHOD, read()).await.0, 401);
        assert_eq!(handlers.calls.borrow().len(), 0);
        // A listing made with the token: allowed, and the readiness the session waits for (it shows
        // the bearer reached this endpoint, not which process held it).
        let (_, listed) = request(SESSION_TOOLS_LIST_METHOD, json!({})).await;
        assert_eq!(listed["result"]["tools"][0]["name"], "inbox_read");
        assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 3);
        assert!(served.await.unwrap());
        assert!(bound.served(0).await.unwrap());
        assert!(bound.bind(binding().generation));
        let (_, called) = request(PEERS_TOOL_CALL_METHOD, read()).await;
        assert_eq!(called["result"]["isError"], false, "{called}");
        assert_eq!(handlers.calls.borrow()[0].binding, Some(binding()));

        // Never listed: not confirmed within the wait; and revoked meanwhile: not confirmed either.
        let quiet = launch(launcher(&tokens, ENDPOINT)).await.unwrap();
        assert!(!quiet.served(500).await.unwrap());
        let dropped = {
            let quiet = quiet.clone();
            orrery_base::spawn(async move { quiet.served(10_000).await.unwrap() })
        };
        settle().await;
        quiet.release();
        assert!(!dropped.await.unwrap());
    });
}

#[test]
fn revokes_the_provisional_token_when_the_open_fails_or_is_cancelled() {
    local(async {
        let revoked = Rc::<RefCell<Vec<SessionTokenRevocation>>>::default();
        let notes = revoked.clone();
        let tokens = Rc::new(SessionTokenStore::new(SessionTokenOptions {
            hooks: SessionTokenHooks {
                on_revoke: Some(Rc::new(move |_, reason| notes.borrow_mut().push(reason))),
                ..SessionTokenHooks::default()
            },
            ..SessionTokenOptions::default()
        }));
        let launch = launch(launcher(&tokens, ENDPOINT)).await.unwrap();
        launch.release();
        launch.release();
        assert_eq!(tokens.size(), 0);
        assert_eq!(*revoked.borrow(), [SessionTokenRevocation::SubjectEnded]);
        assert!(!launch.bind(2));
    });
}

/// The runtime's own clock, which a paused test moves on.
struct RuntimeClock(tokio::time::Instant);

impl Clock for RuntimeClock {
    fn now(&self) -> i64 {
        NOW + i64::try_from(self.0.elapsed().as_millis()).unwrap()
    }
}

#[test]
fn keeps_the_token_alive_while_the_participant_holds_its_generation_and_lets_it_go_once_revoked() {
    local_paused(async {
        let tokens = Rc::new(SessionTokenStore::new(SessionTokenOptions {
            clock: Rc::new(RuntimeClock(tokio::time::Instant::now())),
            ttl_ms: 1_000,
            ..SessionTokenOptions::default()
        }));
        let launch = launch(launcher(&tokens, ENDPOINT)).await.unwrap();
        let secret = launch.env()[SESSION_TOKEN_ENV].clone();
        assert!(launch.bind(binding().generation));
        tokio::time::sleep(Duration::from_secs(5)).await;
        let claims = tokens.verify(&secret, SessionToolsetName::Peers, false).unwrap();
        tokens.revoke_subject(SubjectRevocation {
            kind: &claims.subject.kind,
            id: &claims.subject.id,
            below: None,
            reason: SessionTokenRevocation::SubjectEnded,
        });
        tokio::time::sleep(Duration::from_secs(5)).await;
        // `vi.getTimerCount()` is 0: with nothing left to wake it, only this test's task is alive.
        assert_eq!(tokio::runtime::Handle::current().metrics().num_alive_tasks(), 0);
        assert!(!is_taken(&tokens, &secret));
    });
}

#[test]
fn gives_the_stdio_server_a_token_for_the_seat_in_its_environment_only() {
    local(async {
        let tokens = Rc::new(SessionTokenStore::new(SessionTokenOptions::default()));
        let options = PeerShimLauncherOptions {
            command: "/usr/bin/orrery".to_owned(),
            args: vec!["--quiet".to_owned()],
            env: IndexMap::from([("ORRERY_EXPERIMENTAL".to_owned(), "peer-collaboration".to_owned())]),
            ..launcher(&tokens, ENDPOINT)
        };
        let launch = launch(options).await.unwrap();
        assert!(launch.bind(binding().generation));
        assert_eq!(launch.command(), "/usr/bin/orrery");
        assert_eq!(launch.args(), ["--quiet", "mcp", "--toolset", "peers"]);
        assert_eq!(launch.env()[SESSION_DAEMON_URL_ENV], "http://127.0.0.1:1");
        assert_eq!(launch.env()["ORRERY_EXPERIMENTAL"], "peer-collaboration");
        let secret = &launch.env()[SESSION_TOKEN_ENV];
        assert!(secret.starts_with("orsess1."));
        // The token is in the environment only, never on the command line.
        assert!(!launch.args().join(" ").contains(secret));
        let claims = tokens.verify(secret, SessionToolsetName::Peers, false).unwrap();
        assert_eq!(
            claims.subject,
            peer_participant_subject(&binding(), &[PeerAction::Receive])
        );
    });
}

// describe("a call in flight when its authority ends") and "a shim call and the step's live turn (#1855)"

#[test]
fn answers_a_peer_call_only_to_the_turn_that_asked_a_read_pending_across_a_turn_change_discloses_nothing() {
    local(async {
        let tokens = SessionTokenStore::new(SessionTokenOptions::default());
        let issued = Rc::new(issue(&tokens, &binding(), &[PeerAction::Receive]));
        let (first, answer_first) = Promise::with_resolver();
        let (second, answer_second) = Promise::with_resolver();
        let handlers = Rc::new(Handlers {
            answers: RefCell::new(vec![first, second]),
            says: SECRET_RESULT.to_owned(),
            ..Handlers::default()
        });
        let turn = turn("turn-a");
        let toolset = toolset(&handlers, &turn);
        let read = |call_id: &str| {
            let (toolset, issued, params) = (
                toolset.clone(),
                issued.clone(),
                params("inbox_read", call_id, json!({})),
            );
            Promise::spawn(async move { Rc::new(call(&toolset, &issued, params, &AbortSignal::never()).await) })
        };
        let delayed = read("c1");
        settle().await;
        // The turn ends, and the next one starts, before the read returns.
        turn.replace(Some("turn-b".to_owned()));
        let fresh = read("c2");
        settle().await;
        let turns = ["turn-a", "turn-b"].map(|turn| Some(turn.to_owned()));
        assert_eq!(handlers.turns(), turns);
        answer_first.resolve(());
        answer_second.resolve(());
        let (late, current) = (delayed.await, fresh.await);
        assert!(late.is_error);
        assert!(!late.text.contains(SECRET_RESULT));
        assert!(!current.is_error);
        assert!(current.text.contains(SECRET_RESULT));

        // An aborted fence stops the call before the handler runs.
        let aborted = AbortController::new();
        aborted.abort_default();
        let read = params("inbox_read", "d", json!({}));
        let refused = call(&toolset, &issued, read, &aborted.signal()).await;
        assert!(refused.is_error);
        let gone = PeerToolRefusalCode::Peer(PeerErrorCode::PeerTokenInvalid);
        assert_eq!(refused.text, peer_refusal(gone, None).text);
        assert_eq!(handlers.calls.borrow().len(), 2);
    });
}

// describe("a write under way when its authority ends (the token fence at the durable write)")

/// A journal whose appends wait while a test holds them.
struct Held {
    inner: InMemoryMailboxJournal,
    gate: RefCell<Option<(Resolver<()>, Promise<()>)>>,
}

#[async_trait(?Send)]
impl MailboxJournal for Held {
    fn durable(&self) -> bool {
        self.inner.durable()
    }
    async fn append(
        &self,
        scope_id: &str,
        decide: MailboxDecide,
        options: MailboxAppendOptions,
    ) -> Result<MailboxAppendResult> {
        let gate = self.gate.borrow_mut().take();
        if let Some((reached, opened)) = gate {
            reached.resolve(());
            opened.await;
        }
        self.inner.append(scope_id, decide, options).await
    }
    async fn read(&self, scope_id: &str) -> Result<Vec<Rc<PeerEvent>>> {
        self.inner.read(scope_id).await
    }
    async fn state(&self, scope_id: &str) -> Result<Rc<PeerScopeState>> {
        self.inner.state(scope_id).await
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.inner.list().await
    }
}

/// A send that has passed every check before its write, and waits to land when a test ends something
/// of its authority. The participant's generation stays current throughout.
struct DeferredWrite {
    clock: FakeClock,
    tokens: Rc<SessionTokenStore>,
    token_id: String,
    turn: Turn,
    journal: Rc<Held>,
    before: usize,
    open: Cell<Option<Resolver<()>>>,
    answer: Promise<Rc<(u16, Json)>>,
}

async fn deferred_write() -> DeferredWrite {
    let clock = FakeClock::at(NOW);
    let journal = Rc::new(Held {
        inner: InMemoryMailboxJournal::new(Rc::new(clock.clone())),
        gate: RefCell::default(),
    });
    let mut options = JournalPeerServiceOptions::new(journal.clone());
    options.clock = Rc::new(clock.clone());
    let service = JournalPeerService::new(options);
    let sender = service.register(registration(ROOT, ROOT, "api")).await.unwrap();
    let recipient = service.register(registration(ROOT, ROOT, "web")).await.unwrap();
    let tokens = Rc::new(SessionTokenStore::new(SessionTokenOptions {
        clock: Rc::new(clock.clone()),
        ttl_ms: 60_000,
        ..SessionTokenOptions::default()
    }));
    let binding = PeerToolBinding {
        participant_id: sender.participant_id.clone(),
        generation: sender.generation,
        ..binding()
    };
    let issued = issue(&tokens, &binding, &[PeerAction::Send]);
    let turn = turn("turn-1");
    let handlers = Rc::new(Handlers {
        service: Some(service),
        ..Handlers::default()
    });
    let options = SessionRpcOptions {
        tokens: tokens.clone(),
        toolsets: SessionToolsets::from([(SessionToolsetName::Peers, toolset(&handlers, &turn))]),
        audit: None,
    };
    let before = journal.read(&sender.scope_id).await.unwrap().len();
    let (waiting, reached) = Promise::with_resolver();
    let (opened, open) = Promise::with_resolver();
    journal.gate.replace(Some((reached, opened)));
    let message = json!({ "to": [recipient.participant_id], "body": "hello" });
    let answer = Promise::spawn(async move {
        let call = params("peer_send", "c1", message);
        let request = json!({ "kind": "request", "id": 11, "method": PEERS_TOOL_CALL_METHOD, "params": call });
        let answer = session_rpc(
            Some(&issued.secret),
            &stringify(&request),
            &options,
            &AbortSignal::never(),
        )
        .await;
        Rc::new((answer.status, to_value(&answer.body)))
    });
    waiting.await;
    DeferredWrite {
        clock,
        tokens,
        token_id: issued.claims.token_id,
        turn,
        journal,
        before,
        open: Cell::new(Some(open)),
        answer,
    }
}

impl DeferredWrite {
    /// Let the write go on: the status and the body of the answer, and how many events it appended.
    async fn land(&self) -> (u16, Json, usize) {
        self.open.take().unwrap().resolve(());
        let answer = self.answer.clone().await;
        let events = self.journal.read(&peer_run_scope_id(ROOT)).await.unwrap().len();
        (answer.0, answer.1.clone(), events - self.before)
    }
}

#[test]
fn appends_nothing_when_the_token_is_revoked_by_id_while_its_write_waits_the_generation_still_current() {
    local(async {
        let t = deferred_write().await;
        t.tokens.revoke(&t.token_id, SessionTokenRevocation::OwnerRevoked);
        let (status, body, appended) = t.land().await;
        assert_eq!((status, &body["error"]["code"]), (401, &json!("AUTH_INVALID")));
        assert_eq!(appended, 0);
    });
}

#[test]
fn appends_nothing_when_the_token_expires_while_its_write_waits() {
    local(async {
        let t = deferred_write().await;
        // No revocation event, so no abort: only the check at the write sees it.
        t.clock.advance(60_000);
        let (status, _, appended) = t.land().await;
        assert_eq!((status, appended), (401, 0));
    });
}

#[test]
fn appends_nothing_when_the_captured_turn_ends_while_its_write_waits() {
    local(async {
        let t = deferred_write().await;
        t.turn.replace(Some("turn-2".to_owned()));
        let (_, body, appended) = t.land().await;
        assert_eq!(body["result"]["isError"], true, "{body}");
        assert_eq!(appended, 0);
    });
}

#[test]
fn lands_the_write_when_the_token_and_the_turn_still_hold_at_it() {
    local(async {
        let t = deferred_write().await;
        let (_, body, appended) = t.land().await;
        assert_eq!(body["result"]["isError"], false, "{body}");
        assert!(appended > 0);
        let state = t.journal.state(&peer_run_scope_id(ROOT)).await.unwrap();
        assert_eq!(state.messages.len(), 1);
    });
}
