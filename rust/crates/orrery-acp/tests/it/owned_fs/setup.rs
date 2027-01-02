//! A workspace, an agent that sends `fs/*` requests in it, and what stands round the two: the policy,
//! the person who is asked, the host's files and the record of each operation.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_acp::open_acp_session;
use orrery_base::{OrreryError, Result, node_path};
use orrery_contracts::acp::RequestPermissionRequest;
use orrery_contracts::agents::model::{AgentSpec, LocalHost as LocalSpec, SshHost as SshSpec};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, BoundFs, BoundReadOptions, ExecOptions, ExecResult, FsAuthorizationRecord, FsIoMode,
    FsOperationOutcome, FsOutcomeRecorder, HostFileSystem, HostSpec, OpenSessionOptions, OwnedFsBinding,
    PermissionRuleRecord, PromptOptions, ReadBytesOptions, RecordFsOperation, SpawnAgentOptions, WriteBytesSource,
};
use orrery_hosts::LocalFileSystem;
use orrery_sys::fs::{LinkKind, sync};
use orrery_testkit::TempWorkspace;
use orrery_testkit::agents::{Script, ScriptedHost};
use serde_json::{Value, json};

use crate::common::agent;

pub const SOURCE: &str = "export {};\n";

pub fn workspace() -> TempWorkspace {
    let dir = TempWorkspace::new();
    dir.write("src/a.ts", SOURCE);
    dir
}

/// `path` in `dir`, as an agent on this system writes it. On Windows the directory's real path starts
/// with `\\?\`, which nobody writes.
pub fn at(dir: &TempWorkspace, path: &str) -> String {
    let dir = dir.path().to_str().expect("a path in UTF-8");
    node_path::join(&[dir.trim_start_matches(r"\\?\"), path])
}

pub fn root(dir: &TempWorkspace) -> String {
    at(dir, "")
}

pub fn link(target: &str, path: &str) {
    sync::symlink(target, path, LinkKind::Auto).expect("a link");
}

#[track_caller]
pub fn absent(path: &str) {
    assert!(!std::fs::exists(path).expect("an answer"), "{path} is there");
}

pub fn write(path: &str, content: &str) -> Value {
    json!(["fs/write_text_file", { "sessionId": "s1", "path": path, "content": content }])
}

pub fn read(path: &str) -> Value {
    json!(["fs/read_text_file", { "sessionId": "s1", "path": path }])
}

/// The agent's own ask, before it does something itself.
pub fn ask(kind: &str, title: &str, paths: &[&str]) -> Value {
    let locations: Vec<_> = paths.iter().map(|path| json!({ "path": path })).collect();
    json!(["session/request_permission", {
        "sessionId": "s1",
        "toolCall": { "toolCallId": "t", "title": title, "kind": kind, "locations": locations },
        "options": [
            { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
            { "optionId": "reject", "name": "Reject", "kind": "reject_once" },
        ],
    }])
}

/// `op`, sent for another session than the agent's own.
pub fn for_someone_else(mut op: Value) -> Value {
    op[1]["sessionId"] = "someone-else".into();
    op
}

/// What came back for one request: its result, or its error.
pub type Outcome = std::result::Result<Value, Value>;

/// Why a request was refused.
#[track_caller]
pub fn refused(outcome: &Outcome) -> &str {
    let error = outcome.as_ref().expect_err("a refusal");
    error["data"]["reason"].as_str().expect("a reason")
}

/// An ACP agent that sends `ops` one after another in its turn, and keeps what comes back for each.
async fn probe(mut agent: Script, ops: Vec<Value>, outcomes: Rc<RefCell<Vec<Outcome>>>) {
    while let Some(message) = agent.read().await {
        match message["method"].as_str() {
            Some("initialize") => {
                let hello = json!({
                    "protocolVersion": message["params"]["protocolVersion"],
                    "agentCapabilities": { "loadSession": false },
                    "agentInfo": { "name": "prober", "version": "0" },
                });
                agent.answer(&message, hello).await;
            }
            Some("session/new") => agent.answer(&message, json!({ "sessionId": "s1" })).await,
            Some("session/prompt") => {
                for (n, op) in ops.iter().enumerate() {
                    let id = 1001 + n;
                    let request = json!({ "jsonrpc": "2.0", "id": id, "method": op[0], "params": op[1] });
                    agent.write(request).await;
                    let answer = agent.read().await.expect("an answer");
                    assert_eq!(answer["id"], id, "{answer}");
                    outcomes.borrow_mut().push(match answer.get("error") {
                        Some(error) => Err(error.clone()),
                        None => Ok(answer["result"].clone()),
                    });
                }
                agent.answer(&message, json!({ "stopReason": "end_turn" })).await;
            }
            _ => {}
        }
    }
}

/// A host whose agent is played here, with a spec and files of the test's own.
struct Machine {
    agents: Rc<ScriptedHost>,
    spec: HostSpec,
    fs: Rc<dyn HostFileSystem>,
}

#[async_trait(?Send)]
impl AgentHost for Machine {
    fn id(&self) -> &str {
        self.spec.id()
    }
    fn spec(&self) -> &HostSpec {
        &self.spec
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.fs.clone()
    }
    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        self.agents.spawn_agent(agent, options).await
    }
    async fn exec(&self, command: &str, options: ExecOptions) -> Result<ExecResult> {
        self.agents.exec(command, options).await
    }
    fn join_path(&self, parts: &[&str]) -> String {
        node_path::join(parts)
    }
}

/// This machine's files, but for the calls that a test has fail.
#[derive(Default)]
pub struct Files {
    pub read_file: Option<OrreryError>,
    pub write_file: Option<OrreryError>,
    pub bound_write: Option<OrreryError>,
    /// It cannot bind its I/O to a file's identity.
    pub unbound: bool,
}

fn unless(failure: &Option<OrreryError>) -> Result<()> {
    failure.clone().map_or(Ok(()), Err)
}

#[async_trait(?Send)]
impl HostFileSystem for Files {
    async fn read_file(&self, path: &str) -> Result<String> {
        unless(&self.read_file)?;
        LocalFileSystem.read_file(path).await
    }
    async fn read_file_bytes(&self, path: &str, options: ReadBytesOptions) -> Result<Vec<u8>> {
        LocalFileSystem.read_file_bytes(path, options).await
    }
    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        unless(&self.write_file)?;
        LocalFileSystem.write_file(path, content).await
    }
    async fn write_file_bytes(&self, path: &str, source: WriteBytesSource) -> Result<()> {
        unless(&self.write_file)?;
        LocalFileSystem.write_file_bytes(path, source).await
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        LocalFileSystem.exists(path).await
    }
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        LocalFileSystem.exists_many(paths).await
    }
    async fn mkdirp(&self, path: &str) -> Result<()> {
        LocalFileSystem.mkdirp(path).await
    }
    fn bound(&self) -> Option<&dyn BoundFs> {
        (!self.unbound).then_some(self)
    }
}

#[async_trait(?Send)]
impl BoundFs for Files {
    async fn read(&self, binding: &OwnedFsBinding, options: BoundReadOptions) -> Result<String> {
        LocalFileSystem.read(binding, options).await
    }
    async fn write(&self, binding: &OwnedFsBinding, content: &str) -> Result<()> {
        unless(&self.bound_write)?;
        LocalFileSystem.write(binding, content).await
    }
    async fn write_compatibility(&self, binding: &OwnedFsBinding, content: &str) -> Result<()> {
        LocalFileSystem.write_compatibility(binding, content).await
    }
}

/// The spec of an SSH host. Nothing is ever started for it.
pub fn remote() -> HostSpec {
    SshSpec::new("remote".to_owned(), "invalid".to_owned()).into()
}

/// Names an option of the ask it is given.
type Answer = Rc<dyn Fn(&RequestPermissionRequest) -> &'static str>;

/// A session with the probing agent, on this machine unless `spec` says otherwise.
pub struct Probe {
    pub permissions: Value,
    /// The person: gets each ask Orrery puts through, and names an option. `None`, nobody can be asked.
    pub answer: Option<Answer>,
    pub permission_files: Option<Vec<String>>,
    pub spec: HostSpec,
    pub fs: Rc<dyn HostFileSystem>,
    pub record: Option<RecordFsOperation>,
}

impl Probe {
    pub fn new(permissions: Value) -> Self {
        Probe {
            permissions,
            answer: None,
            permission_files: None,
            spec: LocalSpec::new("local".to_owned()).into(),
            fs: Rc::new(Files::default()),
            record: None,
        }
    }

    /// One whose policy allows everything.
    pub fn allowed() -> Self {
        Self::new(json!({ "default": "allow" }))
    }

    pub fn answered(mut self, answer: impl Fn(&RequestPermissionRequest) -> &'static str + 'static) -> Self {
        self.answer = Some(Rc::new(answer));
        self
    }

    /// One turn in the workspace `cwd`, in which the agent sends `ops`.
    pub async fn turn(self, cwd: &str, ops: impl IntoIterator<Item = Value>) -> Turn {
        let ops: Vec<_> = ops.into_iter().collect();
        let sent = ops.len();
        let outcomes: Rc<RefCell<Vec<Outcome>>> = Rc::default();
        let kept = outcomes.clone();
        let host = Rc::new(Machine {
            agents: ScriptedHost::new(move |script| probe(script, ops.clone(), kept.clone())),
            spec: self.spec,
            fs: self.fs,
        });
        let spec = json!({ "id": "prober", "command": "never-spawned", "permissions": self.permissions });
        let mut options = OpenSessionOptions::new(host, agent(spec), cwd);
        options.permission_files = self.permission_files;
        options.record_fs_operation = self.record;
        let decided: Rc<RefCell<Vec<(String, Option<PermissionRuleRecord>)>>> = Rc::default();
        let decisions = decided.clone();
        options.on_permission = Some(Rc::new(move |info| {
            decisions.borrow_mut().push((info.decision, info.rule));
        }));
        let asked: Rc<RefCell<Vec<RequestPermissionRequest>>> = Rc::default();
        if let Some(answer) = self.answer {
            let asked = asked.clone();
            options.ask_permission = Some(Rc::new(move |request, _, _| {
                let option = answer(&request).to_owned();
                asked.borrow_mut().push(request);
                Box::pin(async { Ok(Some(option)) })
            }));
        }
        let session = open_acp_session(options).await.expect("a session");
        let ended = session.prompt("go".into(), PromptOptions::default()).await;
        session.close().await.expect("the end of the session");
        ended.expect("a turn");
        let (decisions, rules) = decided.take().into_iter().unzip();
        let outcomes = outcomes.take();
        assert_eq!(outcomes.len(), sent);
        Turn {
            outcomes,
            decisions,
            rules,
            asked: asked.take(),
        }
    }
}

/// What came of a turn.
pub struct Turn {
    pub outcomes: Vec<Outcome>,
    pub decisions: Vec<String>,
    pub rules: Vec<Option<PermissionRuleRecord>>,
    /// The asks Orrery put to the person.
    pub asked: Vec<RequestPermissionRequest>,
}

/// A record as the tests see it: each authorization, then the outcome its recorder was given.
#[derive(Debug)]
pub enum Record {
    Authorized(Box<FsAuthorizationRecord>),
    Completed {
        operation_id: String,
        outcome: FsOperationOutcome,
    },
}

#[derive(Clone, Default)]
pub struct Records(pub Rc<RefCell<Vec<Record>>>);

impl Records {
    /// `record_fs_operation` that keeps each record, and runs `during` while an authorization is written.
    pub fn recorder(&self, during: impl Fn() -> Result<()> + 'static) -> Option<RecordFsOperation> {
        let (records, during) = (self.0.clone(), Rc::new(during));
        Some(Rc::new(move |authorization| {
            let (records, during) = (records.clone(), during.clone());
            Box::pin(async move {
                let operation_id = authorization.operation_id.clone();
                records.borrow_mut().push(Record::Authorized(Box::new(authorization)));
                during()?;
                let recorder: FsOutcomeRecorder = Rc::new(move |outcome| {
                    let operation_id = operation_id.clone();
                    records.borrow_mut().push(Record::Completed { operation_id, outcome });
                    Box::pin(async { Ok(()) })
                });
                Ok(recorder)
            })
        }))
    }

    pub fn keep(&self) -> Option<RecordFsOperation> {
        self.recorder(|| Ok(()))
    }

    /// `authorized`, or the outcome.
    pub fn phases(&self) -> Vec<&'static str> {
        let phase = |record: &Record| match record {
            Record::Authorized(_) => "authorized",
            Record::Completed { outcome, .. } => outcome.as_str(),
        };
        self.0.borrow().iter().map(phase).collect()
    }

    pub fn authorized(&self) -> Vec<FsAuthorizationRecord> {
        let authorized = |record: &Record| match record {
            Record::Authorized(authorization) => Some((**authorization).clone()),
            Record::Completed { .. } => None,
        };
        self.0.borrow().iter().filter_map(authorized).collect()
    }

    /// How the I/O of each operation was recorded.
    pub fn io(&self) -> Vec<FsIoMode> {
        self.authorized().iter().map(|record| record.io).collect()
    }
}
