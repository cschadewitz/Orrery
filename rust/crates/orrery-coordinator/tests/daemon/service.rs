//! The coordinator service and its host session over a daemon, from
//! packages/daemon/test/coordinator-service-1881.test.ts (#1881). Synthetic credentials only.
//!
//! Not here: "hosts a turn on the Claude Agent SDK route with no tools of its own, reaching the gateway in
//! process (#1904)", which needs that route's sessions (`orrery_claude::session`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::FutureExt;
use orrery_auth::credentials::Expiry;
use orrery_base::{AbortController, Json, Promise, Resolver, Result, Subscription, json};
use orrery_contracts::acp::{RequestPermissionRequest, ToolCallUpdate};
use orrery_contracts::agents::{
    AgentSession, LocalMcpCallContext, LocalMcpServer, LocalMcpToolResult, OpenSessionOptions,
};
use orrery_coordinator::transport::COORDINATOR_MCP_SERVER;
use orrery_core::coordinator::CoordinatorThreadState;
use orrery_engine::session_slots::{ConfiguredSessionLimits, SessionSlotCaps, SessionSlotRequest, SessionSlots};
use orrery_js::json::{parse, to_value};
use orrery_js::regexp;
use orrery_model::features::only_features;
use orrery_model::{
    CoordinatorEvent, CoordinatorEventInput, CoordinatorEventPayload, CoordinatorToolOutcome, OrreryEvent,
    OrreryEventInput,
};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_server::{DaemonOptions, OperatorSources};
use orrery_store::{
    CoordinatorDurableAppend, CoordinatorJournal, CoordinatorJournalOptions, EventFilter, EventListener, EventStore,
    InMemoryCoordinatorJournal,
};
use orrery_testkit::{local, until};
use pretty_assertions::assert_eq;

use crate::coordinated::{Coordinated, Service};
use crate::daemon::{Parts, refused};
use crate::fixture::Fixture;
use crate::scripted::{ScriptedCoordinator, Step, call, say, text_of};
use crate::support::{
    assert_includes, coordinator_on, event_input, from_agent, from_daemon, from_person, service_config,
};

/// Where a test holds what runs: it is told once that is reached, and lets it go on.
struct Hold {
    released: Promise<()>,
    reached: Resolver<()>,
}

/// What passes a held place at most once.
#[derive(Default)]
struct Gate(RefCell<Option<Hold>>);

impl Gate {
    /// Holds the next that comes. The answer settles once it is there, and what lets it go on.
    fn hold(&self) -> (Promise<()>, Resolver<()>) {
        let (reaches, reached) = Promise::with_resolver();
        let (released, release) = Promise::with_resolver();
        self.0.replace(Some(Hold { released, reached }));
        (reaches, release)
    }

    async fn pass(&self) {
        let held = self.0.take();
        if let Some(held) = held {
            held.reached.resolve(());
            held.released.await;
        }
    }
}

/// The events the operator reads answer from: a list of runs (`list_runs`) can be held in the store.
struct HeldRuns {
    own: Rc<dyn EventStore>,
    list: Rc<Gate>,
}

#[async_trait(?Send)]
impl EventStore for HeldRuns {
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.own.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.own.read(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.list.pass().await;
        self.own.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.own.subscribe(listener, filter)
    }
}

/// The service over a daemon whose list of runs can be held.
async fn with_held_runs(service: Service) -> (Coordinated, Rc<Gate>) {
    let list = Rc::new(Gate::default());
    let fixture = Fixture::runs().await;
    let events = HeldRuns {
        own: fixture.stores.events.clone(),
        list: list.clone(),
    };
    let parts = Parts {
        with: Some(Box::new(move |options: &mut DaemonOptions| {
            options.operator = Some(OperatorSources::new(Rc::new(events)));
        })),
        ..Parts::over(fixture)
    };
    (Coordinated::over(parts, service).await, list)
}

/// A journal in which the append of a produced `tool.result` can be held: one the gateway answered, not one
/// the daemon wrote as withheld.
struct HeldJournal {
    own: InMemoryCoordinatorJournal,
    result: Gate,
}

impl HeldJournal {
    fn new() -> Rc<Self> {
        Rc::new(HeldJournal {
            own: InMemoryCoordinatorJournal::in_memory(CoordinatorJournalOptions::default()),
            result: Gate::default(),
        })
    }
}

#[async_trait(?Send)]
impl CoordinatorJournal for HeldJournal {
    async fn append(&self, thread_id: &str, input: CoordinatorEventInput) -> Result<CoordinatorEvent> {
        if let CoordinatorEventPayload::ToolResult(result) = &input.payload
            && result.outcome == CoordinatorToolOutcome::Ok
        {
            self.result.pass().await;
        }
        self.own.append(thread_id, input).await
    }
    async fn append_durable(&self, thread_id: &str, input: CoordinatorEventInput) -> Result<CoordinatorDurableAppend> {
        self.own.append_durable(thread_id, input).await
    }
    async fn read(&self, thread_id: &str) -> Result<Vec<CoordinatorEvent>> {
        self.own.read(thread_id).await
    }
    async fn state(&self, thread_id: &str) -> Result<CoordinatorThreadState> {
        self.own.state(thread_id).await
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.own.list().await
    }
    async fn purge(&self, thread_id: &str) -> Result<usize> {
        self.own.purge(thread_id).await
    }
}

/// The session factory of the service, which keeps what each session was opened with.
struct Opens {
    own: Rc<dyn SessionFactory>,
    options: Rc<RefCell<Vec<OpenSessionOptions>>>,
}

#[async_trait(?Send)]
impl SessionFactory for Opens {
    async fn open(&self, options: OpenSessionOptions, origin: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.options.borrow_mut().push(options.clone());
        self.own.open(options, origin).await
    }
}

/// The thread as the journal has it.
async fn journaled(journal: &Rc<dyn CoordinatorJournal>, id: &str) -> Json {
    to_value(&journal.state(id).await.unwrap().thread.expect("the thread"))
}

/// The thread as the journal has it, once `holds` of it, waiting at most five seconds.
async fn journaled_once(journal: &Rc<dyn CoordinatorJournal>, id: &str, holds: impl Fn(&Json) -> bool) -> Json {
    let found = async {
        loop {
            let thread = journaled(journal, id).await;
            if holds(&thread) {
                return thread;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let found = tokio::time::timeout(Duration::from_secs(5), found).await;
    found.expect("the journal did not come to it in five seconds")
}

fn no_turn_runs(thread: &Json) -> bool {
    thread.get("runningTurn").is_none()
}

/// The only tool call of a journaled thread.
#[track_caller]
fn only_call(thread: &Json) -> &Json {
    let calls = thread["toolCalls"].as_object().unwrap();
    assert_eq!(calls.len(), 1, "{thread:#}");
    calls.values().next().unwrap()
}

async fn types(journal: &Rc<dyn CoordinatorJournal>, id: &str) -> Vec<&'static str> {
    let events = journal.read(id).await.unwrap();
    events.iter().map(|event| event.payload.event_type().as_str()).collect()
}

/// A tool call as the session makes it, by its own hand: the script does not wait for it.
fn calling(script: &ScriptedCoordinator, tool: &'static str) -> tokio::task::JoinHandle<LocalMcpToolResult> {
    let server = script.record(0).servers[0].clone();
    orrery_base::spawn(async move { call_server(&server, tool).await })
}

async fn call_server(server: &Rc<dyn LocalMcpServer>, tool: &str) -> LocalMcpToolResult {
    let (signal, context) = (AbortController::new().signal(), LocalMcpCallContext::default());
    server.call(tool, json!({}), signal, context).await.unwrap()
}

/// Waits until the agent is in its first turn.
async fn prompted(script: &ScriptedCoordinator) {
    until(|| script.opened() == 1 && script.record(0).prompts.borrow().len() == 1).await;
}

/// The id of the owner's credential.
fn owner_credential(s: &Coordinated) -> String {
    let mut listed = s.daemon.credentials.list().into_iter();
    listed.find(|one| one.principal == "laptop").unwrap().id
}

/// An agent that waits in its turn until it is stopped.
fn waiting() -> Service {
    Service::playing(vec![vec![Step::Hang]])
}

/// An agent that says it is thinking, and goes on until it is stopped.
fn thinking() -> Service {
    Service::playing(vec![vec![say("thinking"), Step::Hang]])
}

#[test]
fn an_agent_whose_session_keeps_its_own_tools_is_refused_and_its_slot_is_freed() {
    local(async {
        let _on = coordinator_on();
        let slots = SessionSlots::default();
        let mut script = ScriptedCoordinator::default();
        script.keeps_own_tools = true;
        script.turns.replace(vec![vec![say("hi")]]);
        let script = Rc::new(script);
        let service = Service {
            slots: slots.clone(),
            ..Service::of(script.clone())
        };
        let s = Coordinated::start(service).await;
        let id = s.open().await;
        s.turn(&id, "What is running?").await;
        let thread = s.thread(&id).await;
        assert_includes(&thread.turns[0], json!({ "status": "failed", "code": "NOT_SUPPORTED" }));
        let record = script.record(0);
        assert!(record.closed.get());
        assert!(record.prompts.borrow().is_empty());
        assert!(slots.reserved_in_use().is_empty());
        s.daemon.close().await;
    });
}

#[test]
fn a_running_turn_is_cancelled() {
    local(async {
        let _on = coordinator_on();
        let service = thinking();
        let script = service.script.clone();
        let s = Coordinated::start(service).await;
        let id = s.open().await;
        let turn = s.send(&id, "wait").await;
        until(|| script.opened() == 1 && script.record(0).prompts.borrow().len() == 1).await;
        let again = json!({ "threadId": id, "text": "again" });
        let again = s.call("coordinator.send", again).await;
        assert_eq!(refused(&again).1, Some("turn-running"));
        let cancel = async |turn: &str| {
            let params = json!({ "threadId": id, "turnId": turn });
            s.call("coordinator.cancelTurn", params).await.unwrap()
        };
        // Another turn id touches nothing.
        assert_includes(
            &cancel("turn_other").await,
            json!({ "cancelled": false, "reason": "unknown" }),
        );
        assert_includes(
            &cancel(&turn).await,
            json!({ "cancelled": true, "turnId": turn, "turnStatus": "cancelled" }),
        );
        let thread = s.thread(&id).await;
        assert_includes(&thread.turns[0], json!({ "id": turn, "status": "cancelled" }));
        s.daemon.close().await;
    });
}

#[test]
fn a_stop_ends_only_the_callers_own_sessions_and_turns_and_counts_only_those() {
    local(async {
        let _on = coordinator_on();
        let service = thinking();
        let script = service.script.clone();
        let s = Coordinated::start(service).await;
        let id = s.open().await;
        let turn = s.send(&id, "wait").await;
        until(|| script.opened() == 1 && script.record(0).prompts.borrow().len() == 1).await;
        // Another principal with a thread of their own stops nothing of the owner's, and hears no count
        // of it.
        let theirs = s.call_as_other("coordinator.threads.open", json!({})).await;
        assert!(theirs.is_ok(), "{theirs:?}");
        let stopped = s.call_as_other("coordinator.stop", json!({})).await.unwrap();
        assert_includes(
            &stopped,
            json!({ "sessionsClosed": 0, "turnsCancelled": 0, "mandatesEnded": 0 }),
        );
        assert_eq!(s.thread(&id).await.running_turn.as_ref(), Some(&turn));
        // The owner's own stop ends them.
        let stopped = s.call("coordinator.stop", json!({})).await.unwrap();
        assert_includes(&stopped, json!({ "sessionsClosed": 1, "turnsCancelled": 1 }));
        let thread = s.thread(&id).await;
        assert_includes(&thread.turns[0], json!({ "id": turn, "status": "cancelled" }));
        s.daemon.close().await;
    });
}

#[test]
fn with_the_flag_off_the_service_is_not_mounted_and_opens_nothing() {
    local(async {
        let _off = only_features(&[]);
        let service = Service::playing(vec![vec![say("Looking.")]]);
        let script = service.script.clone();
        let s = Coordinated::start(service).await;
        let methods = s.daemon.methods(&s.owner).await;
        assert!(!methods.iter().any(|method| method == "coordinator.send"));
        let sent = json!({ "threadId": "thr_x", "text": "x" });
        assert!(s.call("coordinator.send", sent).await.is_err());
        assert_eq!(script.opened(), 0);
        s.daemon.close().await;
    });
}

#[test]
fn without_an_agent_a_message_is_recorded_and_no_turn_starts() {
    local(async {
        let _on = coordinator_on();
        let mut service = Service::playing(vec![vec![say("Looking.")]]);
        service.section.service = service_config();
        let script = service.script.clone();
        let s = Coordinated::start(service).await;
        let id = s.open().await;
        let sent = json!({ "threadId": id, "text": "hello" });
        let sent = s.call("coordinator.send", sent).await.unwrap();
        assert_eq!(sent.get("turnId"), None);
        assert_eq!(script.opened(), 0);
        s.daemon.close().await;
    });
}

#[test]
fn a_turn_that_calls_list_runs_streams_updates_and_journals_the_call_and_its_result() {
    local(async {
        let _on = coordinator_on();
        let service = Service::playing(vec![vec![
            say("Checking runs. "),
            call("list_runs", json!({ "limit": 10 })),
            say("Done."),
        ]]);
        let (script, journal) = (service.script.clone(), service.journal.clone());
        let s = Coordinated::start(service).await;
        let listener = s.daemon.socket(&s.owner).await;
        listener.call("subscribe", json!({})).await.unwrap();
        let id = s.open().await;
        let turn = s.turn(&id, "What is running?").await;

        let thread = to_value(&s.thread(&id).await);
        let completed = json!([{ "id": turn, "status": "completed", "cause": "message" }]);
        assert_includes(&thread["turns"], completed);
        let calls = thread["toolCalls"].as_array().unwrap();
        assert_eq!(calls.len(), 1);
        let called = &calls[0];
        assert_includes(
            called,
            json!({ "turnId": turn, "tool": "list_runs", "result": { "outcome": "ok" } }),
        );
        let digest = |of: &Json| of.as_str().is_some_and(|of| regexp!(r"^sha256:[0-9a-f]{64}$").test(of));
        assert!(digest(&called["argsDigest"]), "{called}");
        assert!(digest(&called["result"]["resultDigest"]), "{called}");
        // Identifiers, not bodies: the fixture's runs are named, and nothing else of them is kept.
        let refs = called["result"]["refs"].as_array().unwrap();
        for run in ["run-parent", "run-gate"] {
            assert!(refs.contains(&json!(run)), "{refs:?}");
        }
        assert!(!thread["toolCalls"].to_string().contains("workflowId"));
        // The journal says the result was produced, then that it was delivered, before the turn ended.
        let events = journal.read(&id).await.unwrap();
        let types = types(&journal, &id).await;
        let position = |kind: &str| types.iter().position(|of| *of == kind).expect(kind);
        assert!(position("tool.result") < position("tool.delivered"));
        assert!(position("tool.delivered") < position("turn.finished"));
        let delivered = to_value(&events[position("tool.delivered")]);
        let expected = json!({ "callId": called["id"], "delivery": "delivered" });
        assert_eq!(delivered["payload"], expected);
        let messages = thread["messages"].as_array().unwrap().iter();
        let messages: Vec<Json> = messages.map(|said| json!([said["role"], said["text"]])).collect();
        assert_eq!(
            messages,
            [
                json!(["user", "What is running?"]),
                json!(["agent", "Checking runs. Done."])
            ]
        );

        // The agent was answered the page itself, read as the person.
        let record = script.record(0);
        assert_eq!(record.calls.borrow().len(), 1);
        assert_eq!(record.calls.borrow()[0].1.is_error, None);
        let page = parse(&record.answers()[0]).unwrap();
        let mut items = page["items"].as_array().unwrap().iter();
        assert!(items.any(|run| run["id"] == "run-parent"), "{page}");

        // Streamed to the owner: the tool call and the text, for this turn.
        let items = || -> Vec<Json> {
            let updates = listener.heard("coordinator.update");
            let items = updates.iter().flat_map(|update| update["updates"].as_array().unwrap());
            items.cloned().collect()
        };
        let text = || -> String {
            let items = items();
            let texts = items.iter().filter(|item| item["kind"] == "text");
            texts.map(|item| item["text"].as_str().unwrap()).collect()
        };
        until(|| {
            let of_tool =
                |item: &Json| item["kind"] == "tool" && item["tool"] == "list_runs" && item["callId"] == called["id"];
            items().iter().any(of_tool) && items().iter().any(|item| item["kind"] == "text")
        })
        .await;
        for update in listener.heard("coordinator.update") {
            assert_includes(&update, json!({ "threadId": id, "turnId": turn }));
        }
        assert_eq!(text(), "Checking runs. Done.");
        s.daemon.close().await;
    });
}

#[test]
fn a_tool_only_session_is_opened_with_no_tools_of_its_own_deny_all_an_empty_scratch_directory_and_the_gateway_only() {
    local(async {
        let _on = coordinator_on();
        let opened = Rc::<RefCell<Vec<OpenSessionOptions>>>::default();
        let scratch_root = Rc::<RefCell<String>>::default();
        let (options, root) = (opened.clone(), scratch_root.clone());
        let mut service = Service::playing(vec![vec![say("Looking.")]]);
        service.with = Some(Box::new(move |source| {
            let host = source.host.as_mut().unwrap();
            root.replace(host.scratch_root.clone());
            let own = host.session_factory.clone();
            host.session_factory = Rc::new(Opens { own, options });
        }));
        let s = Coordinated::start(service).await;
        let id = s.open().await;
        s.turn(&id, "What is running?").await;
        let options = opened.borrow()[0].clone();
        assert!(options.own_tools_none);
        assert_eq!(
            to_value(&options.agent.permissions),
            json!({ "default": "deny", "rules": [] })
        );
        assert!(options.agent.mcp_servers.is_empty());
        let scratch = std::path::Path::new(&*scratch_root.borrow()).join(&id);
        assert_eq!(options.cwd, scratch.to_str().unwrap());
        assert_eq!(std::fs::read_dir(&options.cwd).unwrap().count(), 0);
        let servers = options.local_mcp_servers.unwrap();
        let names: Vec<&str> = servers.iter().map(|server| server.name()).collect();
        assert_eq!(names, [COORDINATOR_MCP_SERVER]);
        let ask = options.ask_permission.unwrap();
        let request = RequestPermissionRequest::new("s", ToolCallUpdate::new("c"), Vec::new());
        assert_eq!(ask(request, None, None).await.unwrap(), None);
        // Reads only, and only those within the coordinator's narrowed grants. The scoped launch reads
        // (#1875) need sources this daemon has none of; host resources are never offered.
        let tools: Vec<&str> = servers[0].tools().iter().map(|tool| tool.name.as_str()).collect();
        for offered in ["list_runs", "list_steps", "get_events", "discover_orrery"] {
            assert!(tools.contains(&offered), "{offered}: {tools:?}");
        }
        for absent in [
            "cancel_run",
            "start_workflow",
            "respond_to_approval",
            "submit_request",
            "list_launch_choices",
            "get_configuration_status",
            "get_daemon_resources",
            "preflight_launch",
        ] {
            assert!(!tools.contains(&absent), "{absent}: {tools:?}");
        }
        s.daemon.close().await;
    });
}

#[test]
fn a_daemon_with_every_session_slot_busy_still_answers_a_coordinator_turn() {
    local(async {
        let _on = coordinator_on();
        let slots = SessionSlots::new(|| ConfiguredSessionLimits {
            max_agent_sessions: Some(1),
            ..ConfiguredSessionLimits::default()
        });
        let request = SessionSlotRequest::new("builder", "local", || SessionSlotCaps {
            daemon: Some(1),
            ..SessionSlotCaps::default()
        });
        let step = slots.try_acquire(&request).expect("a slot");
        assert!(slots.try_acquire(&request).is_none());
        let service = Service {
            slots: slots.clone(),
            ..Service::playing(vec![vec![call("list_runs", json!({})), say("Two runs are live.")]])
        };
        let s = Coordinated::start(service).await;
        let id = s.open().await;
        s.turn(&id, "What is running?").await;
        assert_includes(&s.thread(&id).await.turns[0], json!({ "status": "completed" }));
        // Its slot is the coordinator's own: the step's cap is untouched.
        let reserved: Vec<_> = slots.reserved_in_use().into_iter().collect();
        assert_eq!(reserved, [("coordinator", 1)]);
        assert_eq!(slots.view().in_use.total, 1);
        step.release();
        s.daemon.close().await;
    });
}

#[test]
fn the_wire_tool_call_answers_no_credential_and_the_sessions_binding_ends_with_the_session() {
    local(async {
        let _on = coordinator_on();
        let service = Service::playing(vec![vec![say("ok")]]);
        let script = service.script.clone();
        let s = Coordinated::start(service).await;
        let id = s.open().await;
        s.turn(&id, "What is running?").await;
        let call = json!({ "threadId": id, "turnId": "turn_x", "callId": "c1", "tool": "list_runs", "arguments": {} });
        // No person's credential calls a tool as the agent: the stdio host's token (#1855) is the only
        // door.
        let answer = s.call("coordinator.tools.call", call.clone()).await;
        assert_eq!(refused(&answer), ("NOT_SUPPORTED", Some("session-credential-required")));
        // Another principal's thread answers as one that does not exist.
        let answer = s.call_as_other("coordinator.tools.call", call).await;
        assert_eq!(refused(&answer).1, Some("not-found"));
        // tools.list answers the owner with the gateway's tools.
        let listed = s
            .call("coordinator.tools.list", json!({ "threadId": id }))
            .await
            .unwrap();
        let mut tools = listed["tools"].as_array().unwrap().iter();
        assert!(tools.any(|tool| tool["name"] == "list_runs"), "{listed}");

        // Outside a turn the binding refuses; once the session is stopped it refuses for good.
        let server = script.record(0).servers[0].clone();
        assert_eq!(call_server(&server, "list_runs").await.is_error, Some(true));
        let stopped = s.call("coordinator.stop", json!({})).await.unwrap();
        assert_includes(&stopped, json!({ "sessionsClosed": 1 }));
        let after = call_server(&server, "list_runs").await;
        assert_eq!(after.is_error, Some(true));
        assert!(text_of(&after).contains("ended"), "{}", text_of(&after));
        assert!(s.thread(&id).await.tool_calls.is_empty());
        s.daemon.close().await;
    });
}

#[test]
fn the_agents_writes_are_journaled_under_the_session_its_turn_was_started_for() {
    local(async {
        let _on = coordinator_on();
        let service = Service::playing(vec![vec![call("list_runs", json!({})), say("done")]]);
        let journal = service.journal.clone();
        let s = Coordinated::start(service).await;
        let id = s.open().await;
        s.turn(&id, "What is running?").await;
        let events = to_value(&journal.read(&id).await.unwrap());
        let events = events.as_array().unwrap();
        let started = events.iter().find(|event| event["type"] == "turn.started").unwrap();
        let session = &started["payload"]["sessionId"];
        assert!(session.as_str().unwrap().starts_with("sess_"), "{session}");
        let of_agent = events.iter().filter(|event| event["origin"]["kind"] == "agent");
        let of_agent: Vec<(&Json, &Json)> = of_agent
            .map(|event| (&event["type"], &event["origin"]["sessionId"]))
            .collect();
        assert_eq!(
            of_agent,
            [(&json!("tool.called"), session), (&json!("message.agent"), session)]
        );
        s.daemon.close().await;
    });
}

#[test]
fn a_fresh_session_is_primed_from_the_journal_a_loaded_one_is_not() {
    local(async {
        let _on = coordinator_on();
        for loads in [false, true] {
            let mut script = ScriptedCoordinator::default();
            script.loads = loads;
            script.turns.replace(vec![vec![say("first")], vec![say("second")]]);
            let script = Rc::new(script);
            let s = Coordinated::start(Service::of(script.clone())).await;
            let id = s.open().await;
            s.turn(&id, "one").await;
            let first = script.record(0).prompts.borrow()[0].clone();
            assert!(first.contains("You are the Orrery coordinator"), "{first}");
            // A request for a dashboard is answered with a proposed view where one can be proposed
            // (#1974).
            assert!(first.contains("your tools include propose_ui_view"), "{first}");
            s.call("coordinator.stop", json!({})).await.unwrap();
            s.turn(&id, "two").await;
            // The thread's earlier session is asked for again.
            let second = script.record(1);
            assert_eq!(second.resumed.as_deref(), Some("scripted-coordinator-1"));
            let prompt = second.prompts.borrow()[0].clone();
            if loads {
                assert_eq!(prompt, "two");
            } else {
                let primed = regexp!(r"Person: one\nYou: first[\s\S]*two$");
                assert!(primed.test(&prompt), "{prompt}");
            }
            s.daemon.close().await;
        }
    });
}

#[test]
fn restarting_mid_turn_marks_the_turn_interrupted() {
    local(async {
        let _on = coordinator_on();
        let service = Service::playing(vec![vec![call("list_runs", json!({})), Step::Hang]]);
        let journal = service.journal.clone();
        let first = Coordinated::start(service).await;
        let id = first.open().await;
        let turn = first.send(&id, "watch").await;
        let answered = |thread: &Json| {
            let calls = thread["toolCalls"].as_object().unwrap();
            calls.values().next().is_some_and(|call| call.get("result").is_some())
        };
        journaled_once(&journal, &id, answered).await;
        // A second daemon over the same journal, with the first never shut down: as after a kill.
        let service = Service {
            journal: journal.clone(),
            ..Service::playing(vec![vec![say("Looking.")]])
        };
        let script = service.script.clone();
        let second = Coordinated::start(service).await;
        let thread = journaled_once(&journal, &id, no_turn_runs).await;
        assert_includes(
            &thread["turns"][&turn],
            json!({ "status": "interrupted", "code": "daemon-restart" }),
        );
        // The call it made was answered before the cut; nothing is repeated, and no session is opened.
        assert_includes(only_call(&thread), json!({ "result": { "outcome": "ok" } }));
        assert_eq!(script.opened(), 0);
        second.daemon.close().await;
        first.daemon.close().await;
    });
}

#[test]
fn restarting_after_a_result_was_journaled_but_before_its_delivery_was_records_the_delivery_unknown() {
    local(async {
        let _on = coordinator_on();
        let service = Service::playing(vec![vec![say("Looking.")]]);
        let journal = service.journal.clone();
        let id = "thr_01M4MA2C7QZ8Y5D3N0K6WXR4TB";
        let (person, agent) = (from_person("laptop"), from_agent("sess_1"));
        let called = |call: &str| json!({ "turnId": "turn_1", "callId": call, "tool": "list_runs", "argsDigest": format!("sha256:{}", "a".repeat(64)) });
        let started = json!({ "turnId": "turn_1", "cause": "message", "sessionId": "sess_1" });
        let produced =
            json!({ "callId": "call_1", "outcome": "ok", "resultDigest": format!("sha256:{}", "b".repeat(64)) });
        let withheld = json!({ "callId": "call_2", "outcome": "error", "code": "session-ended" });
        for (kind, origin, payload) in [
            ("thread.opened", &person, json!({ "threadId": id, "owner": "laptop" })),
            ("message.user", &person, json!({ "text": "runs?" })),
            ("turn.started", &from_daemon(), started),
            ("tool.called", &agent, called("call_1")),
            ("tool.called", &agent, called("call_2")),
            ("tool.result", &from_daemon(), produced),
            ("tool.result", &from_daemon(), withheld),
        ] {
            let event = event_input(kind, origin.clone(), payload);
            journal.append(id, event).await.unwrap();
        }
        let s = Coordinated::start(service).await;
        let thread = journaled_once(&journal, id, no_turn_runs).await;
        // Produced and never recorded as handed over: neither delivered nor withheld, but unknown.
        assert_includes(
            &thread["toolCalls"]["call_1"]["delivery"],
            json!({ "outcome": "unknown", "code": "interrupted" }),
        );
        // Withheld before anything was produced: nothing to deliver, so no record.
        assert_eq!(thread["toolCalls"]["call_2"].get("delivery"), None);
        assert_includes(&thread["turns"]["turn_1"], json!({ "status": "interrupted" }));
        s.daemon.close().await;
    });
}

#[test]
fn a_read_that_completes_after_its_turn_was_cancelled_is_withheld_and_the_call_recorded_unanswered() {
    local(async {
        let _on = coordinator_on();
        let service = waiting();
        let (script, journal) = (service.script.clone(), service.journal.clone());
        let (s, runs) = with_held_runs(service).await;
        let id = s.open().await;
        let turn = s.send(&id, "wait").await;
        prompted(&script).await;
        // The session asks for a harmless read, which is held in the store.
        let (started, release) = runs.hold();
        let late = calling(&script, "list_runs");
        started.await;
        let cancel = json!({ "threadId": id, "turnId": turn });
        let cancelled = s.call("coordinator.cancelTurn", cancel).await.unwrap();
        assert_includes(&cancelled, json!({ "cancelled": true }));
        // The turn ended with the call outstanding: it is recorded unanswered, before turn.finished.
        let written = types(&journal, &id).await;
        assert_eq!(written[written.len() - 2..], ["tool.result", "turn.finished"]);
        let thread = to_value(&s.thread(&id).await);
        let result = &thread["toolCalls"][0]["result"];
        assert_includes(result, json!({ "outcome": "error", "code": "turn-ended", "refs": [] }));
        assert_eq!(result.get("resultDigest"), None);

        // The read then completes: its result is not delivered, and nothing more is journaled.
        release.resolve(());
        let answer = late.await.unwrap();
        assert_eq!(answer.is_error, Some(true));
        let told = text_of(&answer);
        assert!(told.contains("withheld"), "{told}");
        assert!(!told.contains("run-parent"), "{told}");
        assert_eq!(types(&journal, &id).await, written);
        s.daemon.close().await;
    });
}

#[test]
fn a_read_the_agent_is_still_waiting_on_when_its_turn_is_cancelled_is_withheld() {
    local(async {
        let _on = coordinator_on();
        let service = Service::playing(vec![vec![call("list_runs", json!({})), say("never said")]]);
        let script = service.script.clone();
        let (s, runs) = with_held_runs(service).await;
        let (started, release) = runs.hold();
        let id = s.open().await;
        let turn = s.send(&id, "runs?").await;
        started.await;
        // Both on one socket: the thread is read after the cancel arrived.
        let socket = s.daemon.socket(&s.owner).await;
        let cancel = json!({ "threadId": id, "turnId": turn });
        let cancelling = socket.call("coordinator.cancelTurn", cancel);
        let releasing = async {
            let read = socket.call("coordinator.threads.get", json!({ "threadId": id }));
            let thread = read.await.unwrap();
            assert_eq!(thread["thread"]["toolCalls"].as_array().unwrap().len(), 1);
            release.resolve(());
        };
        let (cancelled, ()) = tokio::join!(cancelling, releasing);
        assert_includes(&cancelled.unwrap(), json!({ "cancelled": true }));
        let thread = to_value(&s.thread(&id).await);
        assert_includes(&thread["turns"][0], json!({ "id": turn, "status": "cancelled" }));
        let result = &thread["toolCalls"][0]["result"];
        assert_includes(result, json!({ "outcome": "error", "code": "turn-ended" }));
        assert_eq!(result.get("resultDigest"), None);
        let record = script.record(0);
        assert_eq!(record.calls.borrow()[0].1.is_error, Some(true));
        assert!(!record.answers()[0].contains("run-parent"));
        s.daemon.close().await;
    });
}

/// Does something at a read of the `coordinator:` section, once a test has said at which.
#[derive(Default)]
struct AtRead {
    left: Cell<usize>,
    then: RefCell<Option<Box<dyn FnOnce()>>>,
}

impl AtRead {
    fn arm(&self, reads: usize, then: impl FnOnce() + 'static) {
        self.left.set(reads);
        self.then.replace(Some(Box::new(then)));
    }

    fn read(&self) {
        let left = self.left.get().saturating_sub(1);
        if self.left.replace(left) == 1
            && let Some(then) = self.then.take()
        {
            then();
        }
    }
}

/// `discover_orrery`, with the owner's credential changed after discovery was read under it and before the
/// gateway looks at the credential again.
///
/// Discovery checks the credential only as it starts, so whatever withholds its result afterwards is the
/// gateway's own recheck. Nothing is awaited between the two here, but the gateway reads the approvals in
/// force there, to choose the tools it offers: that is the second read of the section in a call, after the
/// one for the journal's agent id.
async fn withholds_a_read_whose_credential_changes(change: impl FnOnce(&Coordinated) -> Box<dyn FnOnce()>) {
    let _on = coordinator_on();
    let at = Rc::new(AtRead::default());
    let reads = at.clone();
    let mut service = waiting();
    service.with = Some(Box::new(move |source| {
        let own = source.config.clone();
        source.config = Rc::new(move || {
            reads.read();
            own()
        });
    }));
    let (script, journal) = (service.script.clone(), service.journal.clone());
    let s = Coordinated::start(service).await;
    let id = s.open().await;
    s.send(&id, "wait").await;
    prompted(&script).await;
    at.arm(2, change(&s));
    let answer = calling(&script, "discover_orrery").await.unwrap();
    assert!(at.then.borrow().is_none(), "the credential was never changed");
    assert_eq!(answer.is_error, Some(true));
    let told = text_of(&answer);
    assert!(told.contains("AUTH_INVALID"), "{told}");
    assert!(!told.contains("laptop"), "{told}");
    // It is the gateway's recheck that says so, not the read.
    assert!(told.contains("while the read ran"), "{told}");
    let thread = journaled(&journal, &id).await;
    let call = only_call(&thread);
    assert_includes(
        call,
        json!({
            "tool": "discover_orrery",
            "result": { "outcome": "denied", "code": "AUTH_INVALID", "refs": [] },
        }),
    );
    assert_eq!(call["result"].get("resultDigest"), None);
    s.daemon.close().await;
}

#[test]
fn a_read_whose_owners_credential_is_revoked_while_it_runs_is_withheld() {
    local(withholds_a_read_whose_credential_changes(|s| {
        let (credentials, id) = (s.daemon.credentials.clone(), owner_credential(s));
        Box::new(move || {
            let revoked = credentials.revoke(&id).now_or_never().expect("a store in memory");
            assert!(revoked.unwrap());
        })
    }));
}

#[test]
fn a_read_whose_owners_credential_is_rotated_while_it_runs_is_withheld() {
    local(withholds_a_read_whose_credential_changes(|s| {
        let (credentials, id) = (s.daemon.credentials.clone(), owner_credential(s));
        Box::new(move || {
            let rotated = credentials.rotate(&id, Expiry::default());
            rotated.now_or_never().expect("a store in memory").unwrap();
        })
    }));
}

#[test]
fn a_result_whose_owners_credential_is_revoked_while_it_is_being_journaled_is_withheld() {
    local(async {
        let _on = coordinator_on();
        let held = HeldJournal::new();
        let journal: Rc<dyn CoordinatorJournal> = held.clone();
        let service = Service {
            journal: journal.clone(),
            ..waiting()
        };
        let script = service.script.clone();
        let s = Coordinated::start(service).await;
        let id = s.open().await;
        s.send(&id, "wait").await;
        prompted(&script).await;
        // The read completes and passes every check; its `tool.result` append is then held.
        let (started, release) = held.result.hold();
        let late = calling(&script, "list_runs");
        started.await;
        let revoked = s.daemon.credentials.revoke(&owner_credential(&s)).await;
        assert!(revoked.unwrap());
        release.resolve(());
        let answer = late.await.unwrap();
        assert_eq!(answer.is_error, Some(true));
        let told = text_of(&answer);
        assert!(told.contains("AUTH_INVALID"), "{told}");
        assert!(!told.contains("run-parent"), "{told}");
        // Produced, and recorded as such; then recorded withheld, never delivered.
        let settled = |thread: &Json| only_call(thread).get("delivery").is_some();
        let thread = journaled_once(&journal, &id, settled).await;
        assert_withheld(only_call(&thread), "AUTH_INVALID");
        s.daemon.close().await;
    });
}

/// The call's result was produced, and then not handed over because of `code`.
#[track_caller]
fn assert_withheld(call: &Json, code: &str) {
    let expected = json!({
        "result": { "outcome": "ok" },
        "delivery": { "outcome": "withheld", "code": code },
    });
    assert_includes(call, expected);
    let digest = call["result"]["resultDigest"].as_str();
    assert!(digest.is_some_and(|digest| digest.starts_with("sha256:")), "{call}");
}

#[test]
fn a_result_whose_session_is_stopped_while_it_is_being_journaled_is_withheld_and_the_turn_waits_for_it() {
    local(async {
        let _on = coordinator_on();
        let held = HeldJournal::new();
        let journal: Rc<dyn CoordinatorJournal> = held.clone();
        let service = Service {
            journal: journal.clone(),
            ..waiting()
        };
        let script = service.script.clone();
        let s = Coordinated::start(service).await;
        let id = s.open().await;
        let turn = s.send(&id, "wait").await;
        prompted(&script).await;
        let (started, release) = held.result.hold();
        let late = calling(&script, "list_runs");
        started.await;
        // The owner stops everything while the result is being written: the call is still outstanding, so
        // the turn cannot finish until its delivery is settled.
        let stopping = s.call("coordinator.stop", json!({}));
        let releasing = async {
            until(|| script.record(0).closed.get()).await;
            assert_eq!(journaled(&journal, &id).await["runningTurn"], json!(turn));
            release.resolve(());
        };
        let (stopped, ()) = tokio::join!(stopping, releasing);
        assert_includes(&stopped.unwrap(), json!({ "turnsCancelled": 1 }));
        let answer = late.await.unwrap();
        assert_eq!(answer.is_error, Some(true));
        let told = text_of(&answer);
        assert!(told.contains("withheld"), "{told}");
        assert!(!told.contains("run-parent"), "{told}");
        let written = types(&journal, &id).await;
        let last = ["tool.result", "tool.delivered", "turn.finished"];
        assert_eq!(written[written.len() - 3..], last);
        let thread = journaled(&journal, &id).await;
        assert_withheld(only_call(&thread), "turn-ended");
        assert_includes(&thread["turns"][&turn], json!({ "status": "cancelled" }));
        s.daemon.close().await;
    });
}
