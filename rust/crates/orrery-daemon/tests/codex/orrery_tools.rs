//! Orrery's own tools inside Codex (#1173). The session declares them as dynamic tools (namespace
//! `orrery`), and the scripted model calls them:
//!
//! - `orrery.read_file` the policy allows: Orrery reads through the owned fs gate (bound read, the
//!   authorization recorded before the I/O and its outcome after) and Codex hands the model the
//!   numbered contents;
//! - one the policy denies: Codex gets an error item, and Orrery performs no I/O and records none;
//! - one the policy asks about: a person's one-time allow reads it, a decline (with their reason)
//!   does not;
//! - `orrery.update_plan` and `orrery.report_deliverable` reach the step as a plan and a report;
//! - a step's session (the read not admitted) declares only the plan and deliverable tools;
//! - a resumed thread keeps the tools Codex was given, and a session that does not admit the read
//!   refuses a call to it.
//!
//! Such a session also has Codex's experimental API, so its background terminals are listed and
//! stopped here (#1652).
//!
//! From packages/cli/test/codex-app-server-orrery-tools-real-1173.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_base::Result;
use orrery_codex::codex_app_server_orrery_tools::{read_refusals, tool_refusals};
use orrery_codex::codex_app_server_session::options::{CodexOfferedOrreryTools, OpenCodexAppServerSessionOptions};
use orrery_contracts::acp::{PermissionOptionKind, RequestPermissionRequest, StopReason};
use orrery_contracts::agents::{
    AgentHost, AgentSession, AskPermission, BoundFs, BoundReadOptions, FsAccess, FsAuthorizationRecord, FsIoMode,
    FsOperationOutcome, FsOutcomeRecorder, HostFileSystem, HostLayer, LiveSessionControl, LiveSessionControlKind,
    OwnedFsBinding, PromptOptions, ReadBytesOptions, TurnContext, TurnDeliverable, TurnResult, WriteBytesSource,
};
use orrery_js::json::{Value, json, parse, stringify, to_value};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use crate::support::model::{Step, script};
use crate::support::{Place, local_host, open, prompt, prompt_with, real};

fn orrery(tool: &str, args: Value) -> Step {
    Step::tool(tool, args).in_namespace("orrery")
}

/// The local host, its bound reads counted.
struct CountingHost {
    inner: Rc<dyn AgentHost>,
    fs: Rc<CountingFs>,
}

struct CountingFs {
    inner: Rc<dyn HostFileSystem>,
    seen: Rc<Seen>,
}

impl HostLayer for CountingHost {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.inner
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.fs.clone()
    }
}

#[async_trait(?Send)]
impl HostFileSystem for CountingFs {
    async fn read_file(&self, path: &str) -> Result<String> {
        self.inner.read_file(path).await
    }
    async fn read_file_bytes(&self, path: &str, options: ReadBytesOptions) -> Result<Vec<u8>> {
        self.inner.read_file_bytes(path, options).await
    }
    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        self.inner.write_file(path, content).await
    }
    async fn write_file_bytes(&self, path: &str, source: WriteBytesSource) -> Result<()> {
        self.inner.write_file_bytes(path, source).await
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

impl CountingFs {
    fn inner_bound(&self) -> &dyn BoundFs {
        self.inner.bound().expect("a local host's bound I/O")
    }
}

#[async_trait(?Send)]
impl BoundFs for CountingFs {
    async fn read(&self, binding: &OwnedFsBinding, options: BoundReadOptions) -> Result<String> {
        self.seen.reads.set(self.seen.reads.get() + 1);
        self.inner_bound().read(binding, options).await
    }
    async fn write(&self, binding: &OwnedFsBinding, content: &str) -> Result<()> {
        self.inner_bound().write(binding, content).await
    }
    async fn write_compatibility(&self, binding: &OwnedFsBinding, content: &str) -> Result<()> {
        self.inner_bound().write_compatibility(binding, content).await
    }
}

/// An entry of the durable record of Orrery's own file executor.
#[derive(Debug)]
enum Recorded {
    Authorized(Box<FsAuthorizationRecord>),
    Ended(FsOperationOutcome),
}

/// What a session did and said, in order.
#[derive(Default)]
struct Seen {
    reads: Cell<usize>,
    records: RefCell<Vec<Recorded>>,
    decisions: RefCell<Vec<String>>,
    asked: RefCell<Vec<RequestPermissionRequest>>,
    /// Each update as the agent's own JSON.
    updates: RefCell<Vec<Value>>,
}

impl Seen {
    fn updates_of(&self, kind: &str) -> Vec<Value> {
        let updates = self.updates.borrow();
        let of_kind = updates.iter().filter(|update| update["sessionUpdate"] == kind);
        of_kind.cloned().collect()
    }

    fn decided(&self, decision: &str) -> bool {
        self.decisions.borrow().iter().any(|made| made == decision)
    }

    #[track_caller]
    fn assert_untouched(&self) {
        assert_eq!(self.reads.get(), 0);
        assert!(self.records.borrow().is_empty(), "{:?}", self.records.borrow());
    }
}

async fn place() -> Place {
    let place = Place::new().await;
    place.write("work/notes.txt", "first line\nsecond line\n");
    place
}

/// Options for a session that admits Orrery's read explicitly, under a policy of this default.
fn admitting_the_read(place: &Place, policy: &str) -> (OpenCodexAppServerSessionOptions, Rc<Seen>) {
    let seen = Rc::new(Seen::default());
    let inner = local_host();
    let fs = CountingFs {
        inner: inner.fs(),
        seen: seen.clone(),
    };
    let mut options = place.options();
    options.host = Rc::new(CountingHost { inner, fs: Rc::new(fs) });
    options.agent = place.agent(json!({ "permissions": { "default": policy, "rules": [] } }));
    options.orrery_tools = Some(CodexOfferedOrreryTools {
        read: true,
        ..CodexOfferedOrreryTools::default()
    });
    let recording = seen.clone();
    options.record_fs_operation = Some(Rc::new(move |record| {
        recording.records.borrow_mut().push(Recorded::Authorized(record.into()));
        let recording = recording.clone();
        let ended: FsOutcomeRecorder = Rc::new(move |outcome| {
            recording.records.borrow_mut().push(Recorded::Ended(outcome));
            Box::pin(async { Ok(()) })
        });
        Box::pin(async { Ok(ended) })
    }));
    let deciding = seen.clone();
    options.on_permission = Some(Rc::new(move |info| {
        deciding.decisions.borrow_mut().push(info.decision);
    }));
    let updating = seen.clone();
    options.on_update = Some(Rc::new(move |event| {
        updating.updates.borrow_mut().push(to_value(&event.raw));
    }));
    (options, seen)
}

/// What a step's session gets: Orrery's tools without the read.
fn steps() -> Option<CodexOfferedOrreryTools> {
    Some(CodexOfferedOrreryTools::default())
}

/// A person who answers every ask with `option`, and this note beside it.
fn answering(seen: &Rc<Seen>, option: &'static str, note: Option<&'static str>) -> Option<AskPermission> {
    let seen = seen.clone();
    Some(Rc::new(move |request, invocation, _| {
        seen.asked.borrow_mut().push(request);
        let on_note = invocation.and_then(|invocation| invocation.on_note);
        if let (Some(note), Some(on_note)) = (note, on_note) {
            on_note(note);
        }
        Box::pin(async move { Ok(Some(option.to_owned())) })
    }))
}

/// One turn that takes `steps`, after which the session is closed.
async fn run(session: Rc<dyn AgentSession>, steps: &[Step]) -> TurnResult {
    let turn = prompt(&session, &script(steps)).await;
    session.close().await.expect("a close");
    turn
}

fn read_notes(place: &Place) -> Step {
    orrery("read_file", json!({ "file_path": place.path("work/notes.txt") }))
}

fn has_orrerys_tools(place: &Place) -> bool {
    place.model.tools.borrow().contains("orrery")
}

#[test]
fn lists_a_command_left_running_in_a_background_terminal_and_stops_it() {
    real(120, async {
        let place = place().await;
        let mut options = place.options();
        options.agent = place.agent(json!({ "permissions": { "default": "allow" } }));
        options.orrery_tools = steps();
        options.ask_permission = Some(Rc::new(|request: RequestPermissionRequest, _, _| {
            let mut offered = request.options.into_iter();
            let once = offered.find(|option| option.kind == PermissionOptionKind::AllowOnce);
            Box::pin(async move { Ok(once.map(|option| option.option_id)) })
        }));
        let session = open(options).await;
        let live = session.live_controls().expect("live controls");
        assert!(live.kinds().contains(&LiveSessionControlKind::StopTask));
        let listed = async || live.diagnostics().await.expect("diagnostics").tasks;
        assert_eq!(listed().await, []);
        let beats = place.path("work/beats.txt");
        let size = || std::fs::metadata(&beats).map_or(0, |file| file.len());
        let command = "while :; do echo beat >> beats.txt; sleep 0.1; done";
        let left = json!({
            "cmd": command,
            "yield_time_ms": 500,
            "sandbox_permissions": "require_escalated",
            "justification": "test",
        });
        prompt(&session, &script(&[Step::tool("exec_command", left)])).await;

        let tasks = listed().await;
        assert_eq!(tasks.len(), 1, "{tasks:?}");
        let task = &tasks[0];
        assert!(task.task_id.bytes().all(|b| b.is_ascii_digit()), "{task:?}");
        assert_eq!(
            (task.r#type.as_str(), task.description.as_deref()),
            ("terminal", Some(command))
        );
        let before = size();
        soon(async || size() > before).await;
        let stop = || LiveSessionControl::StopTask {
            task_id: task.task_id.clone(),
        };
        let stopped = live.apply(stop(), None).await.expect("a stop");
        assert_eq!(stopped.record, format!("background terminal {} stopped", task.task_id));
        soon(async || listed().await.is_empty()).await;
        // Stopped, and not only off the list: the file no longer grows.
        let after = size();
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(size(), after);
        let again = live.apply(stop(), None).await.expect_err("nothing to stop");
        assert_eq!(again.code().as_str(), "NOT_SUPPORTED");
        session.close().await.expect("a close");
    });
}

/// Wait until `holds`, five seconds at most.
async fn soon(holds: impl AsyncFn() -> bool) {
    for _ in 0..100 {
        if holds().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("it did not come to hold in five seconds");
}

#[test]
fn reads_a_file_the_policy_allows_through_orrerys_owned_fs_gate_and_hands_codex_its_contents() {
    real(120, async {
        let place = place().await;
        let (options, seen) = admitting_the_read(&place, "allow");
        let turn = run(open(options).await, &[read_notes(&place)]).await;
        assert_eq!(turn.stop_reason, StopReason::EndTurn);
        assert!(has_orrerys_tools(&place));
        assert_eq!(
            *place.model.outputs.borrow(),
            [stringify("     1\tfirst line\n     2\tsecond line")]
        );
        assert_eq!(seen.reads.get(), 1);
        // Recorded before the I/O, and how it went after.
        let records = seen.records.borrow();
        let [
            Recorded::Authorized(read),
            Recorded::Ended(FsOperationOutcome::Completed),
        ] = &records[..]
        else {
            panic!("an authorization and its outcome: {records:?}");
        };
        assert_eq!(
            (read.access, read.display.as_str(), read.io, read.decision.as_str()),
            (FsAccess::Read, "notes.txt", FsIoMode::Bound, "allow")
        );
        assert!(seen.decided("fs:allow"));
        // The run shows the call as a read, without the file's contents.
        assert_includes(
            &seen.updates_of("tool_call")[0],
            json!({ "title": "orrery.read_file", "kind": "read" }),
        );
        assert!(!stringify(&*seen.updates.borrow()).contains("second line"));
    });
}

#[test]
fn answers_a_read_the_policy_denies_with_an_error_item_and_performs_no_io() {
    real(120, async {
        let place = place().await;
        let (options, seen) = admitting_the_read(&place, "deny");
        run(open(options).await, &[read_notes(&place)]).await;
        let outputs = place.model.outputs.borrow();
        assert_eq!(outputs.len(), 1);
        assert!(outputs[0].contains(read_refusals::DENIED));
        assert!(!outputs[0].contains("first line"));
        seen.assert_untouched();
        assert!(seen.decided("fs:deny"));
        let ended = seen.updates_of("tool_call_update");
        assert_includes(ended.last().expect("the call's end"), json!({ "status": "failed" }));
    });
}

#[test]
fn reads_after_a_persons_one_time_allow_and_not_after_their_decline_which_carries_their_reason() {
    real(180, async {
        let place = place().await;
        let notes = place.path("work/notes.txt");
        let (mut options, allowed) = admitting_the_read(&place, "ask");
        options.ask_permission = answering(&allowed, "accept", None);
        let second_line = orrery("read_file", json!({ "file_path": notes, "offset": 2 }));
        run(open(options).await, &[second_line]).await;
        let asked = allowed.asked.take();
        assert_eq!(asked.len(), 1);
        assert_includes(
            &asked[0].tool_call,
            json!({ "title": format!("Read {notes}"), "kind": "read" }),
        );
        let offered: Vec<_> = asked[0].options.iter().map(|option| option.kind).collect();
        assert_eq!(
            offered,
            [PermissionOptionKind::AllowOnce, PermissionOptionKind::RejectOnce]
        );
        assert_eq!(place.model.outputs.take(), [stringify("     2\tsecond line")]);
        let records = allowed.records.take();
        let Some(Recorded::Authorized(read)) = records.first() else {
            panic!("an authorization first: {records:?}");
        };
        assert_eq!(read.decision, "ask:allow_once");

        let (mut options, declined) = admitting_the_read(&place, "ask");
        options.ask_permission = answering(&declined, "decline", Some("use the README instead"));
        run(open(options).await, &[read_notes(&place)]).await;
        let outputs = place.model.outputs.borrow();
        assert!(outputs[0].contains(read_refusals::DECLINED));
        assert!(outputs[0].contains("use the README instead"));
        declined.assert_untouched();
    });
}

#[test]
fn takes_the_steps_plan_and_a_reported_deliverable() {
    real(120, async {
        let place = place().await;
        let (options, seen) = admitting_the_read(&place, "allow");
        let session = open(options).await;
        place.write("work/out.md", "# result\n");
        let out = place.path("work/out.md");
        let plan = json!({
            "entries": [
                { "content": "Write the result", "status": "completed" },
                { "content": "Report it", "status": "in_progress", "priority": "high" },
            ],
        });
        let report = json!({ "deliverable": "result", "note": "the summary" });
        let steps = script(&[
            orrery("update_plan", plan),
            orrery("report_deliverable", report),
            orrery("report_deliverable", json!({ "deliverable": "nope" })),
        ]);
        let deliverable = TurnDeliverable {
            kind: "file".to_owned(),
            name: Some("result".to_owned()),
            path: out.clone(),
            required: true,
            media_type: None,
        };
        let turn = TurnContext {
            run_id: "r".to_owned(),
            step_run_id: "sr".to_owned(),
            delegation_id: "d".to_owned(),
            node_id: "n".to_owned(),
            attempt: 1,
            task: "t".to_owned(),
            deliverables: vec![deliverable],
            ..TurnContext::default()
        };
        let options = PromptOptions {
            turn: Some(Rc::new(turn)),
            ..PromptOptions::default()
        };
        prompt_with(&session, &steps, options).await;
        session.close().await.expect("a close");

        let outputs = place.model.outputs.borrow();
        assert!(outputs[0].contains("Plan updated: 2 entries, 1 completed."));
        assert!(outputs[1].contains(&format!("Reported result ({out})")));
        assert!(outputs[2].contains("This step's deliverables: result."));
        let plan = json!({
            "sessionUpdate": "plan",
            "entries": [
                { "content": "Write the result", "status": "completed", "priority": "medium" },
                { "content": "Report it", "status": "in_progress", "priority": "high" },
            ],
        });
        assert!(seen.updates_of("plan").contains(&plan));
        let reported = json!({ "orrery": { "deliverableReported": { "path": out, "name": "result" } } });
        assert!(
            seen.updates_of("tool_call_update")
                .iter()
                .any(|update| { update["title"] == "Deliverable reported: result" && update["_meta"] == reported })
        );
    });
}

#[test]
fn declares_only_the_step_tools_when_the_read_is_not_admitted() {
    real(120, async {
        let place = place().await;
        let (mut options, _) = admitting_the_read(&place, "allow");
        options.orrery_tools = steps();
        run(open(options).await, &[]).await;
        let requests = place.model.requests.borrow();
        let last = parse(requests.last().expect("a request")).expect("its JSON");
        let offered = last["tools"].as_array().expect("tools");
        let namespace = offered
            .iter()
            .find(|tool| tool["type"] == "namespace" && tool["name"] == "orrery")
            .expect("Orrery's namespace");
        let tools = namespace["tools"].as_array().expect("its tools");
        let mut names: Vec<_> = tools.iter().map(|tool| tool["name"].as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, [Some("report_deliverable"), Some("update_plan")]);
    });
}

#[test]
fn refuses_orrerys_read_on_a_resumed_thread_when_the_session_does_not_admit_it() {
    real(180, async {
        let place = place().await;
        let (options, _) = admitting_the_read(&place, "allow");
        let session = open(options).await;
        let thread = session.acp_session_id().to_owned();
        // A thread Codex has run a turn on is one it keeps, with its tools.
        run(session, &[]).await;
        place.model.tools.borrow_mut().clear();

        let (mut options, seen) = admitting_the_read(&place, "allow");
        options.orrery_tools = steps();
        options.resume_thread_id = Some(thread.clone());
        let resumed = open(options).await;
        run(resumed.clone(), &[read_notes(&place)]).await;
        // Codex kept the read with the thread (it was resumed, not started anew), and Orrery refused
        // the call before looking at anything.
        assert_eq!(resumed.acp_session_id(), thread);
        assert!(has_orrerys_tools(&place));
        assert!(place.model.outputs.borrow()[0].contains(tool_refusals::READ_OFF));
        assert_eq!(*seen.decisions.borrow(), ["fs:read-not-admitted"]);
        seen.assert_untouched();
    });
}
