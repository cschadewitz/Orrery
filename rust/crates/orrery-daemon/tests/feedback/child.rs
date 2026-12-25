//! The daemon process of the failure matrix, from packages/cli/test/feedback-pipeline-child.ts: this
//! test program itself, running [`daemon`] over a world's store until the pipeline reaches a named
//! point, where it kills itself. That runs no destructor and releases no lease or lock, so the store
//! holds exactly what a crash there leaves behind.
//!
//! rust/conformance/feedback-takeover.mjs starts it too, over a world of the TypeScript's, where it takes
//! over from a TypeScript daemon or leaves its work to one.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{Json, json};
use orrery_js::json::{from_value, parse, stringify, to_value};
use orrery_model::FeedbackLaneState;
use orrery_protocol::generated::TriggersGetParams;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_store::{ArtifactQuery, IntakePayloadStore as _, IntakeQuery, ProtectedIntakePayloadStore};
use orrery_testkit::local;
use orrery_triggers::triggers_model::TriggersModel;
use serde::Deserialize;
use tokio::process::Command;
use tokio::time::timeout;

use crate::daemon::{FeedbackDaemon, FeedbackDaemonOptions};
use crate::world::{BINDING_ID, FeedbackWorld, FeedbackWorldFacts};

const ORDERS: &str = "ORRERY_TEST_FEEDBACK_DAEMON";
/// It says so when it never reached the point.
const DONE: &str = "@@done";
const READS: &str = "@@reads";
/// Windows has no signal to send oneself: the child exits there, which runs no destructor either.
const KILLED: i32 = 87;
const DEADLINE: Duration = Duration::from_secs(120);

fn die() -> ! {
    #[cfg(unix)]
    let _ = rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::KILL);
    std::process::exit(KILLED)
}

/// What the process is to do.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Orders {
    root: PathBuf,
    fence: i64,
    skew_ms: i64,
    bound: bool,
    /// Where it dies.
    point: Option<String>,
    cycles: usize,
    /// Say what the store holds after the cycles, as one line of JSON after [`READS`].
    #[serde(default)]
    reads: bool,
    /// Let go of the store at the end.
    #[serde(default)]
    close: bool,
    /// The directories that bound verify inputs need beside the system's: a TypeScript world verifies with
    /// Node.
    #[serde(default)]
    toolchain: Vec<String>,
}

/// Not a test of its own: the other process, which [`crash_at`] starts with its orders.
#[test]
fn daemon() {
    let Ok(orders) = std::env::var(ORDERS) else { return };
    let orders: Orders = from_value(parse(&orders).unwrap()).unwrap();
    let point = orders.point;
    let options = FeedbackDaemonOptions {
        fence: Some(orders.fence),
        skew_ms: orders.skew_ms,
        is_bound: orders.bound,
        toolchain: orders.toolchain,
        at: Some(Rc::new(move |reached: &str| {
            if point.as_deref() == Some(reached) {
                die();
            }
        })),
        ..FeedbackDaemonOptions::default()
    };
    let world = FeedbackWorldFacts::read(&orders.root);
    local(async move {
        let daemon = FeedbackDaemon::open(&world, options).await;
        for _ in 0..orders.cycles {
            daemon.cycle().await;
        }
        if orders.reads {
            println!("\n{READS} {}", stringify(&reads(&world, &daemon).await));
        }
        if orders.close {
            daemon.close().await;
        }
    });
    // The harness goes on writing on the line it is on.
    println!("\n{DONE} null");
}

/// Everything the pipeline keeps, through the stores and models that read it, as
/// rust/conformance/feedback-takeover/daemon.mjs gives it: the two are compared.
async fn reads(world: &FeedbackWorldFacts, daemon: &FeedbackDaemon) -> Json {
    let source = world.repository_id;
    let orchestrator = &daemon.app.orchestrator;
    let stores = orchestrator.stores();
    let entries = daemon.journal.events(source, IntakeQuery::default()).await.unwrap();
    let store = ProtectedIntakePayloadStore::new(&world.store_dir());
    let mut payloads = Vec::new();
    // Orrery's own comments are noted without what they say.
    for entry in entries.iter().filter(|entry| entry.event.payload_ref.is_some()) {
        payloads.push(store.get(&entry.event).await.unwrap());
    }
    let batches = daemon.batches().await;
    let mut intents = Vec::new();
    for batch in &batches {
        intents.push(daemon.lanes.get_intent(&batch.batch_id).await.unwrap());
    }
    let runs = daemon.runs().await;
    let (mut states, mut logs, mut inputs) = (Vec::new(), Vec::new(), Vec::new());
    for run in &runs {
        states.push(orchestrator.get_state(&run.id).await.unwrap());
        logs.push(stores.events.read(&run.id).await.unwrap());
        inputs.push(stores.execution.get_inputs(&run.id).await.unwrap());
    }
    let mut generations = Vec::new();
    for id in generation_ids(&world.store_dir()) {
        let holds = stores.execution.get_generation(&id).await.unwrap();
        generations.push(json!({ "id": id, "holds": holds }));
    }
    let mut artifacts = Vec::new();
    for artifact in stores.artifacts.list(ArtifactQuery::default()).await.unwrap() {
        let content = stores.artifacts.content(&artifact.id).await.unwrap();
        artifacts.push(json!({ "artifact": to_value(&artifact), "content": content }));
    }
    let effects = daemon.outbox.list(&daemon.outbox_id).await.unwrap();
    let effects = effects.iter().map(|effect| {
        without_null(json!({
            "intent": to_value(&effect.intent),
            "state": effect.state.as_str(),
            "outcome": to_value(&effect.outcome),
            "uncertain": to_value(&effect.uncertain),
            "seq": effect.seq,
        }))
    });
    let state = daemon.journal.state(source).await.unwrap();
    let fence = state
        .fence
        .map(|fence| json!({ "token": fence.token, "holder": fence.holder }));
    let baseline = daemon.journal.baseline(source, BINDING_ID).await.unwrap();
    let baseline = baseline.map(|view| {
        let mut baseline = to_value(&view.baseline);
        baseline["adopted"] = to_value(&view.adopted);
        baseline
    });
    let model = TriggersModel::new(daemon.reads.source(), None);
    let mut asked = TriggersGetParams::new(BINDING_ID.to_owned());
    let trigger = model.get(&asked).await.unwrap().trigger;
    asked.lane_states = Some(vec![FeedbackLaneState::Publishing]);
    let publishing = model.get(&asked).await.unwrap().trigger.lane_views;
    without_null(json!({
        "binding": to_value(&daemon.binding().await),
        "checkpoint": to_value(&daemon.journal.checkpoint(source).await.unwrap()),
        "baseline": baseline,
        "journal": without_null(json!({
            "observations": state.observations,
            "generation": state.generation,
            "nextSeq": state.next_seq,
            "cursors": to_value(&state.cursors),
            "fence": fence,
        })),
        "events": entries
            .iter()
            .map(|entry| json!({ "seq": entry.seq, "event": to_value(&entry.event) }))
            .collect::<Vec<_>>(),
        "payloads": to_value(&payloads),
        "lane": to_value(&daemon.lanes.get(&daemon.key()).await.unwrap()),
        "lanes": to_value(&daemon.lanes.list().await.unwrap()),
        "batches": to_value(&batches),
        "intents": to_value(&intents),
        "effects": effects.collect::<Vec<_>>(),
        "runs": to_value(&runs),
        "states": to_value(&states),
        "logs": to_value(&logs),
        "inputs": to_value(&inputs),
        "generations": generations,
        "artifacts": artifacts,
        "trigger": to_value(&trigger),
        "publishing": to_value(&publishing),
        "changes": to_value(&*daemon.changes.borrow()),
        "failedExecutions": to_value(&*daemon.failed_executions.borrow()),
    }))
}

/// The snapshots of the protected store, by the names of their files.
fn generation_ids(store_dir: &str) -> Vec<String> {
    let files = fs::read_dir(Path::new(store_dir).join("private-execution")).unwrap();
    let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<String> = names.filter(|name| name.ends_with(".generation.json")).collect();
    names.sort_unstable();
    let ids = names
        .iter()
        .map(|name| name.trim_end_matches(".generation.json").replace("%3A", ":"));
    ids.collect()
}

/// An object without the fields that JavaScript has `undefined`.
fn without_null(mut value: Json) -> Json {
    if let Json::Object(fields) = &mut value {
        fields.retain(|_, field| !field.is_null());
    }
    value
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crash {
    Killed,
    /// The point was never reached.
    Done,
}

/// Run one daemon process over the world until it dies at `point`, or ends without reaching it. The
/// world's GitHub answers it from this thread, so this waits without holding the thread up.
pub async fn crash_at(world: &FeedbackWorld, point: &str, bound: bool) -> Crash {
    let orders = json!({
        "root": world.root,
        "fence": 2,
        "skewMs": crate::failure_matrix::HOUR,
        "point": point,
        "bound": bound,
        "cycles": 3,
    });
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "child::daemon", "--nocapture", "--test-threads=1"])
        .env(ORDERS, stringify(&orders))
        .env("ORRERY_EXPERIMENTAL", "feedback-triggers")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let ended = timeout(DEADLINE, child)
        .await
        .expect("the daemon process ends")
        .unwrap();
    #[cfg(unix)]
    let killed = std::os::unix::process::ExitStatusExt::signal(&ended.status) == Some(9);
    #[cfg(not(unix))]
    let killed = ended.status.code() == Some(KILLED);
    if killed {
        return Crash::Killed;
    }
    let (out, errors) = (
        String::from_utf8_lossy(&ended.stdout),
        String::from_utf8_lossy(&ended.stderr),
    );
    assert!(
        ended.status.success() && out.contains(DONE),
        "the daemon process failed: {}\n{out}\n{errors}",
        ended.status
    );
    Crash::Done
}
