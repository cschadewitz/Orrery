//! From packages/agents/test/codex-app-server-orrery-tools-1173.test.ts and
//! codex-judged-read-1186.test.ts: each call as `item/tool/call` brings it, answered without a Codex,
//! on a real local host and real files.
//!
//! A recorder that is no function, or hands back none, cannot be written here: the types refuse it.

mod judged_read;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortController, OrreryError, Result, silent_logger};
use orrery_contracts::agents::{
    BoundFs, BoundReadOptions, FsAuthorizationRecord, HostFileSystem, HostLayer, LocalHost as LocalSpec,
    LocalMcpServerInfo, LocalMcpTool, LocalMcpToolResult, OwnedFsBinding, OwnedFsNotDispatched, PermissionInvocation,
};
use orrery_hosts::LocalHost;
use orrery_model::permission::PermissionPolicy;
use orrery_model::permission_types::PermissionDecision::{self, Allow, Ask, Deny};
use orrery_testkit::{TempWorkspace, local};
use orrery_vectors::Answer;
use pretty_assertions::assert_eq;

use super::*;

/// The local host, its bound reader replaced by one that notes the options each read is opened with,
/// and may refuse a judged read as the descriptor check does.
struct WatchedHost {
    inner: Rc<dyn AgentHost>,
    fs: Rc<WatchedFs>,
}

struct WatchedFs {
    inner: Rc<dyn HostFileSystem>,
    opened: RefCell<Vec<BoundReadOptions>>,
    refuse_single_link: Cell<bool>,
}

impl HostLayer for WatchedHost {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.inner
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.fs.clone()
    }
}

#[async_trait(?Send)]
impl HostFileSystem for WatchedFs {
    async fn read_file(&self, path: &str) -> Result<String> {
        self.inner.read_file(path).await
    }
    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        self.inner.write_file(path, content).await
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        self.inner.exists(path).await
    }
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        self.inner.exists_many(paths).await
    }
    async fn mkdirp(&self, path: &str) -> Result<()> {
        self.inner.mkdirp(path).await
    }
    fn bound(&self) -> Option<&dyn BoundFs> {
        Some(self)
    }
}

#[async_trait(?Send)]
impl BoundFs for WatchedFs {
    async fn read(&self, binding: &OwnedFsBinding, options: BoundReadOptions) -> Result<String> {
        self.opened.borrow_mut().push(options);
        if self.refuse_single_link.get() && options.single_link {
            return Err(OwnedFsNotDispatched("changed".into()).into());
        }
        self.inner.bound().expect("bound I/O").read(binding, options).await
    }
    async fn write(&self, _: &OwnedFsBinding, _: &str) -> Result<()> {
        unreachable!("the tools write nothing")
    }
    async fn write_compatibility(&self, _: &OwnedFsBinding, _: &str) -> Result<()> {
        unreachable!("the tools write nothing")
    }
}

/// A workspace, the session's live turn in it, and all that its tools say to the session.
struct Scene {
    _dir: TempWorkspace,
    work: String,
    host: Rc<WatchedHost>,
    turn: AbortController,
    seen: Rc<Seen>,
}

struct Seen {
    live: Cell<bool>,
    policy: RefCell<PermissionPolicy>,
    /// How often the policy and the live turn were looked at.
    looks: Cell<usize>,
    records: RefCell<Vec<FsAuthorizationRecord>>,
    outcomes: RefCell<Vec<&'static str>>,
    decisions: RefCell<Vec<String>>,
    emitted: RefCell<Vec<Value>>,
}

fn policy(default: PermissionDecision) -> PermissionPolicy {
    PermissionPolicy {
        default,
        ..Default::default()
    }
}

impl Scene {
    fn new() -> Self {
        let dir = TempWorkspace::new();
        dir.write("work/a.txt", "one\ntwo\nthree\n");
        let work = std::fs::canonicalize(dir.join("work")).expect("a path");
        let inner: Rc<dyn AgentHost> = Rc::new(LocalHost::new(LocalSpec::new("local".to_owned())));
        let fs = Rc::new(WatchedFs {
            inner: inner.fs(),
            opened: RefCell::default(),
            refuse_single_link: Cell::new(false),
        });
        Scene {
            _dir: dir,
            work: work.to_str().expect("text").to_owned(),
            host: Rc::new(WatchedHost { inner, fs }),
            turn: AbortController::new(),
            seen: Rc::new(Seen {
                live: Cell::new(true),
                policy: RefCell::new(policy(Allow)),
                looks: Cell::new(0),
                records: RefCell::default(),
                outcomes: RefCell::default(),
                decisions: RefCell::default(),
                emitted: RefCell::default(),
            }),
        }
    }

    fn at(&self, name: &str) -> String {
        format!("{}/{name}", self.work)
    }

    fn reads(&self) -> usize {
        self.host.fs.opened.borrow().len()
    }

    fn set(&self, default: PermissionDecision) {
        self.seen.policy.replace(policy(default));
    }

    fn options(&self) -> CodexOrreryToolsOptions {
        let protected = ProtectedPaths {
            read_only: Vec::new(),
            no_access: vec![self.at(".orrery")],
            agent_areas: Some(Vec::new()),
        };
        let deliverable = TurnDeliverable {
            kind: "file".into(),
            name: Some("report".into()),
            path: self.at("report.md"),
            required: true,
        };
        let seen = self.seen.clone();
        let live: Rc<dyn Fn() -> bool> = Rc::new(move || seen.live.get());
        let turn = CodexOrreryTurn {
            id: "turn-1".into(),
            signal: self.turn.signal(),
            live,
            deliverables: vec![deliverable],
        };
        let seen = || self.seen.clone();
        let (at_turn, at_policy, at_record, at_note, at_emit) = (seen(), seen(), seen(), seen(), seen());
        CodexOrreryToolsOptions {
            session_id: "sess".into(),
            thread_id: Rc::new(|| "thr".into()),
            live_turn: Rc::new(move |id| {
                at_turn.looks.set(at_turn.looks.get() + 1);
                let turn = (id == "turn-1" && at_turn.live.get()).then(|| turn.clone());
                Box::pin(async move { turn })
            }),
            roots: vec![self.work.clone()],
            protected_paths: Some(protected.clone()),
            host: self.host.clone(),
            policy: Rc::new(move || {
                at_policy.looks.set(at_policy.looks.get() + 1);
                let now = at_policy.policy.borrow().clone();
                Box::pin(async move { Ok(now) })
            }),
            scope: PermissionEvalContext {
                workspace_cwd: Some(self.work.clone()),
                protected_paths: Some(protected),
            },
            ask_permission: None,
            judge_read: None,
            on_ask_failed: None,
            read: Some(Rc::new(move |record| {
                at_record.records.borrow_mut().push(record);
                let seen = at_record.clone();
                Box::pin(async move { Ok(recorder(&seen, || {})) })
            })),
            on_permission: Some(Rc::new(move |info| at_note.decisions.borrow_mut().push(info.decision))),
            emit: Rc::new(move |update| at_emit.emitted.borrow_mut().push(orrery_js::json::to_value(&update))),
            peers: None,
            logger: silent_logger(),
        }
    }
}

/// Keeps each outcome, then does `then`.
fn recorder(seen: &Rc<Seen>, then: impl Fn() + 'static) -> orrery_contracts::agents::FsOutcomeRecorder {
    let seen = seen.clone();
    Rc::new(move |outcome| {
        seen.outcomes.borrow_mut().push(outcome.as_str());
        then();
        Box::pin(async { Ok(()) })
    })
}

fn call(tool: &str, args: Value) -> Value {
    json!({
        "threadId": "thr", "turnId": "turn-1", "callId": "call_1", "namespace": "orrery", "tool": tool,
        "arguments": args,
    })
}

/// The answer's text, and whether the call succeeded.
fn answered(o: &CodexOrreryToolsOptions, params: &Value) -> (String, bool) {
    let answer = local(answer_codex_orrery_tool(Some(o), params)).expect("an answer");
    said(&answer)
}

fn said(answer: &DynamicToolCallResponse) -> (String, bool) {
    match answer.content_items.as_slice() {
        [DynamicToolCallOutputContentItem::InputText { text }] => (text.clone(), answer.success),
        other => panic!("one text: {other:?}"),
    }
}

fn no(why: &str) -> (String, bool) {
    (why.to_owned(), false)
}

struct Peers {
    info: LocalMcpServerInfo,
    tools: Vec<LocalMcpTool>,
}

#[async_trait(?Send)]
impl LocalMcpServer for Peers {
    fn name(&self) -> &str {
        &self.info.name
    }
    fn server_info(&self) -> &LocalMcpServerInfo {
        &self.info
    }
    fn tools(&self) -> &[LocalMcpTool] {
        &self.tools
    }
    async fn call(
        &self,
        tool: &str,
        args: Value,
        signal: AbortSignal,
        context: LocalMcpCallContext,
    ) -> Result<LocalMcpToolResult> {
        let (turn, call) = (context.turn_id, context.tool_call_id);
        let said = json!([tool, args, signal.aborted(), turn, call]);
        let mut result = LocalMcpToolResult::text(orrery_js::json::stringify(&said));
        result.content.push(LocalMcpContent::Text { text: "and".into() });
        result.is_error = args.get("fail").map(|_| true);
        Ok(result)
    }
}

fn peers() -> Rc<dyn LocalMcpServer> {
    let schema = json!({"type": "object", "properties": {"to": {"type": "string"}}});
    Rc::new(Peers {
        info: LocalMcpServerInfo {
            name: "orrery-peers".into(),
            version: "1".into(),
        },
        tools: vec![LocalMcpTool {
            name: "peer_send".into(),
            description: "Sends".into(),
            input_schema: schema.as_object().cloned().expect("an object"),
        }],
    })
}

#[test]
fn declares_the_typescripts_tools_to_the_byte() {
    orrery_vectors::load("codex/orrery-tools.specs").check(|case| {
        let input: Value = case.input();
        let peers = (input["peers"] == true).then(peers);
        Answer::json(&codex_orrery_tool_specs(input["read"] == true, peers.as_deref()))
    });
}

#[test]
fn every_refusal_is_the_typescripts() {
    use {read_refusals as read, step_refusals as step, tool_refusals as tool};
    orrery_vectors::load("codex/orrery-tools.refusals").check(|case| {
        let texts: &[&str] = match case.input::<String>().as_str() {
            "read" => &[
                read::NO_TURN,
                read::BAD_INPUT,
                read::OUTSIDE,
                read::OUTSIDE_LINKED,
                read::UNRESOLVABLE,
                read::PROTECTED,
                read::NOT_FILE,
                read::MISSING,
                read::TOO_LARGE,
                read::UNRECORDED,
                read::CHANGED,
                read::WITHHELD,
                read::DENIED,
                read::DECLINED,
                read::NO_ANSWERER,
                read::UNANSWERED,
                read::FAILED,
            ],
            "step" => &[
                step::NO_TURN,
                step::BAD_PLAN,
                step::BAD_REPORT,
                step::NO_DELIVERABLES,
                step::FAILED,
            ],
            _ => &[tool::OFF, tool::READ_OFF, tool::OTHER_THREAD, tool::UNKNOWN],
        };
        Answer::json(&texts)
    });
    // The numbers in them are the bounds that are checked.
    assert_eq!(ORRERY_READ_MAX_FILE_BYTES, 4 * 1024 * 1024);
    assert_eq!((ORRERY_PLAN_MAX_ENTRIES, ORRERY_TEXT_MAX), (50, 500));
}

#[test]
fn numbers_lines_from_the_offset_and_says_where_to_read_on() {
    orrery_vectors::load("codex/orrery-tools.numbered").check(|case| {
        let (content, offset, limit): (String, u64, u64) = case.input();
        Answer::Output(orrery_js::json::stringify(&json!(numbered(&content, offset, limit))))
    });
}

#[test]
fn reads_an_allowed_file_recording_it_before_and_after() {
    let scene = Scene::new();
    let params = call(
        "read_file",
        json!({"file_path": scene.at("a.txt"), "offset": 2, "limit": 1}),
    );
    let (text, success) = answered(&scene.options(), &params);
    assert!(success);
    assert!(text.contains("     2\ttwo"), "{text}");
    assert_eq!(scene.reads(), 1);
    let records = scene.seen.records.borrow();
    let [record] = records.as_slice() else {
        panic!("one record: {records:?}")
    };
    let recorded = (
        record.turn_id.as_str(),
        record.display.as_str(),
        record.decision.as_str(),
    );
    assert_eq!(recorded, ("turn-1", "a.txt", "allow"));
    assert_eq!((record.linked, record.io.as_str()), (false, "bound"));
    assert_eq!(*scene.seen.outcomes.borrow(), ["completed"]);
}

#[test]
fn refuses_without_io() {
    let scene = Scene::new();
    let file = scene.at("a.txt");
    let read = |path: &str| call("read_file", json!({"file_path": path}));
    let with = |field: &str, value: Value| {
        let mut params = read(&file);
        params[field] = value;
        params
    };
    for (params, why) in [
        (read(&scene.at(".orrery/k")), read_refusals::PROTECTED),
        (read("/etc/hostname"), read_refusals::OUTSIDE),
        (read("a.txt"), read_refusals::BAD_INPUT),
        (
            call("read_file", json!({"file_path": file, "limit": 0})),
            read_refusals::BAD_INPUT,
        ),
        (
            call("read_file", json!({"file_path": file, "offset": 1.5})),
            read_refusals::BAD_INPUT,
        ),
        (with("turnId", json!("old")), read_refusals::NO_TURN),
        (with("threadId", json!("sub")), tool_refusals::OTHER_THREAD),
        (with("namespace", json!(null)), tool_refusals::UNKNOWN),
        (call("shell", json!({})), tool_refusals::UNKNOWN),
        (json!(null), tool_refusals::OTHER_THREAD),
    ] {
        assert_eq!(answered(&scene.options(), &params), no(why), "{params}");
    }
    let off = local(answer_codex_orrery_tool(None, &read(&file))).expect("an answer");
    assert_eq!(said(&off), no(tool_refusals::OFF));
    scene.set(Deny);
    assert_eq!(answered(&scene.options(), &read(&file)), no(read_refusals::DENIED));
    assert_eq!(scene.reads(), 0);
    assert!(scene.seen.records.borrow().is_empty());
}

#[cfg(unix)]
#[test]
fn decides_a_link_out_of_the_workspace_as_written_first_and_only_then_says_where_it_leads() {
    let scene = Scene::new();
    std::os::unix::fs::symlink("/etc/hostname", scene.at("out")).expect("a link");
    let params = call("read_file", json!({"file_path": scene.at("out")}));
    scene.set(Deny);
    assert_eq!(answered(&scene.options(), &params), no(read_refusals::DENIED));
    scene.set(Allow);
    assert_eq!(answered(&scene.options(), &params), no(read_refusals::OUTSIDE_LINKED));
    assert_eq!(scene.reads(), 0);
}

#[test]
fn reads_only_an_ordinary_file_and_says_so_after_the_policy() {
    let scene = Scene::new();
    std::fs::create_dir(scene.at("folder")).expect("a folder");
    let folder = call("read_file", json!({"file_path": scene.at("folder")}));
    assert_eq!(answered(&scene.options(), &folder), no(read_refusals::NOT_FILE));
    let missing = call("read_file", json!({"file_path": scene.at("missing")}));
    assert_eq!(answered(&scene.options(), &missing), no(read_refusals::MISSING));
    scene.set(Deny);
    for params in [folder, missing] {
        assert_eq!(answered(&scene.options(), &params), no(read_refusals::DENIED));
    }
}

#[test]
fn refuses_a_file_larger_than_orrery_reads_after_the_policy() {
    let scene = Scene::new();
    let size = usize::try_from(ORRERY_READ_MAX_FILE_BYTES).expect("a size") + 1;
    std::fs::write(scene.at("big.bin"), vec![b'a'; size]).expect("a file");
    let params = call("read_file", json!({"file_path": scene.at("big.bin")}));
    assert_eq!(answered(&scene.options(), &params), no(read_refusals::TOO_LARGE));
    assert_eq!(*scene.seen.outcomes.borrow(), ["failed"]);
}

#[test]
fn does_not_start_a_read_the_policy_stopped_allowing_once_it_was_recorded() {
    let scene = Scene::new();
    let mut o = scene.options();
    let seen = scene.seen.clone();
    o.read = Some(Rc::new(move |_| {
        seen.policy.replace(policy(Deny));
        let recorder = recorder(&seen, || {});
        Box::pin(async move { Ok(recorder) })
    }));
    let params = call("read_file", json!({"file_path": scene.at("a.txt")}));
    assert_eq!(answered(&o, &params), no(read_refusals::CHANGED));
    assert_eq!(scene.reads(), 0);
    assert_eq!(*scene.seen.outcomes.borrow(), ["not-dispatched"]);
}

#[test]
fn withholds_the_contents_when_the_turn_ended_during_the_read() {
    let scene = Scene::new();
    let mut o = scene.options();
    let seen = scene.seen.clone();
    o.read = Some(Rc::new(move |_| {
        let ends = seen.clone();
        let recorder = recorder(&seen, move || ends.live.set(false));
        Box::pin(async move { Ok(recorder) })
    }));
    let params = call("read_file", json!({"file_path": scene.at("a.txt")}));
    assert_eq!(answered(&o, &params), no(read_refusals::WITHHELD));
    assert_eq!(scene.reads(), 1);
    assert_eq!(*scene.seen.outcomes.borrow(), ["completed"]);
}

#[test]
fn refuses_a_read_that_is_not_admitted_before_looking_at_anything() {
    let scene = Scene::new();
    let mut o = scene.options();
    o.read = None;
    let params = call("read_file", json!({"file_path": scene.at("a.txt")}));
    assert_eq!(answered(&o, &params), no(tool_refusals::READ_OFF));
    // Not the turn, not the policy, not the file: nothing.
    assert_eq!((scene.seen.looks.get(), scene.reads()), (0, 0));
    assert_eq!(*scene.seen.decisions.borrow(), ["fs:read-not-admitted"]);
    // The step tools still answer in such a session.
    let plan = call(
        "update_plan",
        json!({"entries": [{"content": "a", "status": "pending"}]}),
    );
    assert!(answered(&o, &plan).1);
}

#[test]
fn refuses_a_read_that_no_one_could_record() {
    let scene = Scene::new();
    let mut o = scene.options();
    o.read = Some(Rc::new(|_| Box::pin(async { Err(OrreryError::plain("store down")) })));
    let params = call("read_file", json!({"file_path": scene.at("a.txt")}));
    assert_eq!(answered(&o, &params), no(read_refusals::UNRECORDED));
    assert_eq!(scene.reads(), 0);
}

fn answers(option: Option<&'static str>, before: impl Fn(Option<&PermissionInvocation>) + 'static) -> AskPermission {
    Rc::new(move |_, invocation, _| {
        before(invocation.as_ref());
        Box::pin(async move { Ok(option.map(str::to_owned)) })
    })
}

#[test]
fn asks_a_person_with_one_time_options_and_fails_the_turn_when_the_answerer_fails() {
    let scene = Scene::new();
    scene.set(Ask);
    let params = call("read_file", json!({"file_path": scene.at("a.txt")}));
    let asking = |ask: Option<AskPermission>| {
        let mut o = scene.options();
        o.ask_permission = ask;
        o
    };
    let nobody = asking(Some(answers(None, |_| {})));
    assert_eq!(answered(&nobody, &params), no(read_refusals::UNANSWERED));
    assert_eq!(answered(&asking(None), &params), no(read_refusals::NO_ANSWERER));
    let declines = asking(Some(answers(Some("decline"), |_| {})));
    assert_eq!(answered(&declines, &params), no(read_refusals::DECLINED));
    let with_note = asking(Some(answers(Some("decline"), |invocation| {
        let on_note = invocation.and_then(|invocation| invocation.on_note.clone());
        on_note.expect("a place for the note")(" not that one \n");
    })));
    let said = format!("{} They said: not that one", read_refusals::DECLINED);
    assert_eq!(answered(&with_note, &params), no(&said));

    let failed: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
    let mut o = asking(Some(Rc::new(|_, _, _| {
        Box::pin(async { Err(OrreryError::plain("no ui")) })
    })));
    let turns = failed.clone();
    o.on_ask_failed = Some(Rc::new(move |turn, error| {
        turns.borrow_mut().push((turn.to_owned(), error.message().to_owned()));
    }));
    assert_eq!(answered(&o, &params), no(read_refusals::FAILED));
    assert_eq!(*failed.borrow(), [("turn-1".to_owned(), "no ui".to_owned())]);

    // A person's allow does not hold once the policy denies it.
    let seen = scene.seen.clone();
    let denied_since = asking(Some(answers(Some("accept"), move |_| {
        seen.policy.replace(policy(Deny));
    })));
    assert_eq!(answered(&denied_since, &params), no(read_refusals::CHANGED));
    assert_eq!(scene.reads(), 0);
    let decisions = scene.seen.decisions.borrow().clone();
    assert!(
        decisions.contains(&"fs:ask:allow_once:denied-since".to_owned()),
        "{decisions:?}"
    );

    // And it lets this one read through while nothing denies it.
    scene.set(Ask);
    let allows = asking(Some(answers(Some("accept"), |_| {})));
    assert!(answered(&allows, &params).1);
    assert_eq!(
        scene.seen.records.borrow().last().expect("a record").decision,
        "ask:allow_once"
    );
}

#[test]
fn replaces_the_plan_and_checks_each_entry() {
    let scene = Scene::new();
    let plan = |entries: Value| call("update_plan", json!({"entries": entries}));
    let good = plan(json!([
        {"content": "a", "status": "completed"},
        {"content": "b", "status": "pending", "priority": "low"},
    ]));
    let taken = ("Plan updated: 2 entries, 1 completed.".to_owned(), true);
    assert_eq!(answered(&scene.options(), &good), taken);
    let shown = json!({
        "sessionUpdate": "plan",
        "entries": [
            {"content": "a", "status": "completed", "priority": "medium"},
            {"content": "b", "status": "pending", "priority": "low"},
        ],
    });
    assert_eq!(*scene.seen.emitted.borrow(), [shown]);
    let entry = json!({"content": "a", "status": "pending"});
    for bad in [
        call("update_plan", json!({})),
        call("update_plan", json!(null)),
        plan(json!([])),
        plan(json!(vec![entry; 51])),
        plan(json!([{"content": " ", "status": "pending"}])),
        plan(json!([{"content": "x".repeat(501), "status": "pending"}])),
        plan(json!([{"content": "a", "status": "done"}])),
        plan(json!([{"content": "a", "status": "pending", "priority": null}])),
    ] {
        assert_eq!(answered(&scene.options(), &bad), no(step_refusals::BAD_PLAN), "{bad}");
    }
    scene.seen.live.set(false);
    assert_eq!(answered(&scene.options(), &good), no(step_refusals::NO_TURN));
    assert_eq!(scene.seen.emitted.borrow().len(), 1);
}

#[test]
fn reports_a_deliverable_only_once_its_file_is_there_and_names_the_steps_otherwise() {
    let scene = Scene::new();
    let report = scene.at("report.md");
    let say = |args: Value| answered(&scene.options(), &call("report_deliverable", args));
    let not_there = format!("Nothing is at {report} yet. Write the deliverable there first, then report it.");
    assert_eq!(say(json!({"deliverable": "report"})), no(&not_there));
    let others = format!("{} This step's deliverables: report.", step_refusals::BAD_REPORT);
    assert_eq!(say(json!({"deliverable": "other"})), no(&others));
    for bad in [json!({}), json!({"deliverable": "report", "note": "x".repeat(501)})] {
        assert_eq!(say(bad), no(step_refusals::BAD_REPORT));
    }
    std::fs::write(&report, "# r\n").expect("a file");
    let (text, success) = say(json!({"deliverable": report, "note": "done"}));
    let taken = format!("Reported report ({report}). Orrery checks every deliverable when your turn ends.");
    assert_eq!((text, success), (taken, true));
    let shown = json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "call_1",
        "title": "Deliverable reported: report",
        "content": [{"type": "content", "content": {"type": "text", "text": "done"}}],
        "_meta": {"orrery": {"deliverableReported": {"path": report, "name": "report"}}},
    });
    assert_eq!(*scene.seen.emitted.borrow(), [shown]);
}

#[test]
fn a_peer_tool_answers_in_the_live_turn_under_the_policy() {
    let scene = Scene::new();
    let mut o = scene.options();
    let params = call("peer_send", json!({"to": "b"}));
    assert_eq!(answered(&o, &params), no(tool_refusals::UNKNOWN));
    o.peers = Some(peers());
    let called = r#"["peer_send",{"to":"b"},false,"turn-1","call_1"]"#;
    assert_eq!(answered(&o, &params), (format!("{called}\nand"), true));
    assert_eq!(*scene.seen.decisions.borrow(), ["orrery"]);
    // What the tool reports as an error is a call that did not succeed.
    assert!(!answered(&o, &call("peer_send", json!({"fail": true}))).1);
    // A rule that denies it refuses it before it runs.
    let rules = json!([{"match": {"titlePattern": "^orrery-peers: "}, "decision": "deny"}]);
    scene.seen.policy.borrow_mut().rules = orrery_js::json::from_value(rules).expect("rules");
    let (why, success) = answered(&o, &params);
    assert!(why.contains("denies this peer tool call") && !success, "{why}");
    // Outside the live turn the tool's own handlers refuse it: the call they get has ended.
    scene.seen.live.set(false);
    let (text, _) = answered(&o, &call("peer_send", json!(null)));
    assert_eq!(text, "[\"peer_send\",{},true,null,\"call_1\"]\nand");
}
