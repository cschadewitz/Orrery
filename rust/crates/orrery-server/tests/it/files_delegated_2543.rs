//! The files of a step that another daemon ran, asked for at the daemon that handed it over (#2543, incubating
//! flag `remote-files`): two daemons in this process, each with its own principals, guard and audit log, over
//! real HTTP. rust/conformance/compare/scenarios has two processes. From
//! packages/daemon/test/files-delegated-2543.test.ts.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use async_trait::async_trait;
use bytes::Bytes;
use http::{Request, Response};
use http_body_util::{BodyExt as _, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use orrery_auth::principal::PresetName;
use orrery_base::{Json, LocalBoxFuture, OrreryError, Result, json};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::util::hash::{sha256, sha256_bytes};
use orrery_delegation::daemon_session::{DelegationRefusalReason, DelegationTransport};
use orrery_delegation::delegated::{DelegatedWorkspacesOptions, delegated_workspaces};
use orrery_delegation::receipts::{DelegationBinding, DelegationReceipt, DelegationReceiptState, DelegationReceipts};
use orrery_delegation::remote_reach::{ReachOptions, ReadyRemote};
use orrery_delegation::step_runs::{FoundStepRun, StepRun, StepRuns};
use orrery_js::buffer::{from_base64, to_base64};
use orrery_js::json::{from_value, parse_slice, stringify};
use orrery_model::{RemoteDaemonSpec, RunOrigin};
use orrery_protocol::remote_access::{Connection, RemoteResult, RemoteTunnel, TunnelState};
use orrery_protocol::{FILE_PIECE_MAX_BYTES, FILES_STAT_RESULT_SCHEMA, PROTOCOL_VERSION};
use orrery_reads::files::WorkspaceFileOptions;
use orrery_reads::files::snapshots::{SnapshotOptions, Snapshots};
use orrery_run::orchestrator::StartRunOptions;
use orrery_sys::crypto::random_bytes;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::files_workspace_2539::this_machine;
use crate::security_harness::{Extra, Harness, Work, harness_with, issue};
use crate::support::run;

const THERE: &str = "9f1d2a53-6a0e-4d43-9f0e-2f1f6f0c2543";
const SECRET: &str = "tok-2543-value-of-the-parent";
const MIB: usize = FILE_PIECE_MAX_BYTES as usize;

// ---------------------------------------------------------------- the way from one daemon to the other

/// What the parent reaches the worker by.
struct Way {
    remotes: RefCell<Vec<RemoteDaemonSpec>>,
    /// What it is enrolled as.
    enrolled_as: RefCell<(String, String)>,
    /// What it signs in with there.
    token: RefCell<String>,
    /// The worker's port, or a daemon that is not Orrery's own.
    to: RefCell<To>,
    /// How many connections were made.
    dialled: Cell<usize>,
    down: Cell<bool>,
}

#[derive(Clone)]
enum To {
    Port(u16),
    Impostor(Rc<Impostor>),
}

impl Way {
    fn options(self: &Rc<Self>) -> ReachOptions {
        let (remotes, ready) = (self.clone(), self.clone());
        ReachOptions {
            remotes: Rc::new(move || remotes.remotes.borrow().clone()),
            ready: Rc::new(move |_| {
                let (workspace_id, principal_id) = ready.enrolled_as.borrow().clone();
                Ok(ReadyRemote {
                    token: ready.token.borrow().clone(),
                    tunnel: Rc::new(Tunnel(ready.clone())),
                    transport: Rc::new(Tunnel(ready.clone())),
                    workspace_id,
                    principal_id,
                })
            }),
        }
    }
}

struct Tunnel(Rc<Way>);

impl Tunnel {
    fn dial(&self) -> Result<Box<dyn Connection>> {
        let way = &self.0;
        if way.down.get() {
            return Err(OrreryError::plain("connect ECONNREFUSED 192.0.2.7:22"));
        }
        way.dialled.set(way.dialled.get() + 1);
        match way.to.borrow().clone() {
            To::Port(port) => {
                let stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                stream.set_nonblocking(true).unwrap();
                Ok(Box::new(tokio::net::TcpStream::from_std(stream).unwrap()))
            }
            To::Impostor(impostor) => Ok(Box::new(impostor.accept())),
        }
    }
}

#[async_trait(?Send)]
impl RemoteTunnel for Tunnel {
    fn state(&self) -> TunnelState {
        TunnelState::Open
    }
    fn pinned_keys(&self) -> Option<String> {
        None
    }
    async fn open(&self) -> Result<()> {
        match self.0.down.get() {
            true => Err(OrreryError::plain("ssh: 192.0.2.7")),
            false => Ok(()),
        }
    }
    fn connect(&self) -> Result<Box<dyn Connection>> {
        self.dial()
    }
    async fn exec(&self, _: &[String], _: u64) -> Result<RemoteResult> {
        unreachable!("no command is run")
    }
    async fn close(&self) {}
}

#[async_trait(?Send)]
impl DelegationTransport for Tunnel {
    fn connect(&self) -> Result<Box<dyn Connection>> {
        self.dial()
    }
    fn failed(&self) -> Option<DelegationRefusalReason> {
        None
    }
    async fn close(&self) -> Result<()> {
        Ok(())
    }
}

/// What a daemon that is not Orrery's own does with a call.
#[derive(Clone)]
enum Said {
    Result(Json),
    Refuse(Json),
    Never,
    /// The connection breaks with the call on it.
    Drop,
    /// What the worker itself answers.
    AsTheWorker,
}

type Says = Box<dyn Fn(&str, &Json) -> LocalBoxFuture<'static, Said>>;

struct Impostor {
    calls: RefCell<Vec<(String, Json)>>,
    says: Says,
    worker: Rc<Harness>,
    way: Rc<Way>,
}

impl Impostor {
    fn accept(self: &Rc<Self>) -> tokio::io::DuplexStream {
        let (near, far) = tokio::io::duplex(64 * 1024);
        let own = self.clone();
        tokio::task::spawn_local(async move {
            let service = service_fn(move |request: Request<Incoming>| {
                let own = own.clone();
                async move { own.answer(request).await }
            });
            // A call it drops ends the connection with an error.
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(far), service)
                .await;
        });
        near
    }

    async fn answer(&self, request: Request<Incoming>) -> Result<Response<Full<Bytes>>, std::io::Error> {
        let body = request.into_body().collect().await.unwrap().to_bytes();
        let message = parse_slice(&body).unwrap();
        let (method, params) = (message["method"].as_str().unwrap(), &message["params"]);
        self.calls.borrow_mut().push((method.to_owned(), params.clone()));
        let said = match (self.says)(method, params).await {
            Said::AsTheWorker => {
                let token = self.way.token.borrow().clone();
                let answer = self.worker.rpc(&token, method, params.clone()).await;
                match answer.get("error") {
                    Some(error) => Said::Refuse(error.clone()),
                    None => Said::Result(answer["result"].clone()),
                }
            }
            said => said,
        };
        let (ok, name, value) = match said {
            Said::Result(result) => (true, "result", result),
            Said::Refuse(error) => (false, "error", error),
            Said::Never => std::future::pending().await,
            Said::Drop | Said::AsTheWorker => return Err(std::io::ErrorKind::ConnectionAborted.into()),
        };
        let mut answer = json!({ "kind": "response", "id": message["id"], "ok": ok });
        answer[name] = value;
        Ok(Response::new(Full::new(stringify(&answer).into())))
    }

    /// The parameters of every call of `method`.
    fn of(&self, method: &str) -> Vec<Json> {
        let calls = self.calls.borrow();
        let of = calls.iter().filter(|(called, _)| called == method);
        of.map(|(_, params)| params.clone()).collect()
    }

    fn offsets(&self) -> Vec<usize> {
        let read = self.of("files.read").into_iter();
        read.map(|params| params["offset"].as_u64().unwrap() as usize).collect()
    }

    fn methods(&self) -> Vec<String> {
        self.calls.borrow().iter().map(|(method, _)| method.clone()).collect()
    }
}

// ---------------------------------------------------------------- the two daemons

struct Two {
    root: PathBuf,
    parent: Harness,
    worker: Rc<Harness>,
    way: Rc<Way>,
    /// The parent run's one step, and the worker's run it became.
    step_run_id: String,
    remote_run_id: String,
    _dir: TempDir,
    _flags: OnlyFeatures,
}

async fn daemon_in(root: &std::path::Path, who: &str, delegated: DelegatedWorkspacesOptions) -> Harness {
    let named = |path: &str| root.join(who).join(path).into_os_string().into_string().unwrap();
    let workspace_id = match who {
        "worker" => THERE,
        _ => "5a5e7d0e-0f43-4f0a-8c4f-000000002543",
    };
    let identity = from_value(json!({ "workspaceId": workspace_id, "instanceId": THERE })).unwrap();
    harness_with(Extra {
        options: Some(Box::new(move |stores, _, options| {
            options.sources.identity = Some(identity);
            options.operator = Some(orrery_server::OperatorSources::new(stores.events.clone()));
        })),
        work: Work {
            cwd: Some(named("ws")),
            hosts: vec![Rc::new(this_machine())],
            provider: None,
            files: Some(WorkspaceFileOptions {
                refuse: vec![named("ws/orrery.config.yaml")],
                named: None,
                copies: Rc::new(Snapshots::new(named("copies"), SnapshotOptions::default())),
                delegated: Some(delegated_workspaces(delegated)),
            }),
        },
        ..Extra::default()
    })
    .await
}

async fn step_of(h: &Harness, run_id: &str) -> String {
    let state = h.orchestrator.get_state(run_id).await.unwrap();
    let step = state.step_order.iter().find(|id| state.steps[*id].node_id == "gate");
    step.unwrap().clone()
}

impl Two {
    async fn start() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("orrery-delegated-files-")
            .tempdir()
            .unwrap();
        let flags = only_features(&["remote-files"]);
        let root = fs::canonicalize(dir.path()).unwrap();
        for made in ["parent/ws", "worker/ws/src"] {
            fs::create_dir_all(root.join(made)).unwrap();
        }
        let way = Rc::new(Way {
            remotes: RefCell::new(vec![RemoteDaemonSpec {
                name: Some("Build box".to_owned()),
                ..RemoteDaemonSpec::new("192.0.2.7".to_owned(), "build-box".to_owned())
            }]),
            enrolled_as: RefCell::new((THERE.to_owned(), "alice".to_owned())),
            token: RefCell::default(),
            to: RefCell::new(To::Port(0)),
            dialled: Cell::default(),
            down: Cell::default(),
        });
        let delegated = |who: &str, bounds: (Option<u64>, Option<u64>)| DelegatedWorkspacesOptions {
            reach: way.options(),
            receipts_dir: root
                .join(who)
                .join("delegations")
                .into_os_string()
                .into_string()
                .unwrap(),
            stall_ms: bounds.0,
            call_ms: bounds.1,
        };
        let worker = Rc::new(daemon_in(&root, "worker", delegated("worker", (None, None))).await);
        let parent = daemon_in(&root, "parent", delegated("parent", (Some(1_500), Some(400)))).await;
        way.to.replace(To::Port(worker.daemon.port));
        way.token.replace(worker.tokens.alice.clone());
        let two = Two {
            step_run_id: step_of(&parent, &parent.runs.alice).await,
            remote_run_id: worker.runs.alice.clone(),
            root,
            parent,
            worker,
            way,
            _dir: dir,
            _flags: flags,
        };
        two.record(&two.step_run_id, &two.remote_run_id);
        two
    }

    fn at(&self, path: &str) -> PathBuf {
        path.split('/').fold(self.root.clone(), |at, name| at.join(name))
    }

    fn receipts(&self, who: &str) -> String {
        self.at(who).join("delegations").into_os_string().into_string().unwrap()
    }

    /// A file in the worker's workspace.
    fn there(&self, path: &str, content: impl AsRef<[u8]>) {
        fs::write(self.at("worker/ws").join(path), content).unwrap();
    }

    /// The parent's record of the run its step became.
    fn record(&self, step_run_id: &str, remote_run_id: &str) {
        let (workspace_id, principal_id) = self.way.enrolled_as.borrow().clone();
        let step = StepRun {
            parent_run_id: self.parent.runs.alice.clone(),
            step_run_id: step_run_id.to_owned(),
            profile: "build-box".to_owned(),
            remote_run_id: remote_run_id.to_owned(),
            workspace_id,
            principal_id,
        };
        StepRuns::new(self.receipts("parent")).record(&step).unwrap();
    }

    fn r#ref(&self, path: &str) -> Json {
        json!({
            "kind": "workspace", "runId": self.parent.runs.alice, "stepRunId": self.step_run_id, "path": path,
        })
    }

    async fn stat_as(&self, token: &str, r#ref: Json) -> Json {
        self.parent.rpc(token, "files.stat", json!({ "ref": r#ref })).await
    }

    async fn stat(&self, path: &str) -> Json {
        self.stat_as(&self.parent.tokens.alice, self.r#ref(path)).await
    }

    async fn file(&self, path: &str) -> Json {
        let answer = self.stat(path).await;
        assert_eq!(answer.get("error"), None, "{answer}");
        let answer = FILES_STAT_RESULT_SCHEMA.parse(&answer["result"]).unwrap();
        assert_eq!(answer.get("omitted"), None, "{answer}");
        answer["file"].clone()
    }

    async fn download(&self, file: &Json) -> Vec<u8> {
        let size = file["size"].as_u64().unwrap() as usize;
        let mut bytes = Vec::new();
        for offset in (0..size).step_by(MIB) {
            let (named, hash) = (&file["ref"], &file["contentHash"]);
            let params = json!({ "ref": named, "contentHash": hash, "offset": offset, "length": MIB });
            let answer = self.parent.rpc(&self.parent.tokens.alice, "files.read", params).await;
            assert_eq!(answer.get("error"), None, "{answer}");
            bytes.extend(from_base64(answer["result"]["data"].as_str().unwrap()));
        }
        bytes
    }

    /// A daemon that is not Orrery's own takes the worker's place.
    fn impostor(&self, says: impl Fn(&str, &Json) -> LocalBoxFuture<'static, Said> + 'static) -> Rc<Impostor> {
        let impostor = Rc::new(Impostor {
            calls: RefCell::default(),
            says: Box::new(says),
            worker: self.worker.clone(),
            way: self.way.clone(),
        });
        self.way.to.replace(To::Impostor(impostor.clone()));
        impostor
    }

    /// One that answers like the worker, but `method` with `said`.
    fn impostor_for(&self, method: &'static str, said: Said) -> Rc<Impostor> {
        self.impostor(move |called, _| {
            let said = match called {
                "hello" if method != "hello" => Said::Result(hello()),
                called if called == method => said.clone(),
                _ => Said::AsTheWorker,
            };
            Box::pin(async { said })
        })
    }

    /// Passes the calls on to the worker, and lists them.
    fn between(&self) -> Rc<Impostor> {
        self.impostor_for("none", Said::Never)
    }

    /// An error that says nothing of the other daemon but its name: no address, run or words of its own.
    async fn told(&self, code: &str, parts: &[&str]) {
        let answer = self.stat("a.txt").await;
        let error = &answer["error"];
        assert_eq!(error["code"], code, "{answer}");
        for part in parts {
            assert_says(&error["message"], part);
        }
        let text = stringify(error);
        assert!(
            !text.contains(&self.remote_run_id) && !text.contains("192.0.2.7"),
            "{text}"
        );
        assert_eq!(error.get("details"), None, "{text}");
        if let Ok(kept) = fs::read_dir(self.at("parent/copies")) {
            assert_eq!(kept.count(), 0);
        }
    }
}

#[track_caller]
fn assert_says(said: &Json, part: &str) {
    assert!(said.as_str().unwrap().contains(part), "{said} says {part:?}");
}

fn random(length: usize) -> Vec<u8> {
    let pieces = std::iter::repeat_with(random_bytes::<1024>).flatten();
    pieces.take(length).collect()
}

fn hello() -> Json {
    json!({
        "protocol": PROTOCOL_VERSION,
        "orreryVersion": "0.0.0",
        "capabilities": [],
        "methods": ["hello", "operator.discover", "files.stat", "files.read"],
    })
}

/// What the audit log of `h` has of files.
fn audited(h: &Harness) -> Vec<Json> {
    let mut records = h.audited();
    records.retain(|record| {
        let operation = record["operation"].as_str();
        operation.is_some_and(|operation| operation.starts_with("files."))
    });
    records
}

/// Makes [`SECRET`] a protected value of the run alice has there.
async fn protect(h: &Harness) {
    let run_id = &h.runs.alice;
    let execution = &h.stores.execution;
    let secrets = json!({ "sensitiveNames": [], "secrets": [SECRET] });
    if execution.get_inputs(run_id).await.unwrap().is_some() {
        execution
            .add_sensitivity(run_id, from_value(secrets).unwrap())
            .await
            .unwrap();
        return;
    }
    let mut inputs = secrets;
    inputs["runId"] = json!(run_id);
    inputs["workflowId"] = json!("gated");
    inputs["workflowVersion"] = json!("1");
    inputs["vars"] = json!({});
    execution.put_inputs(from_value(inputs).unwrap()).await.unwrap();
}

fn not_found() -> Json {
    json!({ "code": "FILE_NOT_FOUND", "message": "no such file in this run's workspace" })
}

// ---------------------------------------------------------------- a file of a step another daemon ran

#[test]
fn arrives_whole_through_the_daemon_that_handed_the_step_over_and_both_write_it_in_their_audit_log() {
    run(async {
        let two = Two::start().await;
        let png = [&b"\x89PNG\r\n\x1a\n"[..], &random(2 * MIB + 5)].concat();
        two.there("shot.png", &png);
        let file = two.file("shot.png").await;
        assert_eq!(
            file,
            json!({
                "ref": two.r#ref("shot.png"),
                "name": "shot.png",
                "mediaType": "image/png",
                "size": png.len(),
                "contentHash": sha256_bytes(&png),
            })
        );
        let connections = two.way.dialled.get();
        assert_eq!(sha256_bytes(&two.download(&file).await), sha256_bytes(&png));
        // The pieces are read from the parent's own copy.
        assert_eq!(two.way.dialled.get(), connections);

        // One entry for one version in each, as for any workspace file.
        let [here] = &audited(&two.parent)[..] else {
            panic!("one entry here: {:#?}", audited(&two.parent));
        };
        let [there] = &audited(&two.worker)[..] else {
            panic!("one entry there: {:#?}", audited(&two.worker));
        };
        for record in [here, there] {
            assert_eq!(record["operation"], "files.stat");
            assert_eq!(record["outcome"], "succeeded");
            assert_eq!(record["actor"]["principal"], "alice");
        }
        assert_eq!(here["reason"], "read on remote Build box");
        assert_eq!(
            here["target"],
            json!({
                "runId": two.parent.runs.alice, "stepRunId": two.step_run_id, "path": "shot.png",
                "contentHash": sha256_bytes(&png),
            })
        );
        assert_eq!(
            there["target"],
            json!({ "runId": two.remote_run_id, "path": "shot.png", "contentHash": sha256_bytes(&png) })
        );
    });
}

#[test]
fn is_seen_as_it_is_now_and_copied_again_only_when_it_changed() {
    run(async {
        let two = Two::start().await;
        let between = two.between();
        two.there("src/main.ts", "one\n");
        for _ in 0..2 {
            assert_eq!(two.file("src/main.ts").await["contentHash"], sha256("one\n"));
            assert_eq!(between.offsets(), [0]);
        }
        two.there("src/main.ts", "two\n");
        let file = two.file("src/main.ts").await;
        assert_eq!(two.download(&file).await, b"two\n");
    });
}

#[test]
fn is_looked_for_in_the_run_its_own_attempt_followed_and_a_step_that_ran_here_in_its_own_workspace() {
    run(async {
        let two = Two::start().await;
        // The step was tried again, and the second attempt became another run there.
        let step = json!({ "stepRunId": "step_second", "nodeId": "gate", "nodeType": "gate", "attempt": 2 });
        let parents = &two.parent.runs.alice;
        two.parent.append("step.scheduled", parents, step).await;
        let other = json!({ "workflowId": "gated" });
        let other = two.worker.rpc(&two.worker.tokens.alice, "runs.start", other).await;
        let other = other["result"]["runId"].as_str().unwrap().to_owned();
        two.record("step_second", &other);
        two.there("a.txt", "there");
        fs::write(two.at("parent/ws/a.txt"), "here").unwrap();
        let of_step = async |id: Option<&str>| {
            let mut named = two.r#ref("a.txt");
            match id {
                Some(id) => named["stepRunId"] = json!(id),
                None => drop(named.as_object_mut().unwrap().remove("stepRunId")),
            }
            two.stat_as(&two.parent.tokens.alice, named).await["result"]["file"]["contentHash"].clone()
        };
        for id in [&two.step_run_id, "step_second"] {
            assert_eq!(of_step(Some(id)).await, sha256("there"));
        }
        let asked: Vec<Json> = audited(&two.worker)
            .iter()
            .map(|record| record["target"]["runId"].clone())
            .collect();
        assert_eq!(asked, [json!(two.remote_run_id), json!(other)]);
        // The run's own workspace, and a step nobody handed over.
        assert_eq!(of_step(None).await, sha256("here"));
        let state = two.parent.orchestrator.get_state(parents).await.unwrap();
        let local = state.step_order.iter().find(|id| **id != two.step_run_id).unwrap();
        assert_eq!(of_step(Some(local)).await, sha256("here"));
    });
}

#[test]
fn is_told_to_be_the_version_a_caller_has_with_the_remote_in_the_audit_log_as_for_one_that_is_sent() {
    run(async {
        let two = Two::start().await;
        two.there("a.txt", "there");
        let file = two.file("a.txt").await;
        let params = json!({ "ref": file["ref"], "knownHash": file["contentHash"] });
        let again = two.parent.rpc(&two.parent.tokens.alice, "files.stat", params).await;
        let unchanged = json!({ "unchanged": true, "contentHash": file["contentHash"] });
        assert_eq!(again["result"], unchanged, "{again}");
        let records = audited(&two.parent);
        let last = records.last().unwrap();
        assert_eq!(last["outcome"], "succeeded");
        assert_eq!(last["reason"], "read on remote Build box");
    });
}

#[test]
fn is_not_on_a_list_which_says_so_and_takes_no_path_of_that_daemon_for_one_of_this() {
    run(async {
        let two = Two::start().await;
        let (run_id, there) = (&two.parent.runs.alice, &two.step_run_id);
        let state = two.parent.orchestrator.get_state(run_id).await.unwrap();
        let local = state.step_order.iter().find(|id| *id != there).unwrap();
        // Both daemons work in a folder with the same files, and one of them names a folder this one has too.
        for name in ["ws/by-there.txt", "ws/by-here.txt", "other/secret.txt"] {
            let path = two.at("parent").join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, name).unwrap();
        }
        let same = two.at("parent/ws/by-there.txt");
        let same = same.to_str().unwrap();
        for (step, cwd, paths) in [
            (there, "parent/other", vec!["by-there.txt", same, "secret.txt"]),
            (local, "parent/ws", vec!["by-here.txt"]),
        ] {
            let opened = json!({
                "stepRunId": step, "sessionId": format!("s-{step}"), "agentId": "a", "hostId": "local",
                "cwd": two.at(cwd),
            });
            two.parent.append("agent.session.opened", run_id, opened).await;
            let update = json!({
                "kind": "tool_call", "toolCallId": "c", "toolKind": "edit", "status": "completed",
                "locations": paths,
            });
            let update = json!({ "stepRunId": step, "sessionId": format!("s-{step}"), "update": update });
            two.parent.append("agent.update", run_id, update).await;
        }
        let list = async |step: Option<&String>| {
            let mut params = json!({ "runId": run_id });
            if let Some(step) = step {
                params["stepRunId"] = json!(step);
            }
            let answer = two.parent.rpc(&two.parent.tokens.alice, "files.list", params).await;
            assert_eq!(answer.get("error"), None, "{answer}");
            answer["result"].clone()
        };
        let says = |page: &Json| {
            let why = "Files of a step that another daemon ran are not listed";
            page["incomplete"].as_str().is_some_and(|said| said.contains(why))
        };
        let all = list(None).await;
        let entries = all["entries"].as_array().unwrap();
        let told: Vec<_> = entries
            .iter()
            .map(|entry| (&entry["name"], &entry["stepRunId"]))
            .collect();
        assert_eq!(told, [(&json!("by-here.txt"), &json!(local))]);
        assert!(says(&all), "{all}");
        let delegated = list(Some(there)).await;
        assert!(
            delegated["entries"].as_array().unwrap().is_empty() && says(&delegated),
            "{delegated}"
        );
        let own = list(Some(local)).await;
        assert!(own["entries"].as_array().unwrap().len() == 1 && !says(&own), "{own}");
        assert_eq!(two.way.dialled.get(), 0);
    });
}

#[test]
fn tells_a_caller_who_may_not_see_the_run_nothing_and_asks_the_other_daemon_nothing() {
    run(async {
        let two = Two::start().await;
        two.there("a.txt", "there");
        let bob = &two.parent.tokens.bob;
        let hidden = two.stat_as(bob, two.r#ref("a.txt")).await;
        let mut nowhere = two.r#ref("a.txt");
        nowhere["runId"] = json!("run_00000000-0000-0000-0000-000000000000");
        let missing = two.stat_as(bob, nowhere).await;
        assert_eq!(hidden["ok"], false);
        assert_eq!(hidden["error"], missing["error"]);
        assert_eq!(hidden["error"], not_found());
        let params = json!({ "ref": two.r#ref("a.txt"), "contentHash": sha256("there"), "offset": 0, "length": 5 });
        let read = two.parent.rpc(bob, "files.read", params).await;
        assert_eq!(read["error"], hidden["error"]);
        assert_eq!(two.way.dialled.get(), 0);
        assert_eq!(audited(&two.worker), [json!(null); 0]);
    });
}

#[test]
fn gives_one_answer_for_every_path_the_other_daemon_does_not_serve() {
    run(async {
        let two = Two::start().await;
        two.there("orrery.config.yaml", "SECRET");
        let paths = [
            "none.txt",
            "../outside.txt",
            "/etc/hostname",
            "orrery.config.yaml",
            "src",
        ];
        for path in paths {
            assert_eq!(two.stat(path).await["error"], not_found(), "{path}");
        }
        let reasons = |h: &Harness| -> Vec<Json> {
            let records = audited(h);
            assert!(
                records.iter().all(|record| record["outcome"] == "denied"),
                "{records:#?}"
            );
            records.iter().map(|record| record["reason"].clone()).collect()
        };
        assert_eq!(reasons(&two.parent), ["remote"; 5]);
        assert_eq!(
            reasons(&two.worker),
            ["missing", "outside", "outside", "protected", "not-a-file"]
        );
    });
}

#[test]
fn is_searched_for_what_the_parents_run_protects_which_the_other_daemon_does_not_know() {
    run(async {
        let two = Two::start().await;
        protect(&two.parent).await;
        two.there("notes.txt", format!("before {SECRET} after"));
        two.there("blob.bin", [&random(64)[..], SECRET.as_bytes()].concat());
        let file = two.file("notes.txt").await;
        assert_eq!(file["redacted"], true);
        assert_eq!(two.download(&file).await, b"before [REDACTED] after");
        let blob = two.stat("blob.bin").await;
        assert_eq!(blob["result"]["omitted"]["reason"], "protected");
        let said = stringify(&json!([blob, two.parent.audited()]));
        assert!(!said.contains(SECRET), "{said}");
    });
}

#[test]
fn says_that_values_were_taken_out_when_the_other_daemon_took_them_out_and_why_it_sends_none() {
    run(async {
        let two = Two::start().await;
        protect(&two.worker).await;
        two.there("notes.txt", format!("before {SECRET} after"));
        two.there("blob.bin", [&random(64)[..], SECRET.as_bytes()].concat());
        let file = two.file("notes.txt").await;
        assert_eq!(file["redacted"], true);
        assert_eq!(two.download(&file).await, b"before [REDACTED] after");
        let blob = two.stat("blob.bin").await;
        let omitted = &blob["result"]["omitted"];
        assert_eq!(omitted["reason"], "protected");
        assert_says(&omitted["detail"], "on the daemon that ran this step");
        fs::remove_dir_all(two.at("worker/ws")).unwrap();
        assert_eq!(two.stat("notes.txt").await["result"]["omitted"]["reason"], "gone");
    });
}

#[test]
fn stops_at_the_next_piece_when_the_callers_credential_is_revoked_here() {
    run(async {
        let two = Two::start().await;
        two.there("a.txt", "there");
        let issued = issue(&two.parent.credentials, "alice", PresetName::Client).await;
        let hash = two.file("a.txt").await["contentHash"].clone();
        let piece = async || {
            let params = json!({ "ref": two.r#ref("a.txt"), "contentHash": hash, "offset": 0, "length": 2 });
            two.parent.rpc(&issued.token, "files.read", params).await
        };
        assert_eq!(piece().await.get("error"), None);
        two.parent.credentials.revoke(&issued.credential.id).await.unwrap();
        assert_eq!(piece().await["error"]["code"], "AUTH_INVALID");
    });
}

#[test]
fn is_not_given_in_part_when_this_daemons_own_credential_is_revoked_there_while_it_is_copied() {
    run(async {
        let two = Two::start().await;
        two.there("big.bin", random(3 * MIB));
        let issued = issue(&two.worker.credentials, "alice", PresetName::Client).await;
        two.way.token.replace(issued.token);
        let (credentials, id) = (two.worker.credentials.clone(), issued.credential.id);
        let revoked = Rc::new(Cell::new(0));
        let times = revoked.clone();
        let between = two.impostor(move |method, params| {
            let revokes = method == "files.read" && params["offset"] == json!(MIB);
            let (credentials, id, times) = (credentials.clone(), id.clone(), times.clone());
            let greeting = method == "hello";
            Box::pin(async move {
                if greeting {
                    return Said::Result(hello());
                }
                if revokes {
                    times.set(times.get() + 1);
                    credentials.revoke(&id).await.unwrap();
                }
                Said::AsTheWorker
            })
        });
        let answer = two.stat("big.bin").await;
        assert_eq!(revoked.get(), 1);
        assert_eq!(between.offsets(), [0, MIB]);
        assert_eq!(
            (&answer["ok"], &answer["error"]["code"]),
            (&json!(false), &json!("NOT_SUPPORTED"))
        );
        assert_says(
            &answer["error"]["message"],
            "its enrollment, its credential or its SSH login there is not valid any more",
        );
    });
}

#[test]
fn goes_on_after_a_dropped_connection_where_the_copy_stopped() {
    run(async {
        let two = Two::start().await;
        let body = random(3 * MIB);
        two.there("big.bin", &body);
        let drops = Cell::new(true);
        let between = two.impostor(move |method, params| {
            let said = match method {
                "hello" => Said::Result(hello()),
                "files.read" if params["offset"] == json!(2 * MIB) && drops.take() => Said::Drop,
                _ => Said::AsTheWorker,
            };
            Box::pin(async { said })
        });
        assert_eq!(two.file("big.bin").await["contentHash"], sha256_bytes(&body));
        assert_eq!(between.offsets(), [0, MIB, 2 * MIB, 2 * MIB, 2 * MIB + MIB / 2]);
        // The second connection was proven to be to the same daemon before it carried a piece.
        let mut methods = between.methods();
        methods.retain(|method| method != "files.read");
        let proof = ["hello", "operator.discover"];
        assert_eq!(methods, [&proof[..], &["files.stat"], &proof].concat());
    });
}

#[test]
fn takes_nothing_of_a_daemon_in_its_place_when_the_connection_is_lost() {
    run(async {
        let two = Two::start().await;
        two.there("big.bin", random(3 * MIB));
        let discovery = two.worker.rpc(&two.worker.tokens.alice, "operator.discover", json!({}));
        let discovery = discovery.await["result"].clone();
        for (at, offset) in [("files.stat", None), ("files.read", Some(MIB))] {
            for other in ["workspace", "principal"] {
                // The same route and a daemon that takes the same credential: only what it proves itself to be
                // differs.
                let mut theirs = discovery.clone();
                match other {
                    "workspace" => {
                        theirs["target"]["workspaceId"] = json!("11111111-1111-4111-8111-111111111111");
                    }
                    _ => theirs["principalId"] = json!("someone-else"),
                }
                let after = two.impostor_for("operator.discover", Said::Result(theirs));
                let way = two.way.clone();
                let replacement = after.clone();
                let before = two.impostor(move |method, params| {
                    let lost = method == at && offset.is_none_or(|offset| params["offset"] == json!(offset));
                    let said = match method {
                        "hello" => Said::Result(hello()),
                        _ if lost => {
                            way.to.replace(To::Impostor(replacement.clone()));
                            Said::Drop
                        }
                        _ => Said::AsTheWorker,
                    };
                    Box::pin(async { said })
                });
                let answer = two.stat("big.bin").await;
                let said = (&answer["ok"], &answer["error"]["code"]);
                assert_eq!(said, (&json!(false), &json!("NOT_SUPPORTED")), "{at} {other}");
                assert_says(
                    &answer["error"]["message"],
                    "another workspace or principal on Build box",
                );
                let reads: &[usize] = if offset.is_some() { &[0, MIB] } else { &[] };
                assert_eq!(before.offsets(), reads);
                assert_eq!(after.methods(), ["hello", "operator.discover"]);
                assert_eq!(fs::read_dir(two.at("parent/copies")).unwrap().count(), 0);
            }
        }
    });
}

// ---------------------------------------------------------------- what the parent says when it cannot get the file

#[test]
fn names_a_daemon_that_has_no_files_methods_and_what_to_do() {
    run(async {
        let two = Two::start().await;
        let mut old = hello();
        old["methods"] = json!(["hello"]);
        let impostor = two.impostor_for("hello", Said::Result(old));
        let parts = ["Build box does not send files", "Update it", "`remote-files`"];
        two.told("NOT_SUPPORTED", &parts).await;
        assert_eq!(impostor.methods(), ["hello"]);
    });
}

#[test]
fn names_what_is_wrong_when_the_other_daemon_refuses_and_none_of_its_own_words() {
    run(async {
        let two = Two::start().await;
        let again = ["may not read files there", "orrery remote enroll build-box --issue"];
        for (code, parts) in [
            ("AUTH_FORBIDDEN", again),
            ("PROTOCOL_MESSAGE", ["Build box does not send files", "`remote-files`"]),
            ("AUTH_INVALID", ["Build box", "orrery remote enroll build-box"]),
            (
                "NOT_SUPPORTED",
                ["Build box cannot read the files this step worked on.", ""],
            ),
        ] {
            let message = format!("{} on 192.0.2.7", two.remote_run_id);
            let refused = json!({ "code": code, "message": message, "details": { "host": "192.0.2.7" } });
            two.impostor_for("files.stat", Said::Refuse(refused));
            two.told("NOT_SUPPORTED", &parts).await;
        }
    });
}

#[test]
fn names_one_that_cannot_be_reached_and_one_that_stops_answering_within_the_bound() {
    run(async {
        let two = Two::start().await;
        two.way.down.set(true);
        two.told("AGENT_TRANSPORT", &["Build box did not answer"]).await;
        two.way.down.set(false);
        // One whose connection ends at once is not tried again and again.
        let gone = two.impostor_for("hello", Said::Drop);
        two.told("AGENT_TRANSPORT", &["Build box did not answer"]).await;
        assert_eq!(gone.methods(), ["hello"]);
        two.impostor_for("files.stat", Said::Never);
        let began = Instant::now();
        two.told("AGENT_TRANSPORT", &["Build box did not answer"]).await;
        assert!(began.elapsed().as_secs() < 10);
    });
}

#[test]
fn shows_nothing_of_a_file_that_is_not_the_one_described() {
    run(async {
        let two = Two::start().await;
        let hash = sha256("right");
        let file = json!({
            "ref": { "kind": "workspace", "runId": two.remote_run_id, "path": "a.txt" }, "name": "a.txt",
            "mediaType": "text/plain", "size": 5, "contentHash": hash,
        });
        let piece = json!({ "contentHash": hash, "offset": 0, "size": 5, "data": to_base64(b"wrong") });
        two.impostor(move |method, _| {
            let said = match method {
                "hello" => Said::Result(hello()),
                "files.stat" => Said::Result(json!({ "file": file })),
                "files.read" => Said::Result(piece.clone()),
                _ => Said::AsTheWorker,
            };
            Box::pin(async { said })
        });
        let parts = ["Build box sent something else than the file it described"];
        two.told("AGENT_PROTOCOL", &parts).await;
    });
}

#[test]
fn shows_nothing_when_another_file_is_described_than_the_one_asked_for() {
    run(async {
        let two = Two::start().await;
        let file = json!({
            "ref": { "kind": "workspace", "runId": two.remote_run_id, "path": "b.txt" }, "name": "b.txt",
            "mediaType": "text/plain", "size": 5, "contentHash": sha256("right"),
        });
        let impostor = two.impostor_for("files.stat", Said::Result(json!({ "file": file })));
        let parts = ["Build box sent something else than the file it described"];
        two.told("AGENT_PROTOCOL", &parts).await;
        assert_eq!(impostor.methods(), ["hello", "operator.discover", "files.stat"]);
    });
}

#[test]
fn asks_nothing_of_a_daemon_that_is_not_the_one_that_ran_the_step() {
    run(async {
        let two = Two::start().await;
        let discovery = two.worker.rpc(&two.worker.tokens.alice, "operator.discover", json!({}));
        let mut discovery = discovery.await["result"].clone();
        discovery["principalId"] = json!("someone-else");
        let impostor = two.impostor_for("operator.discover", Said::Result(discovery));
        let other = ["another workspace or principal on Build box"];
        two.told("NOT_SUPPORTED", &other).await;
        assert_eq!(impostor.methods(), ["hello", "operator.discover"]);
        two.way.enrolled_as.borrow_mut().0 = "11111111-1111-4111-8111-111111111111".to_owned();
        let dialled = two.way.dialled.get();
        two.told("NOT_SUPPORTED", &other).await;
        assert_eq!(two.way.dialled.get(), dialled);
        two.way.remotes.take();
        let gone = ["build-box, which ran this step, is not in this daemon's configuration any more"];
        two.told("NOT_SUPPORTED", &gone).await;
    });
}

#[test]
fn says_when_the_daemon_it_handed_the_step_to_handed_work_on_itself() {
    run(async {
        let mut two = Two::start().await;
        // The worker's run came from the parent, and one of its steps became a run somewhere else.
        let worker = two.worker.clone();
        let origin = RunOrigin {
            step_run_id: Some(two.step_run_id.clone()),
            ..RunOrigin::new(THERE.to_owned(), two.parent.runs.alice.clone())
        };
        let started = StartRunOptions {
            workflow_id: Some("gated".to_owned()),
            origin: Some(origin),
            ..StartRunOptions::default()
        };
        let handed = worker.orchestrator.start_run(started, None).await.unwrap();
        worker.orchestrator.run(&handed).await.unwrap();
        worker.ownership.record(&handed, "alice").unwrap();
        two.remote_run_id = handed.clone();
        // An attempt's record is written once, so this test's run takes the place of the first one's file.
        fs::remove_dir_all(Path::new(&two.receipts("parent")).join("steps")).unwrap();
        two.record(&two.step_run_id, &handed);
        two.there("here.txt", "on the worker");
        assert_eq!(two.stat("a.txt").await["error"]["code"], "FILE_NOT_FOUND");
        let onward = StepRun {
            parent_run_id: handed.clone(),
            step_run_id: step_of(&worker, &handed).await,
            profile: "third".to_owned(),
            remote_run_id: "run_third".to_owned(),
            workspace_id: THERE.to_owned(),
            principal_id: "alice".to_owned(),
        };
        StepRuns::new(two.receipts("worker")).record(&onward).unwrap();
        let parts = [
            "Build box handed work of this step on to another daemon",
            "Open the run on Build box",
        ];
        two.told("NOT_SUPPORTED", &parts).await;
        // What is in its own workspace it still sends.
        assert_eq!(two.file("here.txt").await["contentHash"], sha256("on the worker"));
    });
}

// ---------------------------------------------------------------- which run an attempt followed

fn receipt() -> DelegationReceipt {
    let binding = DelegationBinding {
        workspace_id: THERE.to_owned(),
        principal_id: "alice".to_owned(),
        credential_id: "c".to_owned(),
        workflow_id: "w".to_owned(),
        config_generation: "g".to_owned(),
        enrollment: "e".to_owned(),
        target: "t".to_owned(),
    };
    let [profile, parent, delegation, key] = ["build-box", "run_a", "step_1", "k"].map(str::to_owned);
    let state = DelegationReceiptState::Admitted;
    DelegationReceipt {
        remote_run_id: Some("run_there".to_owned()),
        ..DelegationReceipt::new(0, profile, binding, parent, delegation, 0, key, state, String::new())
    }
}

fn step_there(step_run_id: &str) -> StepRun {
    StepRun {
        parent_run_id: "run_a".to_owned(),
        step_run_id: step_run_id.to_owned(),
        profile: "build-box".to_owned(),
        remote_run_id: "run_there".to_owned(),
        workspace_id: THERE.to_owned(),
        principal_id: "alice".to_owned(),
    }
}

#[test]
fn is_read_from_the_receipt_for_an_attempt_from_before_there_were_records_when_that_names_one_run_only() {
    let dir = TempDir::new().unwrap();
    let old = dir.path().join("delegations").into_os_string().into_string().unwrap();
    let steps = StepRuns::new(&old);
    let receipts = DelegationReceipts::new(&old);
    assert_eq!(steps.find("run_a", "step_1", "step_1").unwrap(), None);
    let first = receipts.create(receipt()).unwrap();
    assert_eq!(
        steps.find("run_a", "step_2", "step_1").unwrap(),
        Some(FoundStepRun::Known(step_there("step_2")))
    );
    let again = DelegationReceipt {
        generation: 1,
        remote_run_id: Some("run_there_again".to_owned()),
        ..first
    };
    receipts.write(again).unwrap();
    assert_eq!(
        steps.find("run_a", "step_1", "step_1").unwrap(),
        Some(FoundStepRun::Unknown)
    );
    steps.record(&step_there("step_1")).unwrap();
    assert_eq!(
        steps.find("run_a", "step_1", "step_1").unwrap(),
        Some(FoundStepRun::Known(step_there("step_1")))
    );
}

fn names(folder: &std::path::Path) -> Vec<String> {
    let entries = fs::read_dir(folder).unwrap();
    let names = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<String> = names.collect();
    names.sort_unstable();
    names
}

#[test]
fn is_kept_beside_the_receipts_where_nothing_that_counts_them_looks_whatever_a_crash_left_there() {
    run(async {
        let two = Two::start().await;
        let folder = two.at("parent/delegations/steps");
        let name = names(&folder).remove(0);
        let leftover = folder.join(format!("{name}.0.tmp"));
        fs::write(&leftover, "half a rec").unwrap();
        fs::remove_file(folder.join(&name)).unwrap();
        two.record(&two.step_run_id, "run_later");
        let steps = StepRuns::new(two.receipts("parent"));
        let found = steps.find(&two.parent.runs.alice, &two.step_run_id, &two.step_run_id);
        let Some(FoundStepRun::Known(found)) = found.unwrap() else {
            panic!("the step is known");
        };
        assert_eq!(found.remote_run_id, "run_later");
        assert_eq!(names(&folder), [name.clone(), format!("{name}.0.tmp")]);
        assert_eq!(fs::read_to_string(&leftover).unwrap(), "half a rec");
        let open = DelegationReceipts::new(two.receipts("parent")).open().unwrap();
        assert_eq!((open.receipts.len(), open.unreadable), (0, 0));
    });
}

#[test]
fn is_written_once_the_same_again_changes_nothing_and_nothing_else_takes_its_place() {
    let dir = TempDir::new().unwrap();
    let steps = StepRuns::new(dir.path().join("delegations").into_os_string().into_string().unwrap());
    let step = step_there("step_1");
    steps.record(&step).unwrap();
    let folder = dir.path().join("delegations/steps");
    let file = folder.join(names(&folder).remove(0));
    let was = fs::read_to_string(&file).unwrap();
    let node = || std::os::unix::fs::MetadataExt::ino(&fs::metadata(&file).unwrap());
    let first = node();
    steps.record(&step).unwrap();
    let other = |change: fn(&mut StepRun)| {
        let mut step = step.clone();
        change(&mut step);
        step
    };
    for other in [
        other(|step| step.remote_run_id = "run_later".to_owned()),
        other(|step| step.profile = "another".to_owned()),
        other(|step| step.principal_id = "bob".to_owned()),
    ] {
        let error = steps.record(&other).unwrap_err();
        assert!(error.message().contains("on record with another remote run"), "{error}");
    }
    assert_eq!((fs::read_to_string(&file).unwrap(), node()), (was, first));
    assert_eq!(names(&folder).len(), 1);
}

#[test]
fn is_an_error_of_this_daemons_when_the_record_cannot_be_read_not_a_missing_file() {
    run(async {
        let two = Two::start().await;
        let folder = two.at("parent/delegations/steps");
        fs::write(folder.join(&names(&folder)[0]), "{").unwrap();
        assert_eq!(
            two.stat("a.txt").await["error"],
            json!({ "code": "INTERNAL", "message": "the workspace could not be read" })
        );
        assert_eq!(two.way.dialled.get(), 0);
    });
}
