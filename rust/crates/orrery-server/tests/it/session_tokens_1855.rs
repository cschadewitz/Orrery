//! `packages/daemon/test/session-tokens-1855.test.ts`: the cases that need the real `peers` toolset
//! behind a daemon, or the step seam behind the toolset. The others are beside what they test: the
//! token store's in orrery-auth (`session_tokens.rs`), the endpoint's in `session_rpc.rs`, and the
//! toolset's and the shim's own in orrery-ui (`peers_toolset.rs`). Synthetic tokens and participants
//! only.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use async_trait::async_trait;
use http::Method;
use indexmap::IndexMap;
use orrery_auth::SubscriptionSource;
use orrery_auth::session_tokens::{
    SessionTokenIssue, SessionTokenRequest, SessionTokenStore, SessionToolset, SessionToolsets,
};
use orrery_base::{AbortSignal, Json, Promise, json, system_clock};
use orrery_core::features::only_features;
use orrery_core::peers::{peer_run_scope_id, resolve_node_collaboration};
use orrery_guards::peer_tools::{
    InboxAckResult, InboxReadResult, InboxWaitOutcome, InboxWaitResult, PeerSendResult, PeerToolBinding,
    PeerToolCallContext, PeerToolHandlers, PeerToolOutcome, PeersListResult,
};
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::{
    InboxAckArgs, InboxReadArgs, InboxWaitArgs, NodeCollaboration, PeerAction, PeerCollaborationConfig, PeerSendArgs,
    PeersListArgs,
};
use orrery_peers::{
    JournalPeerService, JournalPeerServiceOptions, PeerSeatKey, PeerStepInput, PeerStepSeam, PeerStepSeamOptions,
    PeerStepSeat,
};
use orrery_protocol::generated::peers::PEERS_TOOL_CALL_METHOD;
use orrery_protocol::generated::session_tools::{
    SESSION_DAEMON_URL_ENV, SESSION_RPC_PATH, SESSION_TOKEN_ENV, SESSION_TOOLS_LIST_METHOD,
};
use orrery_protocol::session_tools::SessionToolsetName;
use orrery_schema::Parse;
use orrery_server::{DaemonHandle, DaemonOptions, SessionRpcOptions, start_daemon};
use orrery_store::InMemoryMailboxJournal;
use orrery_testkit::{FakeSession, until};
use orrery_ui::peers_toolset::{
    PeerShimLauncherOptions, PeersToolsetOptions, peer_participant_subject, peer_shim_launcher, peers_toolset,
};
use pretty_assertions::assert_eq;

use crate::support::{Feed, TokenAuth, fetch, request, run, sources};

const ROOT: &str = "run_ROOT";
const BOB: &str = "ppt_0000000000000000000000000B";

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

/// Handlers that note each call: the tool, and the participant and turn it ran as.
#[derive(Default)]
pub struct Recording {
    pub calls: RefCell<Vec<(&'static str, PeerToolCallContext)>>,
    /// What the next reads wait for, and then say in their notice. A read with none answers at once.
    reads: RefCell<VecDeque<Promise<String>>>,
}

impl Recording {
    fn note(&self, tool: &'static str, context: PeerToolCallContext) {
        self.calls.borrow_mut().push((tool, context));
    }

    fn turns(&self) -> Vec<Option<String>> {
        let calls = self.calls.borrow();
        calls.iter().map(|(_, context)| context.turn_id.clone()).collect()
    }
}

/// What every `peer_send` answers.
fn sent() -> PeerSendResult {
    PeerSendResult {
        message_id: "msg_0000000000000000000000000A".to_owned(),
        accepted: true,
        replayed: false,
        recipients: 1,
        expires_at: "2026-12-10T01:00:00.000Z".to_owned(),
        steer: None,
    }
}

#[async_trait(?Send)]
impl PeerToolHandlers for Recording {
    async fn peers_list(&self, _: PeersListArgs, context: PeerToolCallContext) -> PeerToolOutcome<PeersListResult> {
        self.note("peers_list", context);
        Ok(PeersListResult {
            peers: Vec::new(),
            next_cursor: None,
        })
    }
    async fn peer_send(&self, _: PeerSendArgs, context: PeerToolCallContext) -> PeerToolOutcome<PeerSendResult> {
        self.note("peer_send", context);
        Ok(sent())
    }
    async fn inbox_read(&self, _: InboxReadArgs, context: PeerToolCallContext) -> PeerToolOutcome<InboxReadResult> {
        self.note("inbox_read", context);
        let read = self.reads.borrow_mut().pop_front();
        let notice = match read {
            Some(read) => read.await,
            None => String::new(),
        };
        Ok(InboxReadResult {
            notice,
            messages: Vec::new(),
            remaining: 0,
            receipt: None,
        })
    }
    async fn inbox_wait(&self, _: InboxWaitArgs, context: PeerToolCallContext) -> PeerToolOutcome<InboxWaitResult> {
        self.note("inbox_wait", context);
        Ok(InboxWaitResult {
            outcome: InboxWaitOutcome::Timeout,
            pending: None,
        })
    }
    async fn inbox_ack(&self, _: InboxAckArgs, context: PeerToolCallContext) -> PeerToolOutcome<InboxAckResult> {
        self.note("inbox_ack", context);
        Ok(InboxAckResult {
            acknowledged: Vec::new(),
            not_acknowledged: Vec::new(),
        })
    }
}

/// The daemon's own `peers` toolset over these handlers, for whatever turn the binding's step has.
pub fn toolset(
    handlers: &Rc<Recording>,
    turn_id: impl Fn(&PeerToolBinding) -> Option<String> + 'static,
) -> Rc<dyn SessionToolset> {
    let handlers: Rc<dyn PeerToolHandlers> = handlers.clone();
    peers_toolset(PeersToolsetOptions {
        handlers: Rc::new(move |_| Some(handlers.clone())),
        turn_id: Rc::new(turn_id),
    })
}

pub fn issue(tokens: &SessionTokenStore, binding: &PeerToolBinding, can: &[PeerAction]) -> SessionTokenIssue {
    let request = SessionTokenRequest {
        toolset: SessionToolsetName::Peers,
        subject: peer_participant_subject(binding, can),
        pending: false,
    };
    tokens.issue(request).unwrap()
}

/// A token-authenticated daemon that serves the `peers` toolset.
struct Served {
    daemon: DaemonHandle,
    tokens: Rc<SessionTokenStore>,
    handlers: Rc<Recording>,
    auth: TokenAuth,
}

impl Served {
    async fn new(turn_id: impl Fn(&PeerToolBinding) -> Option<String> + 'static) -> Self {
        let auth = TokenAuth::new();
        let tokens = Rc::new(SessionTokenStore::default());
        let handlers = Rc::<Recording>::default();
        let mut sources = sources();
        sources.source = Some(Feed::new() as Rc<dyn SubscriptionSource>);
        let options = DaemonOptions {
            session_tools: Some(SessionRpcOptions {
                tokens: tokens.clone(),
                toolsets: SessionToolsets::from([(SessionToolsetName::Peers, toolset(&handlers, turn_id))]),
                audit: Some(auth.audit.clone()),
            }),
            ..DaemonOptions::new(sources, auth.options())
        };
        Served {
            daemon: start_daemon(options).await.unwrap(),
            tokens,
            handlers,
            auth,
        }
    }

    /// `POST /session-rpc` with this bearer: the envelope of a request that is taken.
    async fn ask(&self, secret: &str, method: &str, params: Json) -> Json {
        let bearer = format!("Bearer {secret}");
        let headers = [("content-type", "application/json"), ("authorization", bearer.as_str())];
        let body = stringify(&request(7, method, params));
        let answered = fetch(&self.daemon, Method::POST, SESSION_RPC_PATH, &headers, &body).await;
        assert_eq!(answered.status, 200);
        let answer = answered.json();
        assert_eq!(answer["ok"], json!(true), "{answer}");
        answer["result"].clone()
    }

    async fn call(&self, secret: &str, tool: &str, call_id: &str, arguments: Json) -> Json {
        let params = json!({ "tool": tool, "callId": call_id, "arguments": arguments });
        self.ask(secret, PEERS_TOOL_CALL_METHOD, params).await
    }
}

// describe("POST /session-rpc")

#[test]
fn lists_the_tools_the_participants_grant_allows_and_calls_them_as_the_tokens_participant() {
    run(async {
        let f = Served::new(|_| Some("turn-1".to_owned())).await;
        let secret = issue(&f.tokens, &binding(), &[PeerAction::Receive, PeerAction::Send]).secret;
        let list = f.ask(&secret, SESSION_TOOLS_LIST_METHOD, json!({})).await;
        let names: Vec<_> = (list["tools"].as_array().unwrap().iter())
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["peer_send", "inbox_read", "inbox_wait", "inbox_ack"]);

        let message = json!({ "to": [BOB], "body": "hi" });
        let call = f.call(&secret, "peer_send", "c1", message).await;
        assert_eq!(call["isError"], json!(false), "{call}");
        assert_eq!(parse(call["text"].as_str().unwrap()).unwrap(), to_value(&sent()));
        {
            let calls = f.handlers.calls.borrow();
            let (tool, context) = &calls[0];
            assert_eq!(*tool, "peer_send");
            assert_eq!(context.binding, Some(binding()));
            assert_eq!(context.turn_id.as_deref(), Some("turn-1"));
            assert!(context.tool_call_id.contains(":c1"), "{}", context.tool_call_id);
        }
        // Outside the grant, or malformed: a tool error, and the handler is never called.
        let listed = f.call(&secret, "peers_list", "c2", json!({})).await;
        assert_eq!(listed["isError"], json!(true));
        let bad = f.call(&secret, "peer_send", "c3", json!({ "to": "nobody" })).await;
        assert_eq!(bad["isError"], json!(true));
        assert_eq!(f.handlers.calls.borrow().len(), 1);
        f.daemon.close().await.unwrap();
    });
}

// describe("peerShimLauncher")

#[test]
fn gives_the_stdio_server_a_token_for_the_seat_in_its_environment_only_which_the_daemon_takes() {
    run(async {
        let live = |seat: &PeerToolBinding| (seat.generation == binding().generation).then(|| "turn-live".to_owned());
        let f = Served::new(live).await;
        let url = f.daemon.url.clone();
        let shim = peer_shim_launcher(PeerShimLauncherOptions {
            tokens: f.tokens.clone(),
            endpoint: Rc::new(move || Some(url.clone())),
            command: "/usr/bin/node".to_owned(),
            args: vec!["/opt/orrery/cli.js".to_owned()],
            env: IndexMap::from([("ORRERY_EXPERIMENTAL".to_owned(), "peer-collaboration".to_owned())]),
        });
        let seat = PeerStepSeat {
            binding: PeerToolBinding {
                generation: 0,
                ..binding()
            },
            can: vec![PeerAction::Receive],
            steer: false,
        };
        let launch = shim.launch(seat).await.unwrap().unwrap();
        assert!(launch.bind(binding().generation));
        assert_eq!(launch.command(), "/usr/bin/node");
        assert_eq!(launch.args(), ["/opt/orrery/cli.js", "mcp", "--toolset", "peers"]);
        assert_eq!(launch.env()[SESSION_DAEMON_URL_ENV], f.daemon.url);
        assert_eq!(launch.env()["ORRERY_EXPERIMENTAL"], "peer-collaboration");
        let secret = &launch.env()[SESSION_TOKEN_ENV];
        assert!(secret.starts_with("orsess1."));
        // The token is in the environment only, never on the command line.
        assert!(!launch.args().join(" ").contains(secret));
        let claims = f.tokens.verify(secret, SessionToolsetName::Peers, false).unwrap();
        assert_eq!(
            claims.subject,
            peer_participant_subject(&binding(), &[PeerAction::Receive])
        );

        let read = f.call(secret, "inbox_read", "c1", json!({})).await;
        assert_eq!(read["isError"], json!(false), "{read}");
        {
            let calls = f.handlers.calls.borrow();
            let (_, context) = &calls[0];
            assert_eq!(context.binding, Some(binding()));
            assert_eq!(context.turn_id.as_deref(), Some("turn-live"));
        }
        let audited: Vec<_> = f.auth.audit.records.borrow().iter().map(to_value).collect();
        assert!(!audited.is_empty());
        assert!(!stringify(&json!(audited)).contains(secret));
        f.daemon.close().await.unwrap();
    });
}

// describe("a shim call and the step's live turn (#1855)")

/// The seam of a peer service in memory, and a step of `run_ROOT` that may only receive.
fn step() -> (Rc<PeerStepSeam>, PeerStepInput) {
    let config = json!({ "groups": { "build-team": { "maxParticipants": 8 } } });
    let config = PeerCollaborationConfig::parse(&config).unwrap();
    let node = NodeCollaboration::parse(&json!({ "group": "build-team", "can": ["receive"] })).unwrap();
    let collaboration = resolve_node_collaboration(Some(&config), &node).unwrap();
    let journal = Rc::new(InMemoryMailboxJournal::new(system_clock()));
    let service = JournalPeerService::new(JournalPeerServiceOptions::new(journal));
    let mut options = PeerStepSeamOptions::new(Rc::new(service));
    options.collaboration = Some(Rc::new(move || Some(config.clone())));
    let input = PeerStepInput {
        root_run_id: ROOT.to_owned(),
        owner_principal_id: "owner".to_owned(),
        run_id: ROOT.to_owned(),
        step_run_id: "step_1".to_owned(),
        delegation_id: "step_1".to_owned(),
        node_id: "work".to_owned(),
        label: "work".to_owned(),
        role: None,
        branch_key: None,
        collaboration,
    };
    (Rc::new(PeerStepSeam::new(options)), input)
}

fn turn_of(seam: &PeerStepSeam, seat: &PeerToolBinding) -> Option<String> {
    seam.turn_of(PeerSeatKey {
        participant_id: &seat.participant_id,
        generation: seat.generation,
        step_run_id: &seat.step_run_id,
    })
}

#[test]
fn a_call_is_tied_to_the_turn_live_when_it_arrived_a_delayed_call_never_inherits_the_next_turn() {
    run(async {
        let _flag = only_features(&["peer-collaboration"]);
        let (seam, input) = step();
        let step = seam.for_step(input);
        let mut session = FakeSession::new("sess_1", "plain-acp");
        session.served_local_mcp_servers = Some(Vec::new());
        let session = Rc::new(session);
        let turn = |id: Option<&str>| *session.active_turn.borrow_mut() = id.map(str::to_owned);
        let participant = step.opened(session.clone(), "plain-acp").await.unwrap();
        let seat = PeerToolBinding {
            scope_id: step.scope_id.clone(),
            participant_id: step.participant_id.clone(),
            generation: participant.generation,
            run_id: ROOT.to_owned(),
            step_run_id: "step_1".to_owned(),
            delegation_id: "step_1".to_owned(),
        };
        let handlers = Rc::<Recording>::default();
        let answers: Vec<_> = (0..3)
            .map(|_| {
                let (read, answer) = Promise::with_resolver();
                handlers.reads.borrow_mut().push_back(read);
                answer
            })
            .collect();
        let toolset = {
            let seam = seam.clone();
            toolset(&handlers, move |binding| turn_of(&seam, binding))
        };
        let tokens = SessionTokenStore::default();
        let claims = issue(&tokens, &seat, &[PeerAction::Receive]).claims;
        let read = |call_id: &str| {
            let params = json!({ "tool": "inbox_read", "callId": call_id, "arguments": {} });
            let params = from_value(params).unwrap();
            let (toolset, claims) = (toolset.clone(), claims.clone());
            Promise::spawn(async move {
                let signal = AbortSignal::never();
                let answer = toolset.call(&claims, params, &signal, Rc::new(|| true)).await;
                Rc::new(answer.unwrap())
            })
        };
        let arrived = async |count: usize| {
            until(|| handlers.calls.borrow().len() == count).await;
            handlers.turns().pop().unwrap()
        };

        turn(Some("turn-a"));
        let delayed = read("c1");
        assert_eq!(arrived(1).await.as_deref(), Some("turn-a"));
        // turn-a ends and turn-b starts while the call is still running.
        turn(None);
        turn(Some("turn-b"));
        let fresh = read("c2");
        assert_eq!(arrived(2).await.as_deref(), Some("turn-b"));
        answers[0].resolve("for turn-a".to_owned());
        answers[1].resolve("for turn-b".to_owned());
        let (late, current) = (delayed.await, fresh.await);
        assert!(late.is_error);
        assert!(!late.text.contains("for turn-a"), "{}", late.text);
        assert!(!current.is_error);
        assert!(current.text.contains("for turn-b"), "{}", current.text);
        // Between turns, and after the step let go of its participant, there is no turn to answer.
        turn(None);
        let idle = read("c3");
        assert_eq!(arrived(3).await, None);
        answers[2].resolve(String::new());
        idle.await;
        turn(Some("turn-c"));
        assert_eq!(turn_of(&seam, &seat).as_deref(), Some("turn-c"));
        step.detach();
        assert_eq!(turn_of(&seam, &seat), None);
    });
}
