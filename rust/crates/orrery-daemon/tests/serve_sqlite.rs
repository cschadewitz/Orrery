//! `orrery serve` on a store that was switched to SQLite (#339), as a program: it answers what it answered
//! on the files, holds the store against another switch, gives its database back when it stops, and does
//! not start on what it cannot read. The TypeScript tests of the same store open it inside the test:
//! packages/cli/test/store-command.test.ts and packages/store/test/{store-backend,sqlite-switch-back,
//! sqlite-legacy-fence}.test.ts.
//!
//! `ORRERY_ORACLE=1` also runs TypeScript's daemon and TypeScript's switch on these stores; see
//! rust/vectors/README.md for what that needs.
#![cfg(unix)] // No store is switched on Windows yet (#947).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{FakeClock, Json, OrreryError, Result, json};
use orrery_core::workflow::parse_workflow;
use orrery_daemon::desktop_carryover::enter_daemon_store_format;
use orrery_daemon::launch::Launch;
use orrery_js::json::{from_value, parse, stringify, stringify_indent, to_value};
use orrery_model::{Artifact, Plan, Request, WorkItem, WorkflowDefinition};
use orrery_schema::Parse;
use orrery_store::{StoreBackend, StoreWriterEntry, Stores, file_stores, live_store_writers, recorded_store_backend};
use orrery_store_format::sqlite::database::{SqliteDatabase, SqliteOptions, SqliteResultExt as _};
use orrery_store_format::sqlite::schema::SQLITE_MIGRATIONS;
use orrery_store_format::sqlite::stores::{SqliteStoresOptions, sqlite_stores};
use orrery_store_format::store_format::{StoreFormatMode, StoreFormatStatus};
use orrery_store_format::store_format_carryover::Hook;
use orrery_store_format::store_format_switch::{
    SwitchHooks, SwitchOptions, SwitchOutcome, switch_store_to_files, switch_store_to_sqlite,
};
use orrery_sys::crypto::sha256_hex;
use orrery_sys::{os, process};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;
use rustix::process::Signal;

const CONFIG: &str = "version: 1\nstoreDir: .orrery\nworkflows: [flow.yaml]\ntemplates: []\n";
const SECRET: &str = "sk-synthetic-1234";
/// Ahead of any clock that reads the store: what still runs has then run for 0 ms, whenever that is asked.
const WRITTEN_AT: &str = "2100-01-01T00:00:00.000Z";

fn version() -> String {
    Launch::default().version().to_owned()
}

// ---------------------------------------------------------------- the store

/// The workflow at `version`. The workspace has the second one; the first is only in the store.
fn flow(version: u8) -> String {
    format!(
        r#"id: flow
name: Flow {version}
version: "{version}"
start: begin
nodes:
  begin: {{ type: start }}
  ask: {{ type: gate, question: Ship it?, options: [{{ id: ship, label: Ship }}, {{ id: stop, label: Stop }}] }}
  shipped: {{ type: end }}
  stopped: {{ type: end, outcome: failure }}
edges:
  - {{ from: begin, to: ask }}
  - {{ from: ask, to: shipped, when: "choice == 'ship'" }}
  - {{ from: ask, to: stopped, when: "choice == 'stop'" }}
"#
    )
}

fn typed<T: serde::de::DeserializeOwned>(raw: Json) -> T {
    from_value(raw).unwrap()
}

fn artifact(id: &str, media_type: &str, body: &[u8]) -> Json {
    json!({
        "id": id,
        "kind": "spec",
        "name": id,
        "mediaType": media_type,
        "contentHash": sha256_hex(body),
        "size": body.len(),
        "version": 1,
        "producedBy": { "runId": "run_done", "stepRunId": "step_build" },
        "parents": [],
        "data": {},
        "createdAt": WRITTEN_AT,
    })
}

/// A run whose launch had a secret and which ended, one that waits for a person, and a dry run.
fn events() -> Vec<(&'static str, &'static str, Json)> {
    let created = |version: &str, more: Json| {
        let mut payload = json!({
            "workflowId": "flow",
            "workflowVersion": version,
            "workflowStored": true,
            "workspace": { "hostId": "local", "cwd": "/w", "branch": "main" },
            "vars": { "target": "main", "10": "ten", "2": [1.5, null, "é😀"] },
        });
        payload
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        payload
    };
    let scheduled = |step: &str, node: &str, kind: &str| json!({ "stepRunId": step, "nodeId": node, "nodeType": kind, "attempt": 1 });
    let started = |step: &str| json!({ "stepRunId": step, "inputArtifactIds": [] });
    let update = |update: Json| json!({ "stepRunId": "step_build", "sessionId": "sess_1", "update": update });
    let text = |text: &str| update(json!({ "kind": "agent_message_chunk", "text": text }));
    let secret = json!({
        "executionInputsStored": true,
        "requestId": "req_1",
        "workItemId": "item_1",
        "vars": { "target": "main", "password": SECRET },
    });
    let dry = json!({ "dryRun": { "definitionRevision": "r1", "fixtures": "f", "capabilities": "c" } });
    let session = json!({
        "stepRunId": "step_build", "sessionId": "sess_1", "agentId": "claude", "hostId": "local", "cwd": "/w",
        "model": "opus",
    });
    let note = artifact("art_note", "text/markdown", note().as_bytes());
    let question = json!({
        "stepRunId": "step_ask",
        "requestId": "hi_1",
        "kind": "decision",
        "question": "Ship it?",
        "options": [{ "id": "ship", "label": "Ship" }],
        "context": { "z": 1, "a": { "3": "c", "1": "a" } },
    });
    let assumed = json!({ "dryRun": { "assumption": "gate-choice", "detail": "took ship" } });
    vec![
        ("run_done", "run.created", created("1", secret)),
        ("run_done", "run.started", json!({})),
        ("run_done", "step.scheduled", scheduled("step_build", "build", "agent")),
        ("run_done", "step.started", started("step_build")),
        ("run_done", "agent.session.opened", session),
        ("run_done", "agent.update", text(&format!("The password is {SECRET}."))),
        (
            "run_done",
            "agent.update",
            text("A needle in a line \u{2028} of its own."),
        ),
        (
            "run_done",
            "agent.update",
            update(json!({ "kind": "usage_update", "cost": { "amount": 0.25, "currency": "USD" } })),
        ),
        (
            "run_done",
            "artifact.recorded",
            json!({ "stepRunId": "step_build", "artifact": note }),
        ),
        (
            "run_done",
            "step.completed",
            json!({ "stepRunId": "step_build", "result": { "artifactIds": ["art_note"], "data": {}, "message": "built" } }),
        ),
        ("run_done", "run.completed", json!({ "outcome": "success" })),
        (
            "run_waits",
            "run.created",
            created("2", json!({ "requestId": "req_1" })),
        ),
        ("run_waits", "run.started", json!({})),
        ("run_waits", "step.scheduled", scheduled("step_ask", "ask", "gate")),
        ("run_waits", "step.started", started("step_ask")),
        ("run_waits", "human.requested", question),
        (
            "run_waits",
            "step.waiting",
            json!({ "stepRunId": "step_ask", "on": "human-input", "detail": "hi_1" }),
        ),
        ("run_waits", "run.paused", json!({ "reason": "human input" })),
        ("run_dry", "run.created", created("2", dry)),
        ("run_dry", "run.started", json!({})),
        ("run_dry", "step.scheduled", scheduled("step_dry", "ask", "gate")),
        ("run_dry", "step.started", started("step_dry")),
        (
            "run_dry",
            "step.completed",
            json!({ "stepRunId": "step_dry", "result": { "artifactIds": [], "choice": "ship", "data": assumed } }),
        ),
        ("run_dry", "run.completed", json!({ "outcome": "success" })),
    ]
}

fn note() -> String {
    format!("# Notes\n\nA needle, and the password {SECRET}.\n")
}

/// Write something of everything that a switch moves.
async fn fill(store: &str) -> Result<()> {
    let entered = enter_daemon_store_format(store, None, &version(), StoreFormatMode::Write).await?;
    assert_eq!(entered.status, StoreFormatStatus::Fresh);
    let clock = FakeClock::at(orrery_js::date::parse(WRITTEN_AT).unwrap());
    let stores = file_stores(store, Some(Rc::new(clock.clone())), None)?;
    for number in [1, 2] {
        let workflow: WorkflowDefinition = parse_workflow(&flow(number), "flow.yaml")?;
        assert!(stores.workflows.put(&workflow).await?);
    }
    let at = |mut record: Json| {
        record["createdAt"] = WRITTEN_AT.into();
        record["updatedAt"] = WRITTEN_AT.into();
        record
    };
    let request = at(json!({ "id": "req_1", "title": "A request", "body": "What to do." }));
    stores.requests.put(Request::parse(&request)?).await?;
    let item =
        at(json!({ "id": "item_1", "slug": "an-item", "requestId": "req_1", "title": "An item", "planId": "plan_1" }));
    stores.work_items.put(WorkItem::parse(&item)?).await?;
    let plan = at(json!({ "id": "plan_1", "key": "main", "name": "The plan" }));
    stores.plan.plans.put(Plan::parse(&plan)?).await?;
    for request in ["req_1", "req_2"] {
        let linked = json!({
            "type": "request.linked", "planId": "plan_1", "origin": { "kind": "api" }, "payload": { "requestId": request },
        });
        stores.plan.journal.append(typed(linked)).await?;
    }
    let inputs = json!({
        "runId": "run_done",
        "workflowId": "flow",
        "workflowVersion": "1",
        "vars": { "target": "main", "password": SECRET },
        "sensitiveNames": ["password"],
        "secrets": [SECRET],
    });
    stores.execution.put_inputs(typed(inputs)).await?;
    for (run, kind, payload) in events() {
        clock.advance(1_000);
        stores
            .events
            .append(typed(json!({ "type": kind, "runId": run, "payload": payload })))
            .await?;
    }
    for (id, media_type, body) in [
        ("art_note", "text/markdown", note().into_bytes()),
        ("art_shot", "image/png", vec![0x89, 0x50, 0x4e, 0x47, 0xff, 0x00]),
    ] {
        let artifact = Artifact::parse(&artifact(id, media_type, &body))?;
        stores.artifacts.put(artifact, body).await?;
    }
    let claim = json!({ "workItemId": "item_1", "runId": "run_done", "branch": "b", "at": WRITTEN_AT });
    stores.claims.claim(typed(claim)).await?;
    Ok(())
}

/// A workspace whose store holds [`fill`], on files.
struct Workspace {
    files: TempWorkspace,
    store: String,
}

impl Workspace {
    fn new() -> Self {
        let files = TempWorkspace::with_config(CONFIG);
        files.write("flow.yaml", &flow(2));
        let store = files.join(".orrery").to_str().unwrap().to_owned();
        local(fill(&store)).unwrap();
        Workspace { files, store }
    }

    fn on_sqlite() -> Self {
        let workspace = Self::new();
        workspace.switch(StoreBackend::Sqlite).unwrap();
        workspace
    }

    fn at(&self, name: &str) -> PathBuf {
        Path::new(&self.store).join(name)
    }

    fn switch(&self, to: StoreBackend) -> Result<()> {
        local(switch(&self.store, to, SwitchHooks::default()))
    }

    fn backend(&self) -> Option<StoreBackend> {
        recorded_store_backend(&self.store)
    }

    fn writers(&self) -> Vec<StoreWriterEntry> {
        live_store_writers(&self.store).unwrap()
    }

    /// The database and what SQLite keeps beside it.
    fn database_files(&self) -> Vec<String> {
        let names = fs::read_dir(&self.store).unwrap();
        let mut names: Vec<_> = names
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("metadata.sqlite"))
            .collect();
        names.sort();
        names
    }

    /// The hash of every file of the store. Not here: what any start may change, which is locks, what
    /// SQLite keeps beside a database while it reads it, and the announcement of a switch that is dead.
    fn contents(&self) -> BTreeMap<String, String> {
        let mut paths = self.files.list(".orrery");
        paths.retain(|path| {
            let passing =
                path.contains(".lock") || path.starts_with("metadata.sqlite-") || path == ".store-switch.json";
            !passing && self.at(path).is_file()
        });
        let read = |path: String| {
            let hash = sha256_hex(fs::read(self.at(&path)).unwrap());
            (path, hash)
        };
        paths.into_iter().map(read).collect()
    }

    /// What no method of `serve` answers yet, read from the store itself while nothing serves it.
    fn unserved(&self) -> String {
        let read = async |stores: &Stores| -> Result<Json> {
            Ok(json!({
                "requests": to_value(&stores.requests.list().await?),
                "workItems": to_value(&stores.work_items.list().await?),
                "plans": to_value(&stores.plan.plans.list().await?),
                "journal": to_value(&stores.plan.journal.read("plan_1").await?),
            }))
        };
        local(async {
            let stores = match self.backend() {
                Some(StoreBackend::Sqlite) => sqlite_stores(&self.store, SqliteStoresOptions::default())?,
                _ => file_stores(&self.store, None, None)?,
            };
            let kept = read(&stores).await;
            if let Some(close) = &stores.close {
                close();
            }
            kept.map(|kept| stringify_indent(&kept, 2))
        })
        .unwrap()
    }

    fn serve(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_orrery-daemon"));
        command.current_dir(self.files.path());
        self.serving(command)
    }

    /// `command`, as `serve` on this workspace, with nothing of this machine's own settings.
    fn serving(&self, mut command: Command) -> Command {
        command
            .args(["serve", "--port", "0", "--cwd"])
            .arg(self.files.path())
            .env_clear()
            .env("HOME", self.files.path());
        if let Some(path) = std::env::var_os("PATH") {
            command.env("PATH", path);
        }
        command
    }
}

async fn switch(store: &str, to: StoreBackend, hooks: SwitchHooks) -> Result<()> {
    let options = SwitchOptions {
        hooks,
        ..SwitchOptions::new(version())
    };
    let outcome = match to {
        StoreBackend::Sqlite => switch_store_to_sqlite(store, options).await?,
        StoreBackend::File => switch_store_to_files(store, options).await?,
    };
    assert!(matches!(outcome, SwitchOutcome::Switched { .. }), "{outcome:?}");
    Ok(())
}

// ---------------------------------------------------------------- the daemon

const AUTHENTICATION: &str = "authentication: ";

struct Daemon {
    program: Child,
    out: BufReader<ChildStdout>,
    address: String,
    token: String,
}

/// How a start ended that never listened: its exit code, and what it said on standard error.
#[derive(Debug, PartialEq)]
struct Refusal {
    code: Option<i32>,
    error: String,
}

impl Daemon {
    #[track_caller]
    fn start(command: Command) -> Daemon {
        Self::try_start(command).unwrap_or_else(|refusal| panic!("the daemon did not start: {refusal:?}"))
    }

    fn try_start(mut command: Command) -> std::result::Result<Daemon, Refusal> {
        let mut program = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(program.stdout.take().unwrap());
        let mut said: Vec<String> = Vec::new();
        while !said.last().is_some_and(|line| line.starts_with(AUTHENTICATION)) {
            let mut line = String::new();
            if out.read_line(&mut line).unwrap() == 0 {
                let mut error = String::new();
                program.stderr.take().unwrap().read_to_string(&mut error).unwrap();
                let code = program.wait().unwrap().code();
                assert_eq!(said, [""; 0], "it said this, then ended with {code:?}: {error}");
                // `serve` warns of the parts it does not have yet (pending.rs).
                let error = error.split_inclusive('\n');
                let error = error.filter(|line| !line.contains("this build of the daemon is not complete"));
                return Err(Refusal {
                    code,
                    error: error.collect(),
                });
            }
            said.push(line.trim_end().to_owned());
        }
        let address = said[0].split("http://").nth(1).unwrap().split(' ').next().unwrap();
        let token = said.last().unwrap().rsplit_once("token file: ").unwrap().1;
        Ok(Daemon {
            address: address.to_owned(),
            token: fs::read_to_string(token).unwrap().trim().to_owned(),
            program,
            out,
        })
    }

    /// The result of a call, which must succeed.
    #[track_caller]
    fn ask(&self, method: &str, params: Json) -> Json {
        let body = stringify(&json!({ "kind": "request", "id": 1, "method": method, "params": params }));
        let mut stream = TcpStream::connect(&self.address).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        // 1.0, so that Node answers in one piece too, not in chunks.
        write!(
            stream,
            "POST /rpc HTTP/1.0\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n{body}",
            self.address,
            self.token,
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let answer = answer.split_once("\r\n\r\n").unwrap().1;
        let mut answer: Json = parse(answer).unwrap();
        assert_eq!(answer["ok"], json!(true), "{method} {params}: {answer}");
        answer["result"].take()
    }

    /// What `hello` says of the store, which is outside the app's own workspaces and never switched in place.
    #[track_caller]
    fn assert_backend(&self, backend: &str) {
        let hello = self.ask(
            "hello",
            json!({ "client": "test/1", "protocol": { "major": 2, "minor": 0 } }),
        );
        assert_eq!(
            hello["store"],
            json!({ "backend": backend, "sqliteSwitch": "unavailable", "filesSwitch": "unavailable" })
        );
    }

    /// What it answers to every read, but for the time of the answer.
    fn answers(&self) -> Vec<(String, Json)> {
        let answer = |(method, params): (&str, Json)| {
            let asked = format!("{method} {}", stringify(&params));
            let mut result = self.ask(method, params);
            assert!(
                result.as_object_mut().unwrap().shift_remove("asOf").is_some(),
                "{asked}"
            );
            (asked, result)
        };
        reads().into_iter().map(answer).collect()
    }

    /// Tell it to stop, and wait until it has: a normal stop has code 0.
    #[track_caller]
    fn stop(mut self, signal: Signal) {
        rustix::process::kill_process(rustix::process::Pid::from_child(&self.program), signal).unwrap();
        self.out.read_to_string(&mut String::new()).unwrap();
        assert_eq!(self.program.wait().unwrap().code(), Some(0));
    }
}

impl Drop for Daemon {
    /// A test that failed leaves nothing running. One that was stopped is gone already.
    fn drop(&mut self) {
        _ = self.program.kill();
        _ = self.program.wait();
    }
}

/// The reads that `serve` answers from the store today. `runs.recovery` waits for ADMISSION's preview, and
/// the plan's reads for CORE (`pending.rs`): [`Workspace::unserved`] stands in for those.
fn reads() -> Vec<(&'static str, Json)> {
    let mut reads = vec![
        ("runs.list", json!({})),
        ("runs.list", json!({ "operations": true, "dryRuns": "include" })),
        ("runs.list", json!({ "dryRuns": "include", "limit": 1, "offset": 1 })),
        ("runs.list", json!({ "workItemId": "item_1" })),
        ("runs.dryRunReport", json!({ "runId": "run_dry" })),
        ("runs.events", json!({ "runId": "run_done", "after": 3, "limit": 2 })),
        ("runs.events", json!({ "runId": "run_done", "before": 8, "limit": 3 })),
        (
            "runs.events",
            json!({ "runId": "run_done", "types": ["agent.update"], "stepRunId": "step_build" }),
        ),
        ("inputs.list", json!({})),
        ("claims.list", json!({})),
        ("artifacts.list", json!({})),
        ("artifacts.get", json!({ "artifactId": "art_note" })),
        ("artifacts.get", json!({ "artifactId": "art_shot" })),
        ("workflows.list", json!({})),
        ("workflows.get", json!({ "id": "flow" })),
        ("workflows.get", json!({ "id": "flow", "version": "1" })),
        ("search", json!({ "query": "needle" })),
    ];
    for run in ["run_done", "run_waits", "run_dry"] {
        reads.push(("runs.get", json!({ "runId": run, "operations": true })));
        reads.push(("runs.events", json!({ "runId": run })));
    }
    reads
}

/// As text, because the entries of a map keyed by data have an order too.
#[track_caller]
fn assert_same_answers(now: &[(String, Json)], before: &[(String, Json)]) {
    assert_eq!(now.len(), before.len());
    for ((asked, now), (_, before)) in now.iter().zip(before) {
        assert_eq!(stringify_indent(now, 2), stringify_indent(before, 2), "{asked}");
    }
}

/// The answers say what [`fill`] wrote, so that two empty ones are not the same.
#[track_caller]
fn assert_says_what_was_written(answers: &[(String, Json)]) {
    let answer = |asked: &str| {
        let found = answers.iter().find(|(read, _)| read == asked);
        &found.unwrap_or_else(|| panic!("nobody asked {asked}")).1
    };
    let all = |asked: &str, list: &str, field: &str| -> Vec<Json> {
        let rows = answer(asked)[list].as_array().unwrap();
        rows.iter().map(|row| row[field].clone()).collect()
    };
    assert_eq!(all("runs.list {}", "runs", "name"), ["A request", "An item"]);
    assert_eq!(all("runs.list {}", "runs", "status"), ["waiting", "succeeded"]);
    let events = all(r#"runs.events {"runId":"run_done"}"#, "events", "type");
    let written = events_of("run_done");
    assert_eq!(events, written);
    assert_eq!(all("inputs.list {}", "inputs", "question"), ["Ship it?"]);
    assert_eq!(all("claims.list {}", "claims", "workItemId"), ["item_1"]);
    assert_eq!(all("artifacts.list {}", "artifacts", "id"), ["art_note", "art_shot"]);
    assert_eq!(
        all(r#"search {"query":"needle"}"#, "hits", "kind"),
        ["event", "artifact"]
    );
    let kept = answer(r#"workflows.get {"id":"flow","version":"1"}"#);
    assert_eq!(kept["workflow"]["name"], json!("Flow 1"));
    // Both halves of a protected run: its own log, and the private record that says what to withhold.
    let note = answer(r#"artifacts.get {"artifactId":"art_note"}"#)["text"]
        .as_str()
        .unwrap();
    assert!(note.starts_with("# Notes\n\nA needle, and the password "), "{note}");
    for (asked, answer) in answers {
        assert!(!stringify(answer).contains(SECRET), "{asked} shows the secret");
    }
}

fn events_of(run: &str) -> Vec<Json> {
    let events = events().into_iter().filter(|(id, _, _)| *id == run);
    events.map(|(_, kind, _)| json!(kind)).collect()
}

// ---------------------------------------------------------------- the tests

#[test]
fn answers_on_sqlite_as_it_did_on_the_files_and_so_again_after_the_switch_back() {
    let workspace = Workspace::new();
    let unserved = workspace.unserved();
    let daemon = Daemon::start(workspace.serve());
    daemon.assert_backend("file");
    let before = daemon.answers();
    assert_says_what_was_written(&before);
    daemon.stop(Signal::TERM);

    for (to, backend) in [(StoreBackend::Sqlite, "sqlite"), (StoreBackend::File, "file")] {
        workspace.switch(to).unwrap();
        assert_eq!(workspace.unserved(), unserved, "{backend}");
        let daemon = Daemon::start(workspace.serve());
        daemon.assert_backend(backend);
        assert_same_answers(&daemon.answers(), &before);
        daemon.stop(Signal::TERM);
        assert_eq!(workspace.backend(), Some(to));
    }
    assert_eq!(workspace.database_files(), [""; 0]);
}

#[test]
fn is_not_switched_back_while_it_serves_and_leaves_the_store_free_when_it_stops() {
    for signal in [Signal::INT, Signal::TERM] {
        let workspace = Workspace::on_sqlite();
        let daemon = Daemon::start(workspace.serve());
        let before = daemon.answers();
        let writers = workspace.writers();
        assert_eq!(writers.len(), 1, "{writers:?}");
        assert_eq!(writers[0].pid, json!(daemon.program.id()));
        // It reads the database through its log, which the end of the last connection removes.
        let open = ["metadata.sqlite", "metadata.sqlite-shm", "metadata.sqlite-wal"];
        assert_eq!(workspace.database_files(), open);

        let refused = workspace.switch(StoreBackend::File).unwrap_err();
        assert_is_busy(&refused, &workspace, &daemon);
        daemon.assert_backend("sqlite");
        assert_same_answers(&daemon.answers(), &before);

        daemon.stop(signal);
        assert_eq!(fs::read_dir(workspace.at(".store-writers")).unwrap().count(), 0);
        // As TypeScript's daemon leaves it: `answers_and_leaves_the_store_as_typescripts_daemon_does`.
        assert_eq!(workspace.database_files(), ["metadata.sqlite"]);
        workspace.switch(StoreBackend::File).unwrap();
        assert_eq!(workspace.backend(), Some(StoreBackend::File));
    }
}

/// `busyWritersOnSqlite` of store-format.ts.
#[track_caller]
fn assert_is_busy(refused: &OrreryError, workspace: &Workspace, daemon: &Daemon) {
    assert_eq!(refused.code().as_str(), "STORE_FORMAT");
    let writer = format!(
        "orrery {} on {}, Orrery {}",
        daemon.program.id(),
        os::hostname(),
        version()
    );
    assert_eq!(
        refused.message(),
        format!(
            "This store is open in 1 other Orrery process ({writer}), so it stays on SQLite. Stop every Orrery app, daemon and command using it, then switch it again. Nothing was changed."
        )
    );
    assert_eq!(refused.detail("reason"), Some(&json!("BUSY")));
    assert_eq!(refused.detail("storeDir"), Some(&json!(workspace.store)));
}

/// A switch whose process was killed.
#[derive(Clone, Copy, Debug)]
struct Killed {
    to: StoreBackend,
    /// Whether that was after the marker was written, which decides whether the switch happened.
    decided: bool,
}

const fn killed(to: StoreBackend, decided: bool) -> Killed {
    Killed { to, decided }
}

/// What a process that a test starts to be killed is given: the switch, and the store.
const ROLE: &str = "ORRERY_TEST_ROLE";

impl Killed {
    /// Leave `workspace`, which is on files, as that switch leaves it.
    fn leave(self, workspace: &Workspace) {
        if self.to == StoreBackend::File {
            workspace.switch(StoreBackend::Sqlite).unwrap();
        }
        let role =
            json!({ "sqlite": self.to == StoreBackend::Sqlite, "decided": self.decided, "store": workspace.store });
        let test = "settles_a_switch_that_was_killed_and_serves";
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", test, "--nocapture"]).env(ROLE, stringify(&role));
        let output = child.output().unwrap();
        assert_eq!(output.status.signal(), Some(9), "{output:?}");
        assert!(workspace.at(".sqlite-switch/journal.json").exists());
    }

    /// The other side of [`leave`](Self::leave), in its process.
    fn die(role: &str) {
        let role: Json = parse(role).unwrap();
        let kill: Option<Hook> = Some(Rc::new(|| {
            process::kill(process::pid().cast_signed(), 9).unwrap();
            unreachable!("killed")
        }));
        let mut hooks = SwitchHooks::default();
        if role["decided"] == json!(true) {
            hooks.after_marker = kill;
        } else {
            hooks.before_marker = kill;
        }
        let to = if role["sqlite"] == json!(true) {
            StoreBackend::Sqlite
        } else {
            StoreBackend::File
        };
        local(switch(role["store"].as_str().unwrap(), to, hooks)).unwrap();
    }
}

/// `settleSqliteSwitch` of store-format.ts: a start finishes a switch whose marker was written, and undoes
/// one whose marker was not.
#[test]
fn settles_a_switch_that_was_killed_and_serves() {
    if let Ok(role) = std::env::var(ROLE) {
        return Killed::die(&role);
    }
    for (switch, settled) in [
        (killed(StoreBackend::Sqlite, false), "file"),
        (killed(StoreBackend::Sqlite, true), "sqlite"),
        (killed(StoreBackend::File, false), "sqlite"),
        (killed(StoreBackend::File, true), "file"),
    ] {
        let workspace = Workspace::new();
        let daemon = Daemon::start(workspace.serve());
        let before = daemon.answers();
        daemon.stop(Signal::TERM);

        switch.leave(&workspace);
        let daemon = Daemon::start(workspace.serve());
        daemon.assert_backend(settled);
        assert_same_answers(&daemon.answers(), &before);
        assert!(!workspace.at(".sqlite-switch").exists(), "{switch:?}");
        daemon.stop(Signal::TERM);
    }
}

const NEWER_SCHEMA: i64 = 1000;

/// What a later Orrery's migrations leave.
fn make_database_newer(workspace: &Workspace) {
    let file = workspace.at("metadata.sqlite");
    let database = SqliteDatabase::new(file.to_str().unwrap(), SqliteOptions::default()).unwrap();
    let newer = format!("PRAGMA user_version = {NEWER_SCHEMA}");
    local(database.statement(|db| db.execute_batch(&newer).sql())).unwrap();
    database.close();
}

/// Another file in the place of the store's database, with the same bytes.
fn replace_database(workspace: &Workspace) {
    let (database, copy) = (workspace.at("metadata.sqlite"), workspace.at("metadata.sqlite-copy"));
    fs::copy(&database, &copy).unwrap();
    fs::rename(&copy, &database).unwrap();
}

/// A store that no daemon starts on, with the message and the details of the refusal.
struct Refused {
    why: &'static str,
    workspace: Workspace,
    message: String,
    details: Json,
}

fn refused_stores() -> Vec<Refused> {
    let newer = Workspace::on_sqlite();
    make_database_newer(&newer);
    let mut stores = vec![Refused {
        why: "a database from a later Orrery",
        message: format!("SQLite metadata schema {NEWER_SCHEMA} is newer than this build"),
        details: json!({
            "reason": "NEWER",
            "file": newer.at("metadata.sqlite").to_str().unwrap(),
            "schema": NEWER_SCHEMA,
            "supported": SQLITE_MIGRATIONS.len(),
        }),
        workspace: newer,
    }];

    // A start settles a switch only on the database that its journal names.
    for (why, switch) in [
        (
            "switched to SQLite, on another database",
            killed(StoreBackend::Sqlite, true),
        ),
        (
            "half switched back, from another database",
            killed(StoreBackend::File, false),
        ),
        (
            "switched back, beside another database",
            killed(StoreBackend::File, true),
        ),
    ] {
        let workspace = Workspace::new();
        switch.leave(&workspace);
        replace_database(&workspace);
        let journal: Json = parse(&workspace.files.read(".orrery/.sqlite-switch/journal.json")).unwrap();
        let message = match switch.to {
            StoreBackend::Sqlite => "A switch of this store between files and SQLite was interrupted. Start Orrery once to finish or undo it; nothing reads the store until then.".to_owned(),
            StoreBackend::File => format!(
                "A switch of this store from SQLite back to files was interrupted, and Orrery cannot confirm that metadata.sqlite is the database the switch started from, so it keeps the database and the switch's journal as they are; nothing reads the store until this is resolved. The store as it was before the switch is in the backup at {}.",
                journal["backup"].as_str().unwrap()
            ),
        };
        let details = json!({ "reason": "INTERRUPTED", "storeDir": workspace.store });
        stores.push(Refused {
            why,
            workspace,
            message,
            details,
        });
    }

    let damaged = Workspace::new();
    killed(StoreBackend::Sqlite, true).leave(&damaged);
    let journal = damaged.files.write(".orrery/.sqlite-switch/journal.json", "{");
    stores.push(Refused {
        why: "a damaged journal",
        message: format!(
            "{} is damaged; restore the store from its format backup.",
            journal.display()
        ),
        details: json!({ "reason": "DAMAGED", "storeDir": damaged.store }),
        workspace: damaged,
    });
    stores
}

#[test]
fn refuses_a_database_from_a_later_orrery_and_a_switch_it_cannot_settle() {
    for Refused {
        why,
        workspace,
        message,
        details,
    } in refused_stores()
    {
        let before = workspace.contents();
        let refusal = Daemon::try_start(workspace.serve()).err().expect(why);
        let error = format!("error [STORE_FORMAT]: {message}\n{}\n", stringify_indent(&details, 2));
        assert_eq!(refusal, Refusal { code: Some(1), error }, "{why}");
        assert_eq!(workspace.contents(), before, "{why}");
        assert_eq!(workspace.writers(), [], "{why}");
    }
}

// ---------------------------------------------------------------- beside TypeScript

/// The TypeScript sources, run by Node.
struct TypeScript {
    node: OsString,
}

impl TypeScript {
    /// `None` unless `ORRERY_ORACLE=1`, as `orrery_vectors::Oracle` has it, so that `cargo test` needs no Node.
    fn find() -> Option<Self> {
        if std::env::var("ORRERY_ORACLE").as_deref() != Ok("1") {
            eprintln!("skipped: set ORRERY_ORACLE=1 to compare with the TypeScript");
            return None;
        }
        let node = std::env::var_os("ORRERY_ORACLE_NODE").unwrap_or_else(|| "node".into());
        Some(TypeScript { node })
    }

    fn run(&self, script: &str) -> Command {
        let mut command = Command::new(&self.node);
        command
            .args(["--import", "tsx", script])
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.."));
        command
    }

    fn serve(&self, workspace: &Workspace) -> Command {
        workspace.serving(self.run("packages/cli/src/main.ts"))
    }

    /// Its own switch, and how that ended.
    fn switch(&self, workspace: &Workspace, to: &str) -> Json {
        let mut command = self.run("rust/crates/orrery-daemon/tests/serve_sqlite/switch.mjs");
        let output = command.args([to, &workspace.store, &version()]).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        parse(str::from_utf8(&output.stdout).unwrap()).unwrap()
    }
}

#[test]
fn serves_a_store_that_typescript_switched_and_keeps_typescript_from_switching_it_back() {
    let Some(typescript) = TypeScript::find() else { return };
    let workspace = Workspace::new();
    let daemon = Daemon::start(workspace.serve());
    let before = daemon.answers();
    daemon.stop(Signal::TERM);

    assert_eq!(typescript.switch(&workspace, "sqlite"), json!({ "status": "switched" }));
    let daemon = Daemon::start(workspace.serve());
    daemon.assert_backend("sqlite");
    assert_same_answers(&daemon.answers(), &before);

    let theirs = typescript.switch(&workspace, "files");
    let ours = workspace.switch(StoreBackend::File).unwrap_err();
    assert_is_busy(&ours, &workspace, &daemon);
    let ours = json!({ "code": ours.code().as_str(), "message": ours.message(), "details": ours.details() });
    assert_eq!(theirs, ours);
    daemon.stop(Signal::TERM);

    assert_eq!(typescript.switch(&workspace, "files"), json!({ "status": "switched" }));
    let daemon = Daemon::start(workspace.serve());
    daemon.assert_backend("file");
    assert_same_answers(&daemon.answers(), &before);
    daemon.stop(Signal::TERM);
}

/// The same answers but for the order of an object's fields, and the same files afterwards.
#[test]
fn answers_and_leaves_the_store_as_typescripts_daemon_does() {
    let Some(typescript) = TypeScript::find() else { return };
    let workspace = Workspace::on_sqlite();
    let mut seen = Vec::new();
    for serve in [typescript.serve(&workspace), workspace.serve()] {
        let daemon = Daemon::start(serve);
        daemon.assert_backend("sqlite");
        let (answers, open) = (daemon.answers(), workspace.database_files());
        daemon.stop(Signal::TERM);
        seen.push((answers, open, workspace.database_files(), workspace.writers()));
    }
    let [theirs, ours] = &seen[..] else { unreachable!() };
    assert_eq!((&ours.1, &ours.2, &ours.3), (&theirs.1, &theirs.2, &theirs.3));
    let answers = ours.0.iter().zip(&theirs.0);
    let (ours, theirs): (Vec<_>, Vec<_>) = answers.filter(|(ours, theirs)| ours != theirs).unzip();
    assert_eq!(ours, theirs);
}

#[test]
fn refuses_what_typescripts_daemon_refuses_in_the_same_words() {
    let Some(typescript) = TypeScript::find() else { return };
    for Refused { why, workspace, .. } in refused_stores() {
        let before = workspace.contents();
        let theirs = Daemon::try_start(typescript.serve(&workspace)).err().expect(why);
        assert_eq!(workspace.contents(), before, "{why}");
        let ours = Daemon::try_start(workspace.serve()).err().expect(why);
        assert_eq!(ours, theirs, "{why}");
    }
}
