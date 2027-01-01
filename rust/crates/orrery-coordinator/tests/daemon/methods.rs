//! The coordinator's thread methods over the daemon (#1880, protocol 2.83): each through the real
//! transport and guard, HTTP and the socket, with the stub service over a thread journal in memory.
//! Synthetic credentials only.
//!
//! From packages/daemon/test/coordinator-methods-1880.test.ts.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::audit::target_of;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope};
use orrery_base::{Json, Result, iso_from_ms, json};
use orrery_coordinator::coordinator_model::{CoordinatorModel, StubCoordinatorModel};
use orrery_core::coordinator::{CoordinatorThreadState, reduce_coordinator_thread};
use orrery_js::json::{stringify, to_value};
use orrery_model::features::only_features;
use orrery_model::{CoordinatorEvent, CoordinatorEventInput, MutationActor};
use orrery_protocol::PROTOCOL_VERSION;
use orrery_protocol::generated::coordinator::{
    COORDINATOR_CHANGED, COORDINATOR_METHODS, COORDINATOR_READ_METHODS, COORDINATOR_THREAD_PAGE_BYTES,
    COORDINATOR_WRITE_METHODS, CoordinatorThreadResult, CoordinatorThreadView, CoordinatorThreadsListResult,
};
use orrery_schema::Parse;
use orrery_server::CoordinatorSource;
use orrery_store::{
    CoordinatorDurableAppend, CoordinatorJournal, CoordinatorJournalOptions, CoordinatorLog,
    InMemoryCoordinatorJournal, JsonlCoordinatorJournal,
};
use orrery_testkit::{local, until};
use pretty_assertions::assert_eq;

use crate::daemon::{Answer, Daemon, Parts, hello, refused};
use crate::fixture::Fixture;
use crate::support::{
    assert_includes, assert_refused, coordinator_on, event_input, from_agent, from_daemon, from_person, refusal, typed,
};

/// What a refusal of a thread the caller cannot see is.
const NOT_FOUND: (&str, Option<&str>) = ("COORDINATOR_INVALID", Some("not-found"));

/// Write a whole history at once (appending 2,000 events one by one is quadratic).
async fn seed(journal: &InMemoryCoordinatorJournal, thread: &str, events: &[CoordinatorEvent]) {
    // Only a journal that replays.
    reduce_coordinator_thread(events, CoordinatorThreadState::default()).unwrap();
    let mut whole = |_| Ok(Some(events.to_vec()));
    journal.log().rewrite(thread, &mut whole).await.unwrap();
}

/// Events from `(type, origin, payload)`, `seq` from 0 and one second apart, each read by its schema.
fn history(inputs: &[(&str, Json, Json)]) -> Vec<CoordinatorEvent> {
    // 2026-12-10T00:00:00Z.
    let start = 1_796_860_800_000;
    let events = (0..).zip(inputs).map(|(seq, (kind, origin, payload))| {
        let event = json!({
            "type": kind,
            "origin": origin,
            "payload": payload,
            "id": format!("cev_{seq}"),
            "seq": seq,
            "at": iso_from_ms(start + seq * 1000),
        });
        CoordinatorEvent::parse(&event).unwrap()
    });
    events.collect()
}

struct Setup {
    daemon: Daemon,
    journal: Rc<InMemoryCoordinatorJournal>,
    owner: String,
    /// A second person with the grant: their threads and the owner's never meet.
    other: String,
    operator: String,
    viewer: String,
    client: String,
    /// Holds the grant by name whatever the flag says.
    holder: String,
}

/// A daemon that reads and drives an empty store, with the stub over a journal in memory.
async fn setup() -> Setup {
    setup_with(false, true).await
}

async fn setup_with(read_only: bool, coordinator: bool) -> Setup {
    let journal = Rc::new(InMemoryCoordinatorJournal::in_memory(
        CoordinatorJournalOptions::default(),
    ));
    let stub = || CoordinatorSource::Model(Rc::new(StubCoordinatorModel::new(journal.clone(), None, None)));
    let parts = Parts {
        read_only,
        coordinator: coordinator.then(stub),
        ..Parts::over(Fixture::empty())
    };
    let daemon = Daemon::start(parts).await;
    let holder = IssueOptions {
        principal: "holder".to_owned(),
        permissions: Some(vec![Permission::RunsRead, Permission::CoordinatorUse]),
        scope: Some(scope(RunScope::All)),
        ..IssueOptions::default()
    };
    Setup {
        journal,
        owner: daemon.issue("laptop", PresetName::Owner).await.token,
        other: daemon.issue("desk", PresetName::Owner).await.token,
        operator: daemon.issue("ops", PresetName::Operator).await.token,
        viewer: daemon.issue("viewer", PresetName::Viewer).await.token,
        client: daemon.issue("bot", PresetName::Client).await.token,
        holder: daemon.credentials.issue(holder).await.unwrap().token,
        daemon,
    }
}

fn scope(runs: RunScope) -> ResourceScope {
    ResourceScope {
        workflows: Grant::All,
        runs,
        plans: None,
    }
}

impl Setup {
    async fn owner(&self, method: &str, params: Json) -> Answer {
        self.daemon.call(&self.owner, method, params).await
    }

    async fn other(&self, method: &str, params: Json) -> Answer {
        self.daemon.call(&self.other, method, params).await
    }

    /// A new thread of the owner.
    async fn open(&self) -> String {
        thread_of(self.owner("coordinator.threads.open", json!({})).await).id
    }

    /// The owner's thread, as the first page of it.
    async fn thread(&self, id: &str) -> CoordinatorThreadView {
        thread_of(self.owner("coordinator.threads.get", json!({ "threadId": id })).await)
    }
}

#[track_caller]
fn page_of(answer: Answer) -> CoordinatorThreadResult {
    CoordinatorThreadResult::parse(&answer.unwrap()).unwrap()
}

#[track_caller]
fn thread_of(answer: Answer) -> CoordinatorThreadView {
    page_of(answer).thread
}

#[track_caller]
fn assert_lists_none(listed: &[String], methods: &[&str]) {
    for method in methods {
        assert!(!listed.iter().any(|name| name == method), "{method} is listed");
    }
}

#[track_caller]
fn assert_lists_all(listed: &[String], methods: &[&str]) {
    for method in methods {
        assert!(listed.iter().any(|name| name == method), "{method} is not listed");
    }
}

#[test]
fn with_the_flag_off_none_of_the_methods_is_listed_or_answered() {
    local(async {
        let _off = only_features(&[]);
        let s = setup().await;
        assert_lists_none(&s.daemon.methods(&s.owner).await, COORDINATOR_METHODS);
        // Issued with the flag off, the owner preset holds no coordinator grant.
        assert!(s.owner("coordinator.threads.list", json!({})).await.is_err());
        // Even a credential naming the grant finds an unknown method, as before.
        let unknown = s.daemon.call(&s.holder, "nothing.here", json!({})).await;
        assert_lists_none(&s.daemon.methods(&s.holder).await, COORDINATOR_METHODS);
        for method in COORDINATOR_METHODS {
            let answer = s.daemon.call(&s.holder, method, json!({})).await;
            assert_eq!(refused(&answer).0, refused(&unknown).0, "{method}");
        }
        s.daemon.close().await;
    });
}

#[test]
fn without_a_coordinator_source_none_of_the_methods_is_listed_even_with_the_flag_on() {
    local(async {
        let _on = coordinator_on();
        let s = setup_with(false, false).await;
        assert_lists_none(&s.daemon.methods(&s.owner).await, COORDINATOR_METHODS);
        s.daemon.close().await;
    });
}

#[test]
fn an_owner_opens_a_thread_and_reads_it_back_over_http_and_the_socket() {
    local(async {
        let _on = coordinator_on();
        let s = setup().await;
        let greeted = s.owner("hello", hello()).await.unwrap();
        assert_eq!(greeted["protocol"], to_value(&PROTOCOL_VERSION));
        assert_lists_all(&s.daemon.methods(&s.owner).await, COORDINATOR_METHODS);

        let socket = s.daemon.socket(&s.owner).await;
        socket.call("subscribe", json!({})).await.unwrap();

        let opened = s
            .owner("coordinator.threads.open", json!({ "title": "Nightly builds" }))
            .await;
        let thread = thread_of(opened);
        assert_includes(
            &thread,
            json!({ "owner": "laptop", "title": "Nightly builds", "status": "open", "messageCount": 0 }),
        );
        let id = thread.id;

        let text = "What failed last night?";
        let sent = s
            .owner("coordinator.send", json!({ "threadId": id, "text": text }))
            .await
            .unwrap();
        // The stub has no agent: the message is recorded and no turn starts.
        assert_includes(&sent, json!({ "threadId": id, "seq": 1 }));
        assert_eq!(sent.get("turnId"), None);

        let over_http = s.thread(&id).await;
        assert_includes(&over_http.messages, json!([{ "seq": 1, "role": "user", "text": text }]));
        assert_eq!(over_http.last_seq, 1);

        let over_socket = socket.call("coordinator.threads.get", json!({ "threadId": id })).await;
        assert_eq!(thread_of(over_socket), over_http);
        let after = json!({ "threadId": id, "afterSeq": 1 });
        let after = thread_of(socket.call("coordinator.threads.get", after).await);
        assert_eq!(after.messages, []);

        let listed = socket.call("coordinator.threads.list", json!({})).await.unwrap();
        let listed = CoordinatorThreadsListResult::parse(&listed).unwrap();
        assert_eq!(ids(&listed), [id.as_str()]);
        assert_eq!(listed.total, 1);

        let changed = || socket.heard(COORDINATOR_CHANGED);
        assert_includes(
            &changed(),
            json!([
                { "threadId": id, "seq": 0, "status": "open" },
                { "threadId": id, "seq": 1, "status": "open" },
            ]),
        );

        let closed = s.owner("coordinator.threads.close", json!({ "threadId": id })).await;
        assert_includes(&thread_of(closed), json!({ "status": "closed" }));
        // Idempotent: a closed thread is answered as it is.
        let again = s.owner("coordinator.threads.close", json!({ "threadId": id })).await;
        assert!(again.is_ok(), "{again:?}");
        let late = s
            .owner("coordinator.send", json!({ "threadId": id, "text": "again" }))
            .await;
        assert_eq!(refused(&late), ("COORDINATOR_INVALID", Some("closed")));
        until(|| {
            let last = changed().pop().unwrap();
            last["threadId"] == json!(id) && last["status"] == json!("closed")
        })
        .await;

        let open = s.owner("coordinator.threads.list", json!({ "status": "open" })).await;
        assert_eq!(open.unwrap()["threads"], json!([]));
        s.daemon.close().await;
    });
}

fn ids(page: &CoordinatorThreadsListResult) -> Vec<&str> {
    page.threads.iter().map(|thread| thread.id.as_str()).collect()
}

#[test]
fn a_viewer_an_operator_and_a_bounded_client_are_refused_and_listed_none_of_the_methods() {
    local(async {
        let _on = coordinator_on();
        let s = setup().await;
        for token in [&s.viewer, &s.operator, &s.client] {
            assert_lists_none(&s.daemon.methods(token).await, COORDINATOR_METHODS);
            for method in [
                "coordinator.threads.list",
                "coordinator.threads.open",
                "coordinator.stop",
            ] {
                let answer = s.daemon.call(token, method, json!({})).await;
                assert_eq!(refused(&answer).0, "AUTH_FORBIDDEN", "{method}");
            }
        }
        s.daemon.close().await;
    });
}

#[test]
fn one_principals_threads_answer_another_as_threads_that_do_not_exist() {
    local(async {
        let _on = coordinator_on();
        let s = setup().await;
        let listener = s.daemon.socket(&s.other).await;
        listener.call("subscribe", json!({})).await.unwrap();
        let id = s.open().await;
        assert_kept_from_the_other(&s, &id).await;
        let mine = json!({ "threadId": id, "text": "only mine" });
        s.owner("coordinator.send", mine).await.unwrap();
        // The other principal hears nothing of a thread that is not theirs: its own thread's frame, sent
        // after the owner's write, is the first and only one it hears.
        let theirs = thread_of(listener.call("coordinator.threads.open", json!({})).await).id;
        until(|| !listener.heard(COORDINATOR_CHANGED).is_empty()).await;
        assert_includes(&listener.heard(COORDINATOR_CHANGED), json!([{ "threadId": theirs }]));
        s.daemon.close().await;
    });
}

/// The other principal is answered nothing of the thread `id`, as of a thread that does not exist.
async fn assert_kept_from_the_other(s: &Setup, id: &str) {
    for id in [id, "thr_00000000000000000000000000"] {
        for (method, params) in [
            ("coordinator.threads.get", json!({ "threadId": id })),
            ("coordinator.send", json!({ "threadId": id, "text": "hi" })),
            ("coordinator.threads.close", json!({ "threadId": id })),
            ("coordinator.cancelTurn", json!({ "threadId": id, "turnId": "turn_1" })),
            ("coordinator.tools.list", json!({ "threadId": id })),
        ] {
            let answer = s.other(method, params).await;
            assert_eq!(refused(&answer), NOT_FOUND, "{method}");
        }
    }
    let listed = s.other("coordinator.threads.list", json!({})).await.unwrap();
    assert_eq!(listed["threads"], json!([]));
}

#[test]
fn the_stub_answers_the_turn_stop_and_tool_methods_without_an_agent() {
    local(async {
        let _on = coordinator_on();
        let s = setup().await;
        let id = s.open().await;
        let cancelled = s
            .owner("coordinator.cancelTurn", json!({ "threadId": id, "turnId": "turn_1" }))
            .await;
        assert_includes(
            &cancelled.unwrap(),
            json!({ "threadId": id, "turnId": "turn_1", "cancelled": false, "reason": "unknown" }),
        );
        let stopped = s.owner("coordinator.stop", json!({})).await.unwrap();
        assert_includes(
            &stopped,
            json!({ "sessionsClosed": 0, "turnsCancelled": 0, "mandatesEnded": 0 }),
        );
        let tools = s.owner("coordinator.tools.list", json!({ "threadId": id })).await;
        assert_includes(&tools.unwrap(), json!({ "tools": [] }));
        let call = json!({
            "threadId": id,
            "turnId": "turn_1",
            "callId": "call-1",
            "tool": "runs_list",
            "arguments": {},
        });
        let called = s.owner("coordinator.tools.call", call).await;
        assert_eq!(refused(&called), ("COORDINATOR_INVALID", Some("turn-not-running")));
        s.daemon.close().await;
    });
}

#[test]
fn a_cancel_ends_only_the_turn_it_names_and_says_why_when_that_turn_is_no_longer_running() {
    local(async {
        let _on = coordinator_on();
        let s = setup().await;
        let id = "thr_01JF0000000000000000000001";
        let person = || from_person("laptop");
        let started = |turn: &str| json!({ "turnId": turn, "cause": "message", "sessionId": "ses_1" });
        let events = history(&[
            ("thread.opened", person(), json!({ "threadId": id, "owner": "laptop" })),
            ("message.user", person(), json!({ "text": "first" })),
            ("turn.started", from_daemon(), started("turn_1")),
            (
                "turn.finished",
                from_daemon(),
                json!({ "turnId": "turn_1", "outcome": "completed" }),
            ),
            // Another client's message started a new turn before this client's Ctrl-C arrived.
            (
                "message.user",
                person(),
                json!({ "text": "second, from another client" }),
            ),
            ("turn.started", from_daemon(), started("turn_2")),
        ]);
        seed(&s.journal, id, &events).await;
        let cancel = async |turn: &str| {
            let params = json!({ "threadId": id, "turnId": turn });
            s.owner("coordinator.cancelTurn", params).await.unwrap()
        };
        // The stale cancel names turn_1: it ended, and turn_2 is left running.
        assert_includes(
            &cancel("turn_1").await,
            json!({ "turnId": "turn_1", "cancelled": false, "reason": "ended", "turnStatus": "completed" }),
        );
        assert_eq!(s.thread(id).await.running_turn.as_deref(), Some("turn_2"));
        assert_includes(
            &cancel("turn_9").await,
            json!({ "cancelled": false, "reason": "unknown" }),
        );
        let unnamed = s.owner("coordinator.cancelTurn", json!({ "threadId": id })).await;
        assert!(unnamed.is_err());
        // Another principal cannot cancel it, and learns nothing of it.
        let theirs = s
            .other("coordinator.cancelTurn", json!({ "threadId": id, "turnId": "turn_2" }))
            .await;
        assert_eq!(refused(&theirs), NOT_FOUND);
        assert_eq!(s.thread(id).await.running_turn.as_deref(), Some("turn_2"));
        // Naming the running turn ends it, once.
        assert_includes(
            &cancel("turn_2").await,
            json!({ "cancelled": true, "turnStatus": "cancelled" }),
        );
        let after = s.thread(id).await;
        assert_eq!(after.running_turn, None);
        let turn = after.turns.iter().find(|turn| turn.id == "turn_2").unwrap();
        assert_includes(turn, json!({ "status": "cancelled" }));
        assert_includes(
            &cancel("turn_2").await,
            json!({ "cancelled": false, "reason": "ended" }),
        );
        s.daemon.close().await;
    });
}

#[test]
fn a_read_only_daemon_lists_the_reads_only() {
    local(async {
        let _on = coordinator_on();
        let s = setup_with(true, true).await;
        let listed = s.daemon.methods(&s.owner).await;
        assert_lists_all(&listed, COORDINATOR_READ_METHODS);
        assert_lists_none(&listed, COORDINATOR_WRITE_METHODS);
        s.daemon.close().await;
    });
}

// The coordinator grant.

#[test]
fn the_owner_preset_holds_the_grant_only_while_the_flag_is_on_stored_apart() {
    local(async {
        let store = CredentialStore::in_memory().unwrap();
        let issue = async |principal: &str| {
            let options = IssueOptions {
                principal: principal.to_owned(),
                preset: Some(PresetName::Owner),
                ..IssueOptions::default()
            };
            store.issue(options).await.unwrap().credential
        };
        let on = coordinator_on();
        let with = issue("on").await;
        assert_eq!(with.coordinator_permissions, Some(vec![Permission::CoordinatorUse]));
        assert!(!with.permissions.contains(&Permission::CoordinatorUse));
        drop(on);
        let _off = only_features(&[]);
        let without = issue("off").await;
        assert_eq!(without.coordinator_permissions, None);
        assert!(!without.permissions.contains(&Permission::CoordinatorUse));
    });
}

#[test]
fn the_grant_is_workspace_wide_so_a_restricted_scope_cannot_be_issued_it() {
    local(async {
        let _on = coordinator_on();
        let store = CredentialStore::in_memory().unwrap();
        let options = IssueOptions {
            principal: "x".to_owned(),
            permissions: Some(vec![Permission::CoordinatorUse]),
            scope: Some(scope(RunScope::Owned)),
            ..IssueOptions::default()
        };
        let error = store.issue(options).await.unwrap_err();
        assert!(error.message().contains("whole workspace"), "{error}");
    });
}

// Paging coordinator.threads.get.

const LARGE_THREAD: &str = "thr_01JF0000000000000000000002";
const LARGE: usize = 30;
const TURNS: usize = 300;
const ACTIONS: usize = 40;

/// Thirty 60 KB messages (two-byte characters), 300 turns with a call each, 40 actions half decided.
fn large_journal() -> Vec<(&'static str, Json, Json)> {
    let person = || from_person("laptop");
    let agent = || from_agent("ses_1");
    let daemon = from_daemon;
    let opened = json!({ "threadId": LARGE_THREAD, "owner": "laptop", "title": "big" });
    let mut inputs = vec![("thread.opened", person(), opened)];
    for i in 0..LARGE {
        let text = format!("{i}:{}", "é".repeat(30_000));
        inputs.push(("message.user", person(), json!({ "text": text })));
    }
    for t in 0..TURNS + ACTIONS {
        let (turn, call) = (format!("turn_{t}"), format!("call_{t}"));
        let digest = format!("sha256:{t:064x}");
        let tool = if t < TURNS { "runs_list" } else { "runs_start" };
        let asked = json!({ "text": format!("ask {t}") });
        let started = json!({ "turnId": turn, "cause": "message", "sessionId": "ses_1" });
        let called = json!({ "turnId": turn, "callId": call, "tool": tool, "argsDigest": digest, "refs": [] });
        inputs.push(("message.user", person(), asked));
        inputs.push(("turn.started", daemon(), started));
        inputs.push(("tool.called", agent(), called));
        if t < TURNS {
            let result = json!({ "callId": call, "outcome": "ok", "refs": [format!("run_{t}")] });
            let answer = json!({ "turnId": turn, "text": format!("answer {t}") });
            let finished = json!({ "turnId": turn, "outcome": "completed" });
            inputs.push(("tool.result", daemon(), result));
            inputs.push(("message.agent", agent(), answer));
            inputs.push(("turn.finished", daemon(), finished));
        } else {
            let proposed = json!({
                "actionId": format!("act_{t}"),
                "callId": call,
                "tool": "runs_start",
                "effect": "run",
                "argsDigest": digest,
                "expiresAt": "2027-01-01T00:00:00.000Z",
            });
            let result = json!({ "callId": call, "outcome": "waiting", "refs": [] });
            let finished = json!({ "turnId": turn, "outcome": "waiting" });
            inputs.push(("action.proposed", daemon(), proposed));
            inputs.push(("tool.result", daemon(), result));
            inputs.push(("turn.finished", daemon(), finished));
        }
    }
    // Half the actions decided later, so their calls' and actions' positions move past their turns.
    for t in (TURNS..TURNS + ACTIONS).step_by(2) {
        let decided = json!({ "actionId": format!("act_{t}"), "decision": "denied" });
        inputs.push(("action.decided", person(), decided));
    }
    inputs
}

/// `params` with the fields of `more`.
fn with(mut params: Json, more: Json) -> Json {
    for (name, value) in more.as_object().unwrap() {
        params[name] = value.clone();
    }
    params
}

fn limited(params: Json, limit: Option<usize>) -> Json {
    match limit {
        Some(limit) => with(params, json!({ "limit": limit })),
        None => params,
    }
}

/// One page of the large thread, and how many bytes its answer is.
async fn page(s: &Setup, params: Json) -> (CoordinatorThreadResult, usize) {
    let params = with(json!({ "threadId": LARGE_THREAD }), params);
    let result = s.owner("coordinator.threads.get", params).await.unwrap();
    let read = CoordinatorThreadResult::parse(&result).unwrap();
    let answer = json!({ "kind": "response", "id": 1, "ok": true, "result": result });
    (read, stringify(&answer).len())
}

/// Read every page from `start`, checking each against its bounds.
async fn walk(s: &Setup, start: Json, limit: Option<usize>) -> Vec<CoordinatorThreadResult> {
    let mut pages = Vec::new();
    let mut params = limited(start, limit);
    for _ in 0..2_000 {
        let (page, bytes) = page(s, params).await;
        let thread = &page.thread;
        let count = thread.messages.len() + thread.turns.len() + thread.tool_calls.len() + thread.actions.len();
        assert!(count <= limit.unwrap_or(200), "{count} items");
        assert!(page.complete || count > 0, "a page of nothing that is not the last");
        // The items are bounded, and the whole answer with them.
        assert!(
            bytes < usize::try_from(COORDINATOR_THREAD_PAGE_BYTES).unwrap() + 4_096,
            "{bytes} bytes"
        );
        params = limited(json!({ "cursor": page.next_cursor }), limit);
        let complete = page.complete;
        pages.push(page);
        if complete {
            return pages;
        }
    }
    panic!("never completed");
}

/// Every page's items by kind and id, as a follower keeps them.
#[derive(Default)]
struct Followed {
    /// In the order they came.
    messages: Vec<i64>,
    turns: HashSet<String>,
    tool_calls: HashSet<String>,
    actions: HashMap<String, Json>,
}

fn fold(pages: &[CoordinatorThreadResult]) -> Followed {
    let mut state = Followed::default();
    for thread in pages.iter().map(|page| &page.thread) {
        for message in &thread.messages {
            assert!(!state.messages.contains(&message.seq), "message {} twice", message.seq);
            state.messages.push(message.seq);
        }
        state.turns.extend(thread.turns.iter().map(|turn| turn.id.clone()));
        state
            .tool_calls
            .extend(thread.tool_calls.iter().map(|call| call.id.clone()));
        let actions = thread.actions.iter();
        state
            .actions
            .extend(actions.map(|action| (action.id.clone(), to_value(&action.status))));
    }
    state
}

fn texts(pages: &[CoordinatorThreadResult]) -> Vec<&str> {
    let messages = pages.iter().flat_map(|page| &page.thread.messages);
    messages.map(|message| message.text.as_str()).collect()
}

#[test]
fn every_page_is_bounded_over_all_four_collections_and_a_large_journal_is_read_whole_by_cursor() {
    local(async {
        let _on = coordinator_on();
        let s = setup().await;
        let events = history(&large_journal());
        seed(&s.journal, LARGE_THREAD, &events).await;
        let truth = reduce_coordinator_thread(&events, CoordinatorThreadState::default());
        let truth = truth.unwrap().thread.unwrap();
        let page_bytes = usize::try_from(COORDINATOR_THREAD_PAGE_BYTES).unwrap();
        assert!(stringify(&truth).len() > 3 * page_bytes);

        // The default limit: the large messages hit the byte bound first.
        let by_bytes = walk(&s, json!({}), None).await;
        assert!(by_bytes.len() > 3);
        // A small limit: the count bound, with cursors inside one event's group.
        let by_count = walk(&s, json!({}), Some(7)).await;
        for pages in [&by_bytes, &by_count] {
            let state = fold(pages);
            let expected: Vec<i64> = truth.messages.iter().map(|message| message.seq).collect();
            assert_eq!(state.messages, expected);
            assert_eq!(
                [state.turns.len(), state.tool_calls.len(), state.actions.len()],
                [truth.turns.len(), truth.tool_calls.len(), truth.actions.len()],
            );
            assert_eq!(state.actions[&format!("act_{TURNS}")], json!("denied"));
            assert_eq!(state.actions[&format!("act_{}", TURNS + 1)], json!("proposed"));
            let (last, before) = pages.split_last().unwrap();
            assert_eq!(last.next_cursor, (events.len() - 1).to_string());
            assert!(before.iter().all(|page| !page.complete));
        }

        // Recovery: what changes after a complete page is read from its cursor, and only that.
        let cursor = &by_count.last().unwrap().next_cursor;
        let one_more = json!({ "threadId": LARGE_THREAD, "text": "one more" });
        s.owner("coordinator.send", one_more).await.unwrap();
        let more = walk(&s, json!({ "cursor": cursor }), None).await;
        assert_eq!(texts(&more), ["one more"]);
        let others = |page: &CoordinatorThreadResult| {
            page.thread.turns.len() + page.thread.tool_calls.len() + page.thread.actions.len()
        };
        assert_eq!(more.iter().map(others).sum::<usize>(), 0);

        // Closing withdraws twenty actions in one event: they come again, changed, even split three to
        // a page.
        let cursor = &more.last().unwrap().next_cursor;
        s.owner("coordinator.threads.close", json!({ "threadId": LARGE_THREAD }))
            .await
            .unwrap();
        let withdrawn = walk(&s, json!({ "cursor": cursor }), Some(3)).await;
        assert!(withdrawn.len() > 6);
        let actions: Vec<_> = withdrawn.iter().flat_map(|page| &page.thread.actions).collect();
        assert_eq!(actions.len(), ACTIONS / 2);
        let distinct: HashSet<_> = actions.iter().map(|action| &action.id).collect();
        assert_eq!(distinct.len(), ACTIONS / 2);
        for action in actions {
            assert_includes(action, json!({ "status": "withdrawn", "changedSeq": events.len() + 1 }));
        }

        // afterSeq starts from a journal position; both at once is refused.
        let (since, _) = page(&s, json!({ "afterSeq": events.len() - 1 })).await;
        assert_eq!(texts(&[since]), ["one more"]);
        let get = async |params| {
            let params = with(json!({ "threadId": LARGE_THREAD }), params);
            s.owner("coordinator.threads.get", params).await
        };
        let both = get(json!({ "afterSeq": 1, "cursor": "1" })).await;
        assert_eq!(refused(&both), ("COORDINATOR_INVALID", Some("cursor")));
        assert!(get(json!({ "cursor": "x y" })).await.is_err());
        assert!(get(json!({ "limit": 501 })).await.is_err());
        s.daemon.close().await;
    });
}

#[test]
fn another_principal_is_given_nothing_for_a_cursor_into_a_thread_that_is_not_theirs() {
    local(async {
        let _on = coordinator_on();
        let s = setup().await;
        seed(&s.journal, LARGE_THREAD, &history(&large_journal()[..40])).await;
        let (first, _) = page(&s, json!({ "limit": 5 })).await;
        assert!(!first.complete);
        let cursor = first.next_cursor;
        let unknown = json!({ "threadId": "thr_00000000000000000000000000", "cursor": cursor });
        let unknown = s.other("coordinator.threads.get", unknown).await;
        assert_eq!(refused(&unknown), NOT_FOUND);
        for params in [json!({ "cursor": cursor }), json!({ "afterSeq": -1 }), json!({})] {
            let params = with(json!({ "threadId": LARGE_THREAD }), params);
            let answer = s.other("coordinator.threads.get", params).await;
            // Exactly as a thread that does not exist answers.
            assert_eq!(refused(&answer), NOT_FOUND);
            let error = answer.unwrap_err();
            assert_includes(&error, json!({ "details": { "threadId": LARGE_THREAD } }));
            assert!(!stringify(&error).contains('é'));
        }
        s.daemon.close().await;
    });
}

// The stub coordinator model's edges (#1880).

/// The flag in the journal's own environment, whatever the process's says.
fn flagged() -> CoordinatorJournalOptions {
    CoordinatorJournalOptions {
        env: Some(Rc::new(|name| {
            (name == "ORRERY_EXPERIMENTAL").then(|| "coordinator".to_owned())
        })),
        ..CoordinatorJournalOptions::default()
    }
}

fn laptop() -> MutationActor {
    MutationActor::new("laptop".to_owned())
}

/// A journal whose next append lets another writer close the thread first, as a concurrent call would.
struct RacingJournal {
    inner: InMemoryCoordinatorJournal,
    closes_first: RefCell<Option<String>>,
}

#[async_trait(?Send)]
impl CoordinatorJournal for RacingJournal {
    async fn append(&self, thread_id: &str, input: CoordinatorEventInput) -> Result<CoordinatorEvent> {
        let closes = self.closes_first.take();
        if let Some(closes) = closes {
            let closed = event_input("thread.closed", from_person("laptop"), json!({}));
            self.inner.append(&closes, closed).await?;
        }
        self.inner.append(thread_id, input).await
    }
    async fn append_durable(&self, thread_id: &str, input: CoordinatorEventInput) -> Result<CoordinatorDurableAppend> {
        self.inner.append_durable(thread_id, input).await
    }
    async fn read(&self, thread_id: &str) -> Result<Vec<CoordinatorEvent>> {
        self.inner.read(thread_id).await
    }
    async fn state(&self, thread_id: &str) -> Result<CoordinatorThreadState> {
        self.inner.state(thread_id).await
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.inner.list().await
    }
    async fn purge(&self, thread_id: &str) -> Result<usize> {
        self.inner.purge(thread_id).await
    }
}

#[test]
fn a_close_that_lost_to_another_close_and_a_send_that_lost_to_a_close_answer_as_closed() {
    local(async {
        let journal = Rc::new(RacingJournal {
            inner: InMemoryCoordinatorJournal::in_memory(flagged()),
            closes_first: RefCell::default(),
        });
        let model = StubCoordinatorModel::new(journal.clone(), None, None);
        let laptop = laptop();
        let open = async || {
            let opened = model.open(typed(json!({})), Some(&laptop)).await;
            opened.unwrap().thread.id
        };
        let first = open().await;
        journal.closes_first.replace(Some(first.clone()));
        let closed = model.close(typed(json!({ "threadId": first })), Some(&laptop)).await;
        assert_includes(&closed.unwrap().thread, json!({ "status": "closed" }));

        let second = open().await;
        journal.closes_first.replace(Some(second.clone()));
        let late = typed(json!({ "threadId": second, "text": "late" }));
        let sent = model.send(late, Some(&laptop)).await;
        assert_refused(sent, "COORDINATOR_INVALID", Some("closed"));
    });
}

/// The ids of every page of `limit`, each saying that there are `total`.
async fn listed(model: &StubCoordinatorModel, limit: usize, total: usize) -> Vec<String> {
    let mut seen = Vec::new();
    let mut cursor = None;
    for _ in 0..10 {
        let params = with(json!({ "limit": limit }), cursor.take().unwrap_or(json!({})));
        let page = model.list(typed(params), Some(&laptop())).await.unwrap();
        let page = CoordinatorThreadsListResult::parse(&to_value(&page)).unwrap();
        assert_eq!(page.total, i64::try_from(total).unwrap());
        seen.extend(ids(&page).into_iter().map(str::to_owned));
        match page.next_cursor {
            Some(next) => cursor = Some(json!({ "cursor": next })),
            None => break,
        }
    }
    seen
}

#[test]
fn the_callers_threads_are_paged_by_cursor_and_a_journal_that_is_not_its_threads_is_skipped() {
    local(async {
        let journal = Rc::new(InMemoryCoordinatorJournal::in_memory(flagged()));
        let model = StubCoordinatorModel::new(journal.clone(), None, None);
        let mut ids = Vec::new();
        for i in 0..5 {
            let titled = typed(json!({ "title": format!("t{i}") }));
            ids.push(model.open(titled, Some(&laptop())).await.unwrap().thread.id);
        }
        let desk = MutationActor::new("desk".to_owned());
        model.open(typed(json!({})), Some(&desk)).await.unwrap();
        // A copy of another thread's journal under a new id is neither listed nor readable there.
        let copy = "thr_01JF0000000000000000000009";
        let copied = journal.read(&ids[0]).await.unwrap();
        seed(&journal, copy, &copied).await;
        let mut seen = listed(&model, 2, 5).await;
        seen.sort();
        ids.sort();
        assert_eq!(seen, ids);
        let read = typed(json!({ "threadId": copy, "limit": 10 }));
        let (_, reason) = refusal(model.get(read, Some(&laptop())).await);
        assert_eq!(reason.as_deref(), Some("not-found"));
    });
}

#[test]
fn the_list_is_ordered_and_paged_by_instant_not_by_text_across_offsets_and_equal_instants() {
    local(async {
        let journal = Rc::new(InMemoryCoordinatorJournal::in_memory(flagged()));
        let model = StubCoordinatorModel::new(journal.clone(), None, None);
        let thread = |n: usize| format!("thr_01JF00000000000000000000{n}0");
        // The time of each thread's only event. Text order and instant order disagree.
        let times = [
            "2026-12-10T10:00:00+05:00", // 05:00Z, the largest string
            "2026-12-10T06:00:00Z",      // 06:00Z
            "2026-12-10T01:30:00-04:00", // 05:30Z, the smallest string
            // One instant, three spellings: the id decides, larger first.
            "2026-12-10T07:00:00Z",
            "2026-12-10T09:00:00+02:00",
            "2026-12-10T07:00:00.000+00:00",
            "2026-12-10T03:00:00-05:00", // 08:00Z, the newest
        ];
        for (n, at) in (1..).zip(times) {
            let event = json!({
                "id": "cev_0",
                "seq": 0,
                "at": at,
                "type": "thread.opened",
                "origin": from_person("laptop"),
                "payload": { "threadId": thread(n), "owner": "laptop" },
            });
            seed(&journal, &thread(n), &[CoordinatorEvent::parse(&event).unwrap()]).await;
        }
        let newest_first = [7, 6, 5, 4, 2, 3, 1].map(thread);

        // Every page size puts a boundary somewhere in the equal-instant group or between offsets.
        for limit in 1..=times.len() {
            let seen = listed(&model, limit, times.len()).await;
            assert_eq!(seen, newest_first, "limit {limit}");
        }

        // A cursor names the instant in UTC, so the same place is reached from any spelling of it.
        let laptop = laptop();
        let list = async |params| model.list(typed(params), Some(&laptop)).await;
        let first = list(json!({ "limit": 2 })).await.unwrap();
        let cursor = format!("2026-12-10T07:00:00.000Z~{}", thread(6));
        assert_eq!(first.next_cursor, Some(cursor));
        let same_instant = format!("2026-12-10T09:00:00+02:00~{}", thread(6));
        let after = list(json!({ "limit": 2, "cursor": same_instant })).await.unwrap();
        assert_eq!(ids(&after), [thread(5), thread(4)]);
        let no_time = format!("2026-19-40T00:00:00Z~{}", thread(6));
        let refused = list(json!({ "limit": 2, "cursor": no_time })).await;
        assert_refused(refused, "COORDINATOR_INVALID", Some("cursor"));
    });
}

#[test]
fn an_empty_store_lists_nothing_and_no_coordinator_directory_is_made() {
    local(async {
        let dir = tempfile::tempdir().unwrap();
        let journal = JsonlCoordinatorJournal::on_disk(dir.path().to_str().unwrap(), flagged());
        let model = StubCoordinatorModel::new(Rc::new(journal), None, None);
        let page = model.list(typed(json!({ "limit": 50 })), Some(&laptop())).await;
        assert_eq!(page.unwrap().threads, []);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    });
}

#[test]
fn an_audit_records_target_names_the_thread_turn_and_call_never_the_text() {
    let ids = json!({ "threadId": "thr_1", "turnId": "turn_1", "callId": "call_1" });
    let params = with(ids.clone(), json!({ "text": "secret plan" }));
    assert_eq!(to_value(&target_of(Some(&params), &[])), ids);
}
