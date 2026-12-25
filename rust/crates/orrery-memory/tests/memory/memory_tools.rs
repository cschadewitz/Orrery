//! packages/engine/test/memory-search.e2e.test.ts and memory-marks.e2e.test.ts: what the memory tools
//! themselves do, called as a session's relay calls them. What only the orchestrator decides (which
//! sessions are offered the tools, whose turn a call is in) is tested with it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_base::{
    AbortController, AbortSignal, Json, OrreryError, Promise, Resolver, Result, SystemClock, json, silent_logger,
};
use orrery_contracts::agents::{LocalMcpCallContext, LocalMcpServer, LocalMcpServerInfo, LocalMcpToolResult};
use orrery_core::memory::{MemorySearchResult, memory_entries};
use orrery_memory::*;
use orrery_model::*;
use orrery_run::orchestrator::run_lease_resource;
use orrery_run::run_context::{RunContext, RunContextDeps, WorkItemProjectionSink};
use orrery_schema::Parse;
use orrery_store::*;
use orrery_testkit::{local, settle};

use super::support::*;

const SEARCH_TAKES: &str = r#"memory_search takes {"query": text of 1 to 500 characters, "limit"?: 1 to 20}"#;
const MARK_TAKES: &str = r#"memory_mark takes {"label": 1 to 80 characters, "line"?: up to 300}"#;
const PROPOSE_TAKES: &str = concat!(
    r#"memory_propose takes {"kind": one of preference, convention, lesson, person, rationale, context, "#,
    r#""text": 1 to 1000 characters, "why"?, "topic"?: kebab-case}"#,
);
const SEARCH_OFF: &str = "memory search is turned off for this run";
const MARKS_OFF: &str = "marks are turned off for this run";
const PROPOSALS_OFF: &str = "proposals are turned off for this run";
const MARKS_BOUND: &str = "at most 10 marks per turn; this one was not kept";
const PROPOSALS_BOUND: &str = "at most 3 proposals per turn; this one was not kept";
const ENDED: &str = "the call ended before it was written";

fn text(text: &str) -> LocalMcpToolResult {
    LocalMcpToolResult::text(text)
}

fn error(text: &str) -> LocalMcpToolResult {
    LocalMcpToolResult::error(text)
}

/// The answer to a proposal kept as `id`.
fn proposed(id: &str) -> LocalMcpToolResult {
    text(&format!(
        "proposed as {id}; a person reviews it before any agent is told it"
    ))
}

fn in_turn(turn: &str) -> LocalMcpCallContext {
    LocalMcpCallContext {
        turn_id: Some(turn.to_owned()),
        ..LocalMcpCallContext::default()
    }
}

/// One call in `turn`, which nothing ends.
async fn call_in(server: &MemoryToolsServer, turn: &str, tool: &str, args: Json) -> LocalMcpToolResult {
    let answer = server.call(tool, args, AbortSignal::never(), in_turn(turn)).await;
    answer.unwrap()
}

async fn call(server: &MemoryToolsServer, tool: &str, args: Json) -> LocalMcpToolResult {
    call_in(server, "turn-1", tool, args).await
}

fn a_mark() -> Json {
    json!({ "label": "x" })
}

fn a_note() -> Json {
    json!({ "kind": "lesson", "text": "t" })
}

fn found(text: &str) -> MemorySearchResult {
    MemorySearchResult {
        text: text.to_owned(),
        entries: Vec::new(),
        omitted: 0,
    }
}

fn searching(
    search: impl Fn(SearchArgs, AbortSignal) -> Result<Option<MemorySearchResult>> + 'static,
) -> MemoryToolHandlers {
    let search: SearchHandler = Rc::new(move |args, signal| {
        let found = search(args, signal);
        Box::pin(async { found })
    });
    MemoryToolHandlers {
        search: Some(search),
        ..MemoryToolHandlers::default()
    }
}

fn marking(mark: impl Fn(MarkArgs, MemoryCommit) -> Result<MemoryMarked> + 'static) -> MemoryToolHandlers {
    let mark: MarkHandler = Rc::new(move |args, commit| {
        let marked = mark(args, commit);
        Box::pin(async { marked })
    });
    MemoryToolHandlers {
        mark: Some(mark),
        ..MemoryToolHandlers::default()
    }
}

fn proposing(propose: impl Fn(ProposeArgs, MemoryCommit) -> Result<MemoryProposed> + 'static) -> MemoryToolHandlers {
    let propose: ProposeHandler = Rc::new(move |args, commit| {
        let proposed = propose(args, commit);
        Box::pin(async { proposed })
    });
    MemoryToolHandlers {
        propose: Some(propose),
        ..MemoryToolHandlers::default()
    }
}

/// What a server's handlers were given, in order.
type Given = Rc<RefCell<Vec<Json>>>;

/// Handlers that all succeed at once.
fn willing() -> (MemoryToolHandlers, Given) {
    let given = Given::default();
    let (searched, marked, noted) = (given.clone(), given.clone(), given.clone());
    let handlers = MemoryToolHandlers {
        search: searching(move |args, _| {
            searched.borrow_mut().push(orrery_js::json::to_value(&args));
            Ok(Some(found("found")))
        })
        .search,
        mark: marking(move |args, _| {
            marked.borrow_mut().push(orrery_js::json::to_value(&args));
            Ok(MemoryMarked::Recorded)
        })
        .mark,
        propose: proposing(move |args, _| {
            noted.borrow_mut().push(orrery_js::json::to_value(&args));
            Ok(MemoryProposed::Proposed { id: "mem_1".to_owned() })
        })
        .propose,
    };
    (handlers, given)
}

/// Every one of `refused` is answered `takes` and reaches no handler.
async fn refuses(tool: &str, takes: &str, refused: Vec<Json>) {
    let (handlers, given) = willing();
    let server = memory_tools_server(handlers, None);
    for args in refused {
        assert_eq!(call(&server, tool, args.clone()).await, error(takes), "{args}");
    }
    assert_eq!(*given.borrow(), [] as [Json; 0]);
}

/// Each pair's first is taken, and reaches the handler as its second.
async fn takes(tool: &str, taken: Vec<(Json, Json)>) {
    for (args, reaches) in taken {
        let (handlers, given) = willing();
        let answer = call(&memory_tools_server(handlers, None), tool, args.clone()).await;
        assert_eq!(answer.is_error, None, "{args}");
        assert_eq!(*given.borrow(), [reaches]);
    }
}

/// `args`, reaching the handler as they are.
fn same(args: Json) -> (Json, Json) {
    (args.clone(), args)
}

/// The opt-in was turned off while a write waited: nothing was written.
#[derive(Debug)]
struct TurnedOff;

impl std::fmt::Display for TurnedOff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("turned off")
    }
}

impl std::error::Error for TurnedOff {}

/// `written`, or `off` when it was refused because the opt-in was turned off.
fn unless_off<T>(written: Result<T>, off: T) -> Result<T> {
    match written {
        Err(error) if error.downcast_ref::<TurnedOff>().is_some() => Ok(off),
        written => written,
    }
}

/// What a session's handlers share: its run, the settings it was admitted under, and the source.
#[derive(Clone)]
struct Scope {
    rc: Rc<RunContext>,
    source: Rc<dyn MemoryToolsSource>,
    admitted: Option<MemoryBriefConfig>,
}

impl Scope {
    fn offered(&self) -> MemoryToolsOffered {
        self.source.offered(self.admitted.as_ref())
    }

    /// A write's last check: the opt-in still holds, then the call does.
    fn last_check(&self, commit: MemoryCommit) -> MemoryCommit {
        let scope = self.clone();
        Rc::new(move || match scope.offered().marks {
            true => commit(),
            false => Err(OrreryError::foreign(TurnedOff)),
        })
    }

    fn redacted(&self, text: &str) -> String {
        self.rc.redact_secrets(json!(text)).as_str().unwrap().to_owned()
    }

    async fn search(self, args: SearchArgs, signal: AbortSignal) -> Result<Option<MemorySearchResult>> {
        let call = MemorySearchCall {
            run_id: self.rc.id.clone(),
            run: self.admitted.clone(),
            query: args.query,
            limit: args.limit,
            signal,
        };
        self.source.search(call).await
    }

    async fn mark(self, mark: MarkArgs, commit: MemoryCommit) -> Result<MemoryMarked> {
        if !self.offered().marks {
            return Ok(MemoryMarked::Off);
        }
        let label = self.redacted(&mark.label);
        let line = mark.line.map(|line| self.redacted(&line));
        let marked = AgentMemoryMarked {
            line: line.filter(|line| !line.is_empty()),
            ..AgentMemoryMarked::new(STEP.to_owned(), "sess_1".to_owned(), label)
        };
        let last_check = self.last_check(commit);
        let written = self
            .rc
            .emit_prepared(marked, Box::new(move || Box::pin(async move { last_check() })))
            .await;
        unless_off(written.map(|_| MemoryMarked::Recorded), MemoryMarked::Off)
    }

    async fn propose(self, note: ProposeArgs, commit: MemoryCommit) -> Result<MemoryProposed> {
        if !self.offered().marks {
            return Ok(MemoryProposed::Off);
        }
        let call = MemoryProposeCall {
            run_id: self.rc.id.clone(),
            run: self.admitted.clone(),
            agent_id: "local-a".to_owned(),
            note: ProposeArgs {
                kind: note.kind,
                text: self.redacted(&note.text),
                why: note.why.map(|why| self.redacted(&why)),
                topic: note.topic.filter(|topic| !self.rc.holds_protected_value(topic)),
            },
            guard: self.last_check(commit),
        };
        unless_off(self.source.propose(call).await, MemoryProposed::Off)
    }

    /// The orchestrator makes these handlers (`memoryToolServers` in orchestrator.ts). Until its Rust
    /// does, they are written out here over the run's real context, less the cut to a mark's longest.
    fn handlers(self) -> MemoryToolHandlers {
        let MemoryToolsOffered { search, marks } = self.offered();
        let (searching, marking, proposing) = (self.clone(), self.clone(), self);
        let search_with: SearchHandler = Rc::new(move |args, signal| Box::pin(searching.clone().search(args, signal)));
        let mark_with: MarkHandler = Rc::new(move |mark, commit| Box::pin(marking.clone().mark(mark, commit)));
        let propose_with: ProposeHandler =
            Rc::new(move |note, commit| Box::pin(proposing.clone().propose(note, commit)));
        MemoryToolHandlers {
            search: search.then_some(search_with),
            mark: marks.then_some(mark_with),
            propose: marks.then_some(propose_with),
        }
    }
}

const RUN: &str = "run_marks";
const STEP: &str = "step_work";

/// A session of the `work` step of the owner's run [`RUN`], which holds its run's lease.
struct Session {
    stores: Rc<Stores>,
    rc: Rc<RunContext>,
    server: Rc<MemoryToolsServer>,
}

impl Session {
    async fn open(
        stores: &Rc<Stores>,
        source: Rc<dyn MemoryToolsSource>,
        admitted: Option<MemoryBriefConfig>,
        secret: Option<&str>,
    ) -> Session {
        struct NoWorkItems;
        #[async_trait(?Send)]
        impl WorkItemProjectionSink for NoWorkItems {
            async fn project(&self, _: &Stores, _: &RunState, _: &str, _: &str) -> Result<()> {
                Ok(())
            }
        }
        if stores.events.read(RUN).await.unwrap().is_empty() {
            owners_run(stores, RUN).await;
        }
        let definition = json!({
            "id": "wf", "version": "1", "name": "marks", "start": "work",
            "nodes": { "work": { "type": "agent", "agent": "local-a", "prompt": "Go." }, "done": { "type": "end" } },
            "edges": [{ "from": "work", "to": "done" }],
        });
        let deps = RunContextDeps {
            stores: stores.clone(),
            clock: Rc::new(SystemClock),
            logger: silent_logger(),
            load_state: Rc::new(|_| unreachable!("a memory tool reads no other run")),
            work_items: Rc::new(NoWorkItems),
        };
        let definition = Arc::new(WorkflowDefinition::parse(&definition).unwrap());
        let rc = RunContext::load(RUN, definition, deps).await.unwrap();
        let lease = LeaseRequest {
            resource: run_lease_resource(RUN),
            holder: "daemon".to_owned(),
            ..LeaseRequest::default()
        };
        *rc.lease.borrow_mut() = Some(stores.leases.acquire(lease).await.unwrap());
        let step = StepScheduled::new(STEP.to_owned(), "work".to_owned(), "agent".to_owned(), 1);
        rc.emit(step).await.unwrap();
        // A secret the session resolved: the run redacts it from then on.
        rc.add_runtime_secrets(secret.map(str::to_owned));
        let scope = Scope {
            rc: rc.clone(),
            source,
            admitted,
        };
        Session {
            stores: stores.clone(),
            rc,
            server: Rc::new(memory_tools_server(scope.handlers(), None)),
        }
    }

    async fn call(&self, tool: &str, args: Json) -> LocalMcpToolResult {
        call(&self.server, tool, args).await
    }

    /// Start a call that `signal` ends, as the relay does: it goes on whoever waits for it.
    fn start(&self, tool: &'static str, args: Json, signal: AbortSignal) -> Promise<Result<LocalMcpToolResult>> {
        let server = self.server.clone();
        Promise::spawn(async move { server.call(tool, args, signal, in_turn("turn-1")).await })
    }

    /// The marks on the run, as its log has them.
    async fn marks(&self) -> Vec<Json> {
        let events = self.stores.events.read(RUN).await.unwrap();
        let marked = events.into_iter().filter_map(|event| match event.payload {
            OrreryEventPayload::AgentMemoryMarked(marked) => Some(orrery_js::json::to_value(&marked)),
            _ => None,
        });
        marked.collect()
    }

    /// Every entry of the workspace, proposals included.
    async fn entries(&self) -> Vec<MemoryEntry> {
        let state = journal(&self.stores).state(WORKSPACE).await.unwrap();
        memory_entries(&state)
            .into_iter()
            .map(|entry| (*entry).clone())
            .collect()
    }
}

/// A source that offers what a test says, keeps what it is asked and says yes.
#[derive(Default)]
struct Asked {
    offers: Cell<MemoryToolsOffered>,
    searches: RefCell<Vec<MemorySearchCall>>,
    proposals: RefCell<Vec<MemoryProposeCall>>,
}

impl Asked {
    fn offering(search: bool, marks: bool) -> Rc<Asked> {
        let asked = Asked::default();
        asked.offers.set(MemoryToolsOffered { search, marks });
        Rc::new(asked)
    }
}

#[async_trait(?Send)]
impl MemoryToolsSource for Asked {
    fn offered(&self, _: Option<&MemoryBriefConfig>) -> MemoryToolsOffered {
        self.offers.get()
    }
    async fn search(&self, call: MemorySearchCall) -> Result<Option<MemorySearchResult>> {
        let answer = found(&format!("found for {}", call.query));
        self.searches.borrow_mut().push(call);
        Ok(Some(answer))
    }
    async fn propose(&self, call: MemoryProposeCall) -> Result<MemoryProposed> {
        self.proposals.borrow_mut().push(call);
        Ok(MemoryProposed::Proposed { id: "mem_p".to_owned() })
    }
}

/// What `orrery serve` sets (`memoryTools` in the cli's commands/index.ts): the memory service, under
/// both the run's admitted settings and the live ones, which a test can change.
struct Serve {
    memory: MemoryService,
    live: RefCell<MemoryBriefConfig>,
}

impl Serve {
    fn over(memory: MemoryService, live: MemoryBriefConfig) -> Rc<Serve> {
        Rc::new(Serve {
            memory,
            live: RefCell::new(live),
        })
    }

    fn scope(&self, run: Option<&MemoryBriefConfig>) -> MemoryBriefScope {
        brief_scope(WORKSPACE, run, Some(&*self.live.borrow()), MEMORY_BRIEF_BUDGET_TOKENS)
    }
}

#[async_trait(?Send)]
impl MemoryToolsSource for Serve {
    fn offered(&self, run: Option<&MemoryBriefConfig>) -> MemoryToolsOffered {
        let MemoryBriefScope { search, marks, .. } = self.scope(run);
        MemoryToolsOffered { search, marks }
    }

    async fn search(&self, call: MemorySearchCall) -> Result<Option<MemorySearchResult>> {
        let scope = self.scope(call.run.as_ref());
        if !scope.search {
            return Ok(None);
        }
        let query = MemorySearchQuery {
            query: call.query,
            allow_private: scope.allow_private,
            limit: call.limit,
            max_chars: None,
        };
        let found = self.memory.search_for_run(&call.run_id, &scope.place, &query).await?;
        Ok(Some(found))
    }

    async fn propose(&self, call: MemoryProposeCall) -> Result<MemoryProposed> {
        let scope = self.scope(call.run.as_ref());
        if !scope.marks {
            return Ok(MemoryProposed::Off);
        }
        let ProposeArgs { kind, text, why, topic } = call.note;
        let note = MemoryNote { kind, text, why, topic };
        let options = MemoryAppendOptions {
            secrets: Vec::new(),
            guard: Some(call.guard),
        };
        let written = self
            .memory
            .propose_from_run(&call.run_id, &call.agent_id, &scope.place, note, options)
            .await;
        match written {
            Ok(entry) => Ok(MemoryProposed::Proposed { id: entry.id }),
            Err(error) if error.detail("reason") == Some(&json!("not-a-person")) => Ok(MemoryProposed::Refused(
                "only a run working for a person may propose a note".to_owned(),
            )),
            Err(error) => Err(error),
        }
    }
}

/// Every opt-in on, private entries with `private`.
fn all_on(private: bool) -> MemoryBriefConfig {
    MemoryBriefConfig {
        private_entries: Some(private),
        search: Some(true),
        marks: Some(true),
        ..MemoryBriefConfig::default()
    }
}

fn shareable(text: &str) -> MemoryWrite {
    MemoryWrite {
        kind: MemoryKind::Convention,
        visibility: Some(MemoryVisibility::Shareable),
        ..note(text)
    }
}

mod what_the_agent_sees {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn each_tool_is_described_as_the_typescript_describes_it() {
        let server = memory_tools_server(willing().0, None);
        // `JSON.stringify(server.tools)`
        let expected = concat!(
            r#"[{"name":"memory_search","description":"Search Orrery's project memory for notes about this work: "#,
            r#"conventions, preferences, lessons and earlier decisions. Returns matching notes, best first, each with its "#,
            r#"kind, trust and age.","inputSchema":{"type":"object","properties":{"query":{"type":"string","description":"#,
            r#""Words to look for.","maxLength":500},"limit":{"type":"integer","minimum":1,"maximum":20,"description":"#,
            r#""How many notes at most (default 8)."}},"required":["query"],"additionalProperties":false}},"#,
            r#"{"name":"memory_mark","description":"Leave a short mark on the record for later: something worth "#,
            r#"remembering about this work, such as a correction, a surprise or a decision. Cheap; it does not stop your "#,
            r#"work. Marks are reviewed later and never shown to agents as they are. At most 10 per turn.","#,
            r#""inputSchema":{"type":"object","properties":{"label":{"type":"string","description":"A few words.","#,
            r#""maxLength":80},"line":{"type":"string","description":"One optional line of detail.","maxLength":300}},"#,
            r#""required":["label"],"additionalProperties":false}},"#,
            r#"{"name":"memory_propose","description":"Propose a note for Orrery's project memory: a convention, "#,
            r#"preference, lesson, rationale or context that later work here should know. A person reviews it before any "#,
            r#"agent is told it. At most 3 per turn.","inputSchema":{"type":"object","properties":{"kind":{"type":"string","#,
            r#""enum":["preference","convention","lesson","person","rationale","context"]},"text":{"type":"string","#,
            r#""description":"The note, as an agent should be told it.","maxLength":1000},"why":{"type":"string","#,
            r#""description":"Why it holds.","maxLength":500},"topic":{"type":"string","description":"A kebab-case topic, "#,
            r#"such as test-runner.","maxLength":64}},"required":["kind","text"],"additionalProperties":false}}]"#,
        );
        assert_eq!(orrery_js::json::stringify(server.tools()), expected);
    }

    #[test]
    fn a_tool_is_offered_for_each_handler_and_the_instructions_name_only_those() {
        const NOTES: &str = "Orrery's project memory: notes people and earlier work left for this project.";
        const SEARCH: &str = " Search it when a convention, preference or earlier decision may bear on your work.";
        const MARK: &str = " Leave a mark when something is worth remembering; it costs little.";
        let every = |search: bool, mark: bool, propose: bool| {
            let handlers = willing().0;
            let handlers = MemoryToolHandlers {
                search: handlers.search.filter(|_| search),
                mark: handlers.mark.filter(|_| mark),
                propose: handlers.propose.filter(|_| propose),
            };
            let server = memory_tools_server(handlers, None);
            assert_eq!(server.name(), "orrery-memory");
            let info = LocalMcpServerInfo {
                name: "orrery-memory".to_owned(),
                version: "1".to_owned(),
            };
            assert_eq!(*server.server_info(), info);
            let tools = server.tools().iter().map(|tool| tool.name.clone()).collect::<Vec<_>>();
            (tools.join(" "), server.instructions().unwrap().to_owned())
        };
        let says = |tools: &str, more: &[&str]| (tools.to_owned(), format!("{NOTES}{}", more.concat()));
        assert_eq!(every(false, false, false), says("", &[]));
        assert_eq!(every(true, false, false), says("memory_search", &[SEARCH]));
        assert_eq!(every(false, true, false), says("memory_mark", &[MARK]));
        assert_eq!(every(false, false, true), says("memory_propose", &[]));
        assert_eq!(every(false, true, true), says("memory_mark memory_propose", &[MARK]));
        let all = "memory_search memory_mark memory_propose";
        assert_eq!(every(true, true, true), says(all, &[SEARCH, MARK]));
    }

    #[test]
    fn a_call_has_five_seconds_unless_the_server_was_given_its_own_limit() {
        let limit = |given| memory_tools_server(MemoryToolHandlers::default(), given).timeout_ms();
        assert_eq!(limit(None), Some(5_000));
        assert_eq!(limit(Some(400)), Some(400));
        assert_eq!(limit(Some(0)), Some(0));
    }

    #[test]
    fn a_tool_without_a_handler_and_a_name_it_does_not_know_are_no_tool() {
        local(async {
            let nothing = memory_tools_server(MemoryToolHandlers::default(), None);
            for tool in [MEMORY_SEARCH_TOOL, MEMORY_MARK_TOOL, MEMORY_PROPOSE_TOOL, "", "x"] {
                // Its arguments are not looked at.
                assert_eq!(call(&nothing, tool, json!({})).await, error(&format!("no tool {tool}")));
            }
            let (handlers, given) = willing();
            let server = memory_tools_server(handlers, None);
            let answer = call(&server, "Memory_search", json!({ "query": "x" })).await;
            assert_eq!(answer, error("no tool Memory_search"));
            assert_eq!(*given.borrow(), [] as [Json; 0]);
        });
    }
}

mod arguments {
    use super::*;

    /// What no tool takes.
    fn not_arguments() -> Vec<Json> {
        vec![json!(null), json!("x"), json!(3), json!([]), json!([{}]), json!({})]
    }

    /// `more` and a field no tool has, under names JavaScript's own objects have too.
    fn with_strays(args: &Json) -> Vec<Json> {
        let stray = |name: &str| {
            let mut args = args.clone();
            args[name] = json!(1);
            args
        };
        ["extra", "__proto__", "constructor"].map(stray).to_vec()
    }

    #[test]
    fn memory_search_answers_a_tool_error_for_arguments_it_does_not_take_without_searching() {
        local(async {
            let mut refused = not_arguments();
            refused.extend(with_strays(&json!({ "query": "x" })));
            refused.extend([
                json!({ "query": "" }),
                json!({ "query": 3 }),
                json!({ "query": null }),
                json!({ "limit": 3 }),
                json!({ "query": "a".repeat(501) }),
                json!({ "query": "😀".repeat(501) }),
            ]);
            let limits = [json!(0), json!(21), json!(-1), json!(1.5), json!("3"), json!(null)];
            refused.extend(limits.map(|limit| json!({ "query": "x", "limit": limit })));
            refuses(MEMORY_SEARCH_TOOL, SEARCH_TAKES, refused).await;
        });
    }

    #[test]
    fn memory_search_takes_a_query_as_it_is_up_to_its_bound_in_code_points() {
        local(async {
            let queries = [" ".to_owned(), "  lint  ".to_owned(), "a".repeat(500), "😀".repeat(500)];
            let mut taken: Vec<_> = queries.map(|query| same(json!({ "query": query }))).to_vec();
            taken.extend([1, 20].map(|limit| same(json!({ "query": "x", "limit": limit }))));
            takes(MEMORY_SEARCH_TOOL, taken).await;
        });
    }

    #[test]
    fn memory_mark_answers_a_tool_error_for_arguments_it_does_not_take_without_marking() {
        local(async {
            let mut refused = not_arguments();
            refused.extend(with_strays(&a_mark()));
            refused.extend([
                json!({ "label": "" }),
                // Nothing is left of it once trimmed as JavaScript trims.
                json!({ "label": " \u{a0}\u{feff}\u{2028}" }),
                json!({ "label": 3 }),
                json!({ "line": "x" }),
                json!({ "label": "a".repeat(81) }),
                json!({ "label": "😀".repeat(81) }),
                json!({ "label": "x", "line": "b".repeat(301) }),
                // A line is not trimmed.
                json!({ "label": "x", "line": format!(" {}", "b".repeat(300)) }),
                json!({ "label": "x", "line": null }),
            ]);
            refuses(MEMORY_MARK_TOOL, MARK_TAKES, refused).await;
        });
    }

    #[test]
    fn memory_mark_takes_a_trimmed_label_and_a_line_as_it_is_up_to_their_bounds() {
        local(async {
            let longest = "a".repeat(80);
            let taken = vec![
                (json!({ "label": "\u{a0}\u{feff}x\u{2003}" }), a_mark()),
                (
                    json!({ "label": format!("  {longest}  ") }),
                    json!({ "label": longest }),
                ),
                // Not whitespace to JavaScript.
                same(json!({ "label": "\u{85}" })),
                same(json!({ "label": "😀".repeat(80), "line": "😀".repeat(300) })),
                same(json!({ "label": "x", "line": "" })),
                same(json!({ "label": "x", "line": "  a\nb  " })),
            ];
            takes(MEMORY_MARK_TOOL, taken).await;
        });
    }

    fn with(field: &str, value: impl Into<Json>) -> Json {
        let mut note = a_note();
        note[field] = value.into();
        note
    }

    #[test]
    fn memory_propose_answers_a_tool_error_for_arguments_it_does_not_take_without_proposing() {
        local(async {
            let mut refused = not_arguments();
            refused.extend(with_strays(&a_note()));
            // Where a note goes and who owns it are not an agent's to say.
            refused.extend(["place", "owner", "visibility"].map(|field| with(field, "user")));
            refused.extend(["Lesson", "fact", ""].map(|kind| with("kind", kind)));
            refused.extend([json!({ "kind": "lesson" }), json!({ "text": "t" }), with("text", "  ")]);
            refused.extend([with("text", "a".repeat(1_001)), with("text", "😀".repeat(1_001))]);
            refused.extend([with("why", "a".repeat(501)), with("why", Json::Null)]);
            let topics = ["", "Test", "a--b", "-a", "a-", "a_b", "a b", " a ", "a\n", "é"];
            refused.extend(topics.map(|topic| with("topic", topic)));
            refused.push(with("topic", "a".repeat(65)));
            refuses(MEMORY_PROPOSE_TOOL, PROPOSE_TAKES, refused).await;
        });
    }

    #[test]
    fn memory_propose_takes_every_kind_and_a_trimmed_text_up_to_each_bound() {
        local(async {
            let kinds = ["preference", "convention", "lesson", "person", "rationale", "context"];
            let mut taken: Vec<_> = kinds.map(|kind| same(with("kind", kind))).to_vec();
            taken.extend([
                (with("text", "\u{feff} t\u{a0}"), a_note()),
                (
                    with("text", format!(" {} ", "a".repeat(1_000))),
                    with("text", "a".repeat(1_000)),
                ),
                same(with("text", "😀".repeat(1_000))),
                same(with("why", "")),
                same(with("why", "  w  ")),
                same(with("why", "😀".repeat(500))),
                same(with("topic", "test-runner-2")),
                same(with("topic", "9")),
                same(with("topic", "a".repeat(64))),
            ]);
            takes(MEMORY_PROPOSE_TOOL, taken).await;
        });
    }
}

mod memory_search_in_an_agent_step {
    use pretty_assertions::assert_eq;

    use super::*;

    // "is offered to a local agent's session while a source is set, scoped to its run, and never to a
    // delegated worker", as far as the session's own server goes.
    #[test]
    fn is_answered_by_the_source_scoped_to_its_run() {
        local(async {
            let source = Asked::offering(true, false);
            let stores = Rc::new(memory_stores(None));
            let admitted = all_on(false);
            let session = Session::open(&stores, source.clone(), Some(admitted.clone()), None).await;
            assert_eq!(session.server.name(), MEMORY_SEARCH_SERVER);
            let tools: Vec<_> = session.server.tools().iter().map(|tool| &*tool.name).collect();
            assert_eq!(tools, [MEMORY_SEARCH_TOOL]);
            let answer = session
                .call(MEMORY_SEARCH_TOOL, json!({ "query": "lint", "limit": 3 }))
                .await;
            assert_eq!(answer, text("found for lint"));
            session.call(MEMORY_SEARCH_TOOL, json!({ "query": "lint" })).await;
            let searches = source.searches.borrow();
            let asked = |call: &MemorySearchCall| (call.run_id.clone(), call.query.clone(), call.limit);
            let lint = |limit| (RUN.to_owned(), "lint".to_owned(), limit);
            assert_eq!(
                searches.iter().map(asked).collect::<Vec<_>>(),
                [lint(Some(3)), lint(None)]
            );
            assert!(searches.iter().all(|call| call.run.as_ref() == Some(&admitted)));
        });
    }

    #[test]
    fn answers_that_search_is_off_when_the_source_no_longer_allows_it() {
        local(async {
            let server = memory_tools_server(searching(|_, _| Ok(None)), None);
            let answer = call(&server, MEMORY_SEARCH_TOOL, json!({ "query": "x" })).await;
            assert_eq!(answer, error(SEARCH_OFF));
        });
    }

    #[test]
    fn is_given_the_calls_signal_and_leaves_its_failure_to_the_relay() {
        local(async {
            let call = AbortController::new();
            let expected = call.signal();
            let handlers = searching(move |_, signal| {
                assert!(signal.same_as(&expected));
                Err(OrreryError::plain("search broke"))
            });
            let server = memory_tools_server(handlers, None);
            let args = json!({ "query": "x" });
            let failed = server
                .call(MEMORY_SEARCH_TOOL, args, call.signal(), in_turn("turn-1"))
                .await;
            assert_eq!(message(failed), "search broke");
        });
    }

    #[test]
    fn has_no_bound_on_how_often_a_turn_searches() {
        local(async {
            let (handlers, given) = willing();
            let server = memory_tools_server(handlers, None);
            for _ in 0..30 {
                let answer = call(&server, MEMORY_SEARCH_TOOL, json!({ "query": "x" })).await;
                assert_eq!(answer, text("found"));
            }
            assert_eq!(given.borrow().len(), 30);
        });
    }

    #[test]
    fn tells_private_entries_only_where_the_run_was_admitted_with_them_and_they_are_still_allowed() {
        local(async {
            let stores = Rc::new(memory_stores(None));
            let memory = service(&stores);
            memory
                .add(&owner(), shareable("Deploy on Tuesdays."), none())
                .await
                .unwrap();
            memory
                .add(&owner(), note("Deploy keys are rotated monthly."), none())
                .await
                .unwrap();
            let source = Serve::over(memory, all_on(true));
            let deploy = || json!({ "query": "deploy" });
            for (admitted, told) in [(true, true), (false, false)] {
                let session = Session::open(&stores, source.clone(), Some(all_on(admitted)), None).await;
                let answer = session.call(MEMORY_SEARCH_TOOL, deploy()).await;
                assert_eq!(answer.is_error, None);
                let answer = answer.content[0].text().to_owned();
                assert!(answer.contains("Deploy on Tuesdays."), "{answer}");
                assert_eq!(answer.contains("rotated"), told, "{answer}");
            }
            // Turned off after the session opened: its next search tells none.
            let session = Session::open(&stores, source.clone(), Some(all_on(true)), None).await;
            *source.live.borrow_mut() = all_on(false);
            let answer = session.call(MEMORY_SEARCH_TOOL, deploy()).await;
            assert!(!answer.content[0].text().contains("rotated"));
            // Search itself turned off after the session opened.
            source.live.borrow_mut().search = Some(false);
            assert_eq!(session.call(MEMORY_SEARCH_TOOL, deploy()).await, error(SEARCH_OFF));
            let one = json!({ "query": "deploy", "limit": 1 });
            *source.live.borrow_mut() = all_on(true);
            let answer = session.call(MEMORY_SEARCH_TOOL, one).await.content[0].text().to_owned();
            assert!(answer.contains("Tuesdays") != answer.contains("rotated"), "{answer}");
        });
    }
}

mod memory_service_search_for_run {
    use super::*;

    #[test]
    fn finds_only_what_the_run_may_be_told_shared_entries_and_private_ones_only_when_allowed() {
        local(async {
            let stores = memory_stores(None);
            let memory = service(&stores);
            let laptop = MemoryWrite {
                owner: MemoryWriteOwner::User,
                ..note("I deploy from my laptop.")
            };
            for write in [
                shareable("Deploy on Tuesdays."),
                note("Deploy keys are rotated monthly."),
                laptop,
            ] {
                memory.add(&owner(), write, none()).await.unwrap();
            }
            // A run nobody started works for nobody: shared entries only.
            let deploy = |allow_private| MemorySearchQuery {
                query: "deploy".to_owned(),
                allow_private,
                ..MemorySearchQuery::default()
            };
            let place = place();
            let shared = memory
                .search_for_run("run_unknown", &place, &deploy(false))
                .await
                .unwrap();
            assert!(shared.text.contains("Deploy on Tuesdays."));
            assert!(!shared.text.contains("rotated"));
            assert!(!shared.text.contains("laptop"));
            let private = memory
                .search_for_run("run_unknown", &place, &deploy(true))
                .await
                .unwrap();
            assert!(private.text.contains("rotated"));
            assert!(!private.text.contains("laptop"));
        });
    }
}

mod memory_mark {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn leaves_a_redacted_mark_on_the_step_and_never_an_entry() {
        local(async {
            const SECRET: &str = "mark-secret-1401";
            let source = Asked::offering(false, true);
            let stores = Rc::new(memory_stores(None));
            let session = Session::open(&stores, source.clone(), None, Some(SECRET)).await;
            let mark = json!({ "label": "lint is slow", "line": format!("token {SECRET} leaked") });
            assert_eq!(session.call(MEMORY_MARK_TOOL, mark).await, text("marked"));
            let expected = json!({
                "stepRunId": STEP, "sessionId": "sess_1", "label": "lint is slow", "line": "token [REDACTED] leaked",
            });
            assert_eq!(session.marks().await, [expected]);
            assert_eq!(session.rc.state.borrow().steps[STEP].node_id, "work");
            let log = stores.events.read(RUN).await.unwrap();
            assert!(!orrery_js::json::stringify(&log).contains(SECRET));
            // A mark is not a proposal and not an entry.
            assert!(source.proposals.borrow().is_empty());
            assert_eq!(session.entries().await, []);
        });
    }

    // "refuses past the per-turn bound without failing the turn": the turn's end is the orchestrator's.
    #[test]
    fn refuses_past_the_per_turn_bound() {
        local(async {
            let stores = Rc::new(memory_stores(None));
            let session = Session::open(&stores, Asked::offering(false, true), None, None).await;
            for i in 0..MEMORY_MARKS_PER_TURN + 2 {
                let answer = session
                    .call(MEMORY_MARK_TOOL, json!({ "label": format!("mark {i}") }))
                    .await;
                let kept = i < MEMORY_MARKS_PER_TURN;
                assert_eq!(answer, if kept { text("marked") } else { error(MARKS_BOUND) });
            }
            assert_eq!(session.marks().await.len(), MEMORY_MARKS_PER_TURN);
        });
    }

    // "is not offered without the opt-in, and answers off once it is turned off"
    #[test]
    fn has_no_tool_without_the_opt_in_and_answers_off_once_it_is_turned_off() {
        local(async {
            let stores = Rc::new(memory_stores(None));
            let without = Session::open(&stores, Asked::offering(true, false), None, None).await;
            assert_eq!(
                without.call(MEMORY_MARK_TOOL, a_mark()).await,
                error("no tool memory_mark")
            );
            // Offered at the open; off by the call.
            let source = Asked::offering(false, true);
            let session = Session::open(&stores, source.clone(), None, None).await;
            source.offers.set(MemoryToolsOffered::default());
            assert_eq!(session.call(MEMORY_MARK_TOOL, a_mark()).await, error(MARKS_OFF));
            assert_eq!(session.marks().await, [] as [Json; 0]);
        });
    }
}

mod memory_propose {
    use pretty_assertions::assert_eq;

    use super::*;

    // The TypeScript case says that a topic holding a secret is dropped, but its topic holds none and
    // it does not look. The next case does.
    #[test]
    fn passes_a_redacted_note_to_the_source_bounded_per_turn_and_drops_a_topic_holding_a_secret() {
        local(async {
            const SECRET: &str = "propose-secret-1401";
            let source = Asked::offering(false, true);
            let stores = Rc::new(memory_stores(None));
            let session = Session::open(&stores, source.clone(), None, Some(SECRET)).await;
            let more = json!({ "kind": "lesson", "text": "more" });
            let calls = [
                json!({ "kind": "lesson", "text": format!("Use {SECRET} sparingly."), "topic": "secrets" }),
                json!({ "kind": "convention", "text": "x", "topic": SECRET.replace('-', "") }),
                more.clone(),
                more.clone(),
                more,
            ];
            let mut answers = Vec::new();
            for args in calls {
                answers.push(session.call(MEMORY_PROPOSE_TOOL, args).await);
            }
            let proposals = source.proposals.borrow();
            assert_eq!(proposals.len(), MEMORY_PROPOSALS_PER_TURN);
            assert_eq!((&*proposals[0].run_id, &*proposals[0].agent_id), (RUN, "local-a"));
            let redacted = ProposeArgs {
                topic: Some("secrets".to_owned()),
                ..ProposeArgs::new(MemoryKind::Lesson, "Use [REDACTED] sparingly.".to_owned())
            };
            assert_eq!(proposals[0].note, redacted);
            let kept = proposed("mem_p");
            let over = error(PROPOSALS_BOUND);
            assert_eq!(answers, [kept.clone(), kept.clone(), kept, over.clone(), over]);
        });
    }

    #[test]
    fn keeps_a_proposal_with_no_secret_in_its_text_its_why_or_its_topic() {
        local(async {
            const SECRET: &str = "propose-secret-1401";
            let stores = Rc::new(memory_stores(None));
            let source = Serve::over(service(&stores), all_on(false));
            let session = Session::open(&stores, source, Some(all_on(false)), Some(SECRET)).await;
            let note = json!({
                "kind": "lesson", "text": format!("Use {SECRET} sparingly."), "why": format!("{SECRET} leaked"),
                "topic": format!("the-{SECRET}"),
            });
            let answer = session.call(MEMORY_PROPOSE_TOOL, note).await;
            let [entry] = &session.entries().await[..] else {
                panic!("one entry")
            };
            assert_eq!(answer, proposed(&entry.id));
            assert_eq!(entry.status, MemoryStatus::Proposed);
            assert_eq!(entry.text, "Use [REDACTED] sparingly.");
            assert_eq!(entry.why.as_deref(), Some("[REDACTED] leaked"));
            assert_eq!(entry.topic, None);
            assert_eq!(
                (entry.origin.actor.as_deref(), entry.origin.run_id.as_deref()),
                (Some("local-a"), Some(RUN))
            );
            assert!(!stored(&journal(&stores)).await.contains(SECRET));
        });
    }

    #[test]
    fn answers_that_a_run_working_for_nobody_may_not_propose() {
        local(async {
            let stores = Rc::new(memory_stores(None));
            let bot = RunSays {
                actor: Some("adapter-bot"),
                ..RunSays::default()
            };
            run(&stores, RUN, bot).await;
            let source = Serve::over(service(&stores), all_on(false));
            let session = Session::open(&stores, source, Some(all_on(false)), None).await;
            let refused = error("only a run working for a person may propose a note");
            assert_eq!(session.call(MEMORY_PROPOSE_TOOL, a_note()).await, refused);
            assert_eq!(session.entries().await, []);
        });
    }

    #[test]
    fn answers_off_once_it_is_turned_off() {
        local(async {
            let stores = Rc::new(memory_stores(None));
            let source = Serve::over(service(&stores), all_on(false));
            let session = Session::open(&stores, source.clone(), Some(all_on(false)), None).await;
            source.live.borrow_mut().marks = Some(false);
            assert_eq!(session.call(MEMORY_PROPOSE_TOOL, a_note()).await, error(PROPOSALS_OFF));
            assert_eq!(session.call(MEMORY_MARK_TOOL, a_mark()).await, error(MARKS_OFF));
            assert_eq!(session.entries().await, []);
            assert_eq!(session.marks().await, [] as [Json; 0]);
            // The source's own answer reads the same.
            let server = memory_tools_server(proposing(|_, _| Ok(MemoryProposed::Off)), None);
            assert_eq!(call(&server, MEMORY_PROPOSE_TOOL, a_note()).await, error(PROPOSALS_OFF));
        });
    }
}

/// Which calls use up a turn's bound: every one that reaches the handler, when it starts.
mod the_bound_of_a_turn {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn a_call_with_arguments_the_tool_does_not_take_is_not_counted() {
        local(async {
            let server = memory_tools_server(willing().0, None);
            for _ in 0..MEMORY_MARKS_PER_TURN {
                assert_eq!(call(&server, MEMORY_MARK_TOOL, json!({})).await, error(MARK_TAKES));
            }
            for _ in 0..MEMORY_MARKS_PER_TURN {
                assert_eq!(call(&server, MEMORY_MARK_TOOL, a_mark()).await, text("marked"));
            }
            assert_eq!(call(&server, MEMORY_MARK_TOOL, a_mark()).await, error(MARKS_BOUND));
            // Its arguments are read before the bound.
            assert_eq!(call(&server, MEMORY_MARK_TOOL, json!({})).await, error(MARK_TAKES));
        });
    }

    #[test]
    fn each_turn_and_each_tool_has_its_own_and_calls_of_no_turn_share_one() {
        local(async {
            let server = memory_tools_server(willing().0, None);
            for _ in 0..MEMORY_MARKS_PER_TURN {
                call_in(&server, "a", MEMORY_MARK_TOOL, a_mark()).await;
            }
            assert_eq!(
                call_in(&server, "a", MEMORY_MARK_TOOL, a_mark()).await,
                error(MARKS_BOUND)
            );
            assert_eq!(
                call_in(&server, "a", MEMORY_PROPOSE_TOOL, a_note()).await,
                proposed("mem_1")
            );
            assert_eq!(call_in(&server, "b", MEMORY_MARK_TOOL, a_mark()).await, text("marked"));
            // The first turn's stays used up.
            assert_eq!(
                call_in(&server, "a", MEMORY_MARK_TOOL, a_mark()).await,
                error(MARKS_BOUND)
            );
            for i in 0..=MEMORY_MARKS_PER_TURN {
                let no_turn = LocalMcpCallContext::default();
                let answer = server.call(MEMORY_MARK_TOOL, a_mark(), AbortSignal::never(), no_turn);
                let kept = i < MEMORY_MARKS_PER_TURN;
                assert_eq!(
                    answer.await.unwrap(),
                    if kept { text("marked") } else { error(MARKS_BOUND) }
                );
            }
            // An empty turn id is no turn.
            assert_eq!(
                call_in(&server, "", MEMORY_MARK_TOOL, a_mark()).await,
                error(MARKS_BOUND)
            );
        });
    }

    #[test]
    fn a_call_that_kept_nothing_is_counted_whether_off_refused_failed_or_ended() {
        local(async {
            let off = memory_tools_server(marking(|_, _| Ok(MemoryMarked::Off)), None);
            for _ in 0..MEMORY_MARKS_PER_TURN {
                assert_eq!(call(&off, MEMORY_MARK_TOOL, a_mark()).await, error(MARKS_OFF));
            }
            assert_eq!(call(&off, MEMORY_MARK_TOOL, a_mark()).await, error(MARKS_BOUND));

            let refusing = memory_tools_server(proposing(|_, _| Ok(MemoryProposed::Refused("no".to_owned()))), None);
            for _ in 0..MEMORY_PROPOSALS_PER_TURN {
                assert_eq!(call(&refusing, MEMORY_PROPOSE_TOOL, a_note()).await, error("no"));
            }
            assert_eq!(
                call(&refusing, MEMORY_PROPOSE_TOOL, a_note()).await,
                error(PROPOSALS_BOUND)
            );

            let writing = |_, commit: MemoryCommit| {
                commit()?;
                Err(OrreryError::plain("disk went away"))
            };
            let never = AbortSignal::never();
            for (signal, why) in [(AbortSignal::aborted_with("gone"), ENDED), (never, "disk went away")] {
                let server = memory_tools_server(proposing(writing), None);
                for _ in 0..MEMORY_PROPOSALS_PER_TURN {
                    let failed = server.call(MEMORY_PROPOSE_TOOL, a_note(), signal.clone(), in_turn("turn-1"));
                    assert_eq!(message(failed.await), why);
                }
                assert_eq!(
                    call(&server, MEMORY_PROPOSE_TOOL, a_note()).await,
                    error(PROPOSALS_BOUND)
                );
            }
        });
    }

    #[test]
    fn calls_run_side_by_side_and_are_counted_as_they_start_not_as_they_finish() {
        local(async {
            let started = Rc::new(RefCell::new(Vec::<Resolver<()>>::new()));
            let handlers = {
                let started = started.clone();
                let propose: ProposeHandler = Rc::new(move |note, _| {
                    let (finished, finish) = Promise::with_resolver();
                    started.borrow_mut().push(finish);
                    Box::pin(async move {
                        finished.await;
                        Ok(MemoryProposed::Proposed { id: note.text })
                    })
                });
                MemoryToolHandlers {
                    propose: Some(propose),
                    ..MemoryToolHandlers::default()
                }
            };
            let server = Rc::new(memory_tools_server(handlers, None));
            let propose = |id: &'static str| {
                let server = server.clone();
                let note = json!({ "kind": "lesson", "text": id });
                Promise::spawn(async move { call(&server, MEMORY_PROPOSE_TOOL, note).await })
            };
            let calls = ["1", "2", "3", "4"].map(propose);
            settle().await;
            // The first three run together. The fourth is refused at once, though none has finished.
            assert_eq!(started.borrow().len(), MEMORY_PROPOSALS_PER_TURN);
            let answers = || calls.iter().map(Promise::peek).collect::<Vec<_>>();
            assert_eq!(answers(), [None, None, None, Some(error(PROPOSALS_BOUND))]);
            // Each is answered when it is done, whatever the order.
            started.borrow()[2].resolve(());
            settle().await;
            let third = Some(proposed("3"));
            assert_eq!(answers(), [None, None, third.clone(), Some(error(PROPOSALS_BOUND))]);
            started.borrow()[0].resolve(());
            started.borrow()[1].resolve(());
            settle().await;
            let all = [
                Some(proposed("1")),
                Some(proposed("2")),
                third,
                Some(error(PROPOSALS_BOUND)),
            ];
            assert_eq!(answers(), all);
            assert_eq!(propose("5").await, error(PROPOSALS_BOUND));
            assert_eq!(started.borrow().len(), MEMORY_PROPOSALS_PER_TURN);
        });
    }
}

mod the_write_fence {
    use pretty_assertions::assert_eq;

    use super::*;

    /// A turn whose relay counts how often a write bound it.
    fn counting(bound: &Rc<Cell<usize>>) -> LocalMcpCallContext {
        let bound = bound.clone();
        LocalMcpCallContext {
            committing: Some(Rc::new(move || {
                bound.set(bound.get() + 1);
                Ok(())
            })),
            ..LocalMcpCallContext::default()
        }
    }

    #[test]
    fn lets_no_handler_write_once_its_call_has_ended_and_binds_the_relay_once_it_commits() {
        local(async {
            let written = Rc::new(Cell::new(0));
            let bound = Rc::new(Cell::new(0));
            let writing = written.clone();
            let handlers = marking(move |_, commit| {
                commit()?;
                writing.set(writing.get() + 1);
                Ok(MemoryMarked::Recorded)
            });
            let server = memory_tools_server(handlers, None);
            let ended = AbortController::new();
            ended.abort_default();
            let late = json!({ "label": "late" });
            let refused = server
                .call(MEMORY_MARK_TOOL, late, ended.signal(), counting(&bound))
                .await;
            assert_eq!(message(refused), ENDED);
            assert_eq!((written.get(), bound.get()), (0, 0));
            let on_time = json!({ "label": "on time" });
            let never = AbortSignal::never();
            let answer = server.call(MEMORY_MARK_TOOL, on_time, never, counting(&bound)).await;
            assert_eq!(answer.unwrap(), text("marked"));
            assert_eq!((written.get(), bound.get()), (1, 1));
        });
    }

    #[test]
    fn refuses_a_write_the_relay_does_not_take_on_and_needs_no_relay() {
        local(async {
            let handlers = || marking(|_, commit| commit().map(|()| MemoryMarked::Recorded));
            let server = memory_tools_server(handlers(), None);
            let context = LocalMcpCallContext {
                committing: Some(Rc::new(|| Err(OrreryError::plain("the relay's own")))),
                ..LocalMcpCallContext::default()
            };
            let refused = server
                .call(MEMORY_MARK_TOOL, a_mark(), AbortSignal::never(), context)
                .await;
            assert_eq!(message(refused), "the relay's own");
            assert_eq!(call(&server, MEMORY_MARK_TOOL, a_mark()).await, text("marked"));
        });
    }

    /// Hold the run's write lock until the resolver is used.
    async fn hold(session: &Session) -> Resolver<()> {
        let (released, release) = Promise::with_resolver();
        let rc = session.rc.clone();
        drop(Promise::spawn(async move {
            rc.with_ownership(async || {
                released.await;
                Ok(())
            })
            .await
        }));
        settle().await;
        release
    }

    #[test]
    fn writes_no_mark_whose_call_or_opt_in_ended_while_it_waited_for_the_runs_lock() {
        local(async {
            let source = Asked::offering(false, true);
            let stores = Rc::new(memory_stores(None));
            let session = Session::open(&stores, source.clone(), None, None).await;
            let ending = AbortController::new();
            let release = hold(&session).await;
            let ended = session.start(MEMORY_MARK_TOOL, a_mark(), ending.signal());
            settle().await;
            assert!(!ended.is_settled());
            ending.abort("the turn ended");
            release.resolve(());
            assert_eq!(message(ended.await), ENDED);

            let release = hold(&session).await;
            let off = session.start(MEMORY_MARK_TOOL, a_mark(), AbortSignal::never());
            settle().await;
            source.offers.set(MemoryToolsOffered::default());
            release.resolve(());
            assert_eq!(off.await.unwrap(), error(MARKS_OFF));
            assert_eq!(session.marks().await, [] as [Json; 0]);
        });
    }

    /// A session over a journal whose writes a test can hold.
    async fn slow() -> (Rc<Journal>, Rc<Serve>, Session) {
        let stores = Rc::new(memory_stores(None));
        let slow = Journal::over(journal(&stores));
        let memory = MemoryService::new(slow.clone(), options(&stores)).unwrap();
        let source = Serve::over(memory, all_on(false));
        let session = Session::open(&stores, source.clone(), Some(all_on(false)), None).await;
        (slow, source, session)
    }

    /// Wait for the resolver's word around each write.
    fn waiting() -> (AroundAppend, Resolver<()>) {
        let (released, release) = Promise::with_resolver();
        let wait: AroundAppend = Rc::new(move |_| {
            let released = released.clone();
            Box::pin(async move {
                released.await;
                Ok(())
            })
        });
        (wait, release)
    }

    #[test]
    fn writes_no_proposal_whose_call_or_opt_in_ended_while_it_waited_in_line() {
        local(async {
            let (slow, source, session) = slow().await;
            let (wait, release) = waiting();
            *slow.before_append.borrow_mut() = Some(wait);
            let ending = AbortController::new();
            let ended = session.start(MEMORY_PROPOSE_TOOL, a_note(), ending.signal());
            settle().await;
            assert!(!ended.is_settled());
            ending.abort("the turn ended");
            release.resolve(());
            assert_eq!(message(ended.await), ENDED);

            let (wait, release) = waiting();
            *slow.before_append.borrow_mut() = Some(wait);
            let off = session.start(MEMORY_PROPOSE_TOOL, a_note(), AbortSignal::never());
            settle().await;
            source.live.borrow_mut().marks = Some(false);
            release.resolve(());
            assert_eq!(off.await.unwrap(), error(PROPOSALS_OFF));
            assert_eq!(session.entries().await, []);
        });
    }

    #[test]
    fn answers_what_happened_when_the_call_ends_after_its_write_committed() {
        local(async {
            let (slow, _, session) = slow().await;
            let (wait, release) = waiting();
            *slow.after_append.borrow_mut() = Some(wait);
            let ending = AbortController::new();
            let landed = session.start(MEMORY_PROPOSE_TOOL, a_note(), ending.signal());
            settle().await;
            assert!(!landed.is_settled());
            ending.abort("the turn ended");
            release.resolve(());
            let answer = landed.await.unwrap();
            let [entry] = &session.entries().await[..] else {
                panic!("one entry")
            };
            assert_eq!(answer, proposed(&entry.id));
        });
    }
}
