//! One daemon process over a configuration directory, with file stores and what `serve` wires over them.
//! A restart is a second one over the same directory.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

use http_body_util::{BodyExt, Full};
use hyper::Request;
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use orrery_auth::bootstrap::{AuthDirectory, open_auth_directory};
use orrery_auth::credentials::IssueOptions;
use orrery_auth::errors::auth_invalid;
use orrery_auth::principal::PresetName;
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{Authorizer, AuthorizerOptions, DaemonAuthOptions, EngineSource};
use orrery_base::{Json, JsonObject, Promise, Result, json, silent_logger, spawn};
use orrery_control::admission_retry::{AdmissionRetryModel, AdmissionRetryOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::request_submission::ExecuteRun;
use orrery_coordinator::one_off_start::{OneOffStart, OneOffStartInput, OneOffStartOptions};
use orrery_core::workflow::{check_one_off_workflow, one_off_reach, workflow_revision};
use orrery_daemon::bootstrap::{App, bootstrap_on};
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::launch::Launch;
use orrery_daemon::models::execution_runtime;
use orrery_js::json::{from_value, parse_slice, stringify, to_value};
use orrery_model::{
    CheckOneOffWorkflowArgs, CoordinatorVia, MutationActor, OrreryEventPayload, RunCreated, RunTurnLimit,
};
use orrery_protocol::generated::ResponseMessage;
use orrery_protocol::handshake::HelloResultIdentity;
use orrery_protocol::{DaemonCapability, ProtocolError};
use orrery_reads::read_model::ReadModel;
use orrery_run::generation::WorkflowIdentity;
use orrery_run::live_input::LiveExecution as _;
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, OperatorSources, start_daemon};
use orrery_store::file_stores;
use orrery_testkit::{ScriptedAgent, TempWorkspace, repository};
use tokio::net::TcpStream;

pub const WORKSPACE_ID: &str = "00000000-0000-4000-8000-000000000001";
/// A person's workflow, whose id looks like one that Orrery gives.
pub const LOOKALIKE: &str = "orrery-one-off-00000000000000000000000000000000";

pub fn via() -> CoordinatorVia {
    CoordinatorVia::new("thr_01J00000000000000000000000".to_owned(), "act_1".to_owned())
}

pub fn workflow(id: &str, step: &str) -> String {
    format!(
        "id: {id}\nname: {id}\nversion: \"1\"\nstart: s\nnodes:\n  s: {{ type: start }}\n  x: {step}\n  \
         e: {{ type: end }}\nedges: [{{ from: s, to: x }}, {{ from: x, to: e }}]\n"
    )
}

pub fn configuration() -> Rc<TempWorkspace> {
    let dir = Rc::new(TempWorkspace::new());
    dir.write("inner.yaml", &workflow("inner", "{ type: set, vars: { inner: 1 } }"));
    dir.write(
        "child.yaml",
        &workflow("child", "{ type: subworkflow, workflow: inner }"),
    );
    dir.write("mine.yaml", &workflow(LOOKALIKE, "{ type: set, vars: { mine: 1 } }"));
    dir
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

/// `scriptedAgentSpec(…)`: the repository's scripted agent, from its sources.
fn worker(dir: &TempWorkspace, playbook: Json) -> Json {
    let node = Command::new("node").args(["-p", "process.execPath"]).output();
    let node = String::from_utf8(node.expect("Node").stdout).unwrap();
    let at = |path: &str| text(&repository().join(path));
    let mut spec = ScriptedAgent {
        id: Some("worker".to_owned()),
        state_file: Some(dir.join(".orrery-test-agent.json")),
        prompt_log: Some(prompt_log(dir)),
        ..ScriptedAgent::new(playbook)
    }
    .spec();
    spec.command = node.trim_end().to_owned();
    let program = [
        at("node_modules/tsx/dist/cli.mjs"),
        "--tsconfig".to_owned(),
        at("tsconfig.json"),
        at("packages/testing/src/scripted-agent/main.ts"),
    ];
    spec.args.splice(..0, program);
    to_value(&spec)
}

pub fn prompt_log(dir: &TempWorkspace) -> PathBuf {
    dir.join(".orrery-test-prompts.log")
}

/// `start`, these steps one after the other, `end`.
pub fn line(steps: &[(&str, Json)]) -> Json {
    let mut nodes = JsonObject::from_iter([("start".to_owned(), json!({ "type": "start" }))]);
    nodes.extend(steps.iter().map(|(id, step)| ((*id).to_owned(), step.clone())));
    nodes.insert("end".to_owned(), json!({ "type": "end" }));
    let ids: Vec<_> = nodes.keys().cloned().collect();
    let edges: Vec<_> = ids
        .windows(2)
        .map(|ids| json!({ "from": ids[0], "to": ids[1] }))
        .collect();
    json!({ "start": "start", "nodes": nodes, "edges": edges })
}

/// `graph`, which takes the input `area`.
pub fn about_an_area(mut graph: Json) -> Json {
    graph["inputSchema"] = json!({ "fields": { "area": { "type": "string", "required": true } } });
    graph
}

pub fn quick() -> Json {
    about_an_area(line(&[("x", json!({ "type": "set", "vars": { "y": 1 } }))]))
}

/// One that runs the published workflow `child`, which runs `inner`.
pub fn over_child() -> Json {
    line(&[("sub", json!({ "type": "subworkflow", "workflow": "child" }))])
}

pub struct World {
    pub app: App,
    pub auth: AuthDirectory,
    pub admissions: Rc<AdmissionRetryModel>,
    /// Every run this daemon began to drive, and its end.
    pub driven: Rc<RefCell<Vec<Promise<()>>>>,
    pub dir: Rc<TempWorkspace>,
    start: OneOffStart,
}

impl World {
    pub async fn new(dir: &Rc<TempWorkspace>) -> World {
        Self::with(dir, json!({ "kinds": { "notes": [{ "body": "done" }] } })).await
    }

    pub async fn with(dir: &Rc<TempWorkspace>, playbook: Json) -> World {
        // On the heap: a test's thread has a small stack.
        Box::pin(Self::compose(dir, playbook)).await
    }

    async fn compose(dir: &Rc<TempWorkspace>, playbook: Json) -> World {
        let config = json!({
            "hosts": [{ "id": "local", "type": "local" }],
            "agents": [worker(dir, playbook)],
            "program": { "workflow": "child", "itemWorkflow": "child" },
            "workflows": ["*.yaml"],
            "templates": [],
        });
        // Named so that the `*.yaml` pattern above does not take it for a workflow.
        dir.write("orrery.config.yml", &stringify(&config));
        let loaded = LoadedConfig {
            config: parse_config(&config).unwrap(),
            config_dir: text(dir.path()),
            config_file: None,
        };
        let open = || file_stores(&loaded.store_dir(), None, None);
        let app = bootstrap_on(open, &loaded, &Launch::default(), silent_logger())
            .await
            .unwrap();
        let auth = open_auth_directory(&dir.join(".auth")).unwrap();
        let identity = HelloResultIdentity {
            workspace_id: WORKSPACE_ID.to_owned(),
            instance_id: "one-off-test".to_owned(),
        };
        let runtime = execution_runtime(&app, &auth, &identity).unwrap();

        let driven: Rc<RefCell<Vec<Promise<()>>>> = Rc::default();
        let (drives, orchestrator) = (driven.clone(), app.orchestrator.clone());
        let execute: ExecuteRun = Rc::new(move |run_id, authority| {
            let (orchestrator, runtime) = (orchestrator.clone(), runtime.clone());
            let (ended, resolver) = Promise::with_resolver();
            drives.borrow_mut().push(ended);
            Box::pin(async move {
                let run = Box::new(|| Box::pin(orchestrator.run(&run_id)) as _);
                let state = runtime.with_resume_authority(&run_id, authority, run).await;
                resolver.resolve(());
                state.map(drop)
            })
        });
        let admissions = Rc::new(AdmissionRetryModel::new(AdmissionRetryOptions {
            runtime_activity: None,
            claims: app.retries.clone(),
            requests: app.program.submissions().unwrap().clone(),
            direct: app.direct_admissions.clone(),
            checkpoints: Some(app.checkpoint_admissions.clone()),
            orchestrator: app.orchestrator.clone(),
            execute,
            check_resume_authority: None,
            execution_failed: Rc::new(|_, _| {}),
        }));
        let credentials = auth.credentials.clone();
        let engine = EngineSource::new(app.orchestrator.clone());
        let start = OneOffStart::new(OneOffStartOptions {
            workspace_id: WORKSPACE_ID.to_owned(),
            authorizer: Authorizer::new(AuthorizerOptions::new(engine, auth.ownership.clone())),
            principal: Rc::new(move |approver| {
                let current = credentials.current(approver.credential_id.as_deref().unwrap());
                let current = current.map_err(|_| auth_invalid());
                Box::pin(async { current })
            }),
            admissions: (*admissions).clone(),
            generations: app.generations.clone(),
            workflows: app.orchestrator.stores().workflows.clone(),
            admission_open: None,
        });
        World {
            app,
            auth,
            admissions,
            driven,
            dir: dir.clone(),
            start,
        }
    }

    /// Someone with every right: their token, and who they are to an approval.
    pub async fn owner(&self) -> (String, MutationActor) {
        self.issue(IssueOptions {
            principal: "owner".to_owned(),
            preset: Some(PresetName::Owner),
            ..IssueOptions::default()
        })
        .await
    }

    pub async fn issue(&self, options: IssueOptions) -> (String, MutationActor) {
        let mut actor = MutationActor::new(options.principal.clone());
        let issued = self.auth.credentials.issue(options).await.unwrap();
        actor.credential_id = Some(issued.credential.id);
        (issued.token, actor)
    }

    /// What the gateway passes for an approved action: everything read from the configuration in use.
    pub fn approved(&self, approver: &MutationActor, graph: &Json) -> OneOffStartInput {
        let inputs = match graph.get("inputSchema") {
            Some(_) => json!({ "area": "app" }),
            None => json!({}),
        };
        let generation = self.app.generations.current();
        let context = self.app.generations.one_off_context(&generation);
        let args: CheckOneOffWorkflowArgs = from_value(json!({ "graph": graph, "inputs": inputs })).unwrap();
        let check = check_one_off_workflow(&args, &context);
        let checked = check.checked.unwrap_or_else(|| panic!("{:?}", check.validation.errors));
        let reached = one_off_reach(&checked.graph, &*context.workflow).reached;
        OneOffStartInput {
            task: "Tidy up".to_owned(),
            graph: args.graph,
            inputs: args.inputs,
            turn_limit: RunTurnLimit { max: 9 },
            graph_revision: checked.revision,
            config_generation: generation.snapshot.id.clone(),
            workflows: reached
                .into_iter()
                .map(|reached| WorkflowIdentity {
                    id: reached.definition.id.clone(),
                    version: reached.definition.version.clone(),
                    revision: workflow_revision(&reached.definition),
                })
                .collect(),
            approver: approver.clone(),
            via: via(),
            check: Rc::new(|| Ok(())),
        }
    }

    /// The answer, as JSON.
    pub async fn start(&self, input: &OneOffStartInput) -> Json {
        to_value(&self.start.start(input).await)
    }

    /// The run of a start that has to succeed.
    pub async fn started(&self, input: &OneOffStartInput) -> String {
        let answer = self.start(input).await;
        assert_eq!(answer["state"], json!("started"), "{answer}");
        answer["runId"].as_str().unwrap().to_owned()
    }

    /// Until every run that began here so far has ended, `runs` of them.
    pub async fn drives(&self, runs: usize) {
        orrery_testkit::until(|| self.driven.borrow().len() >= runs).await;
        self.settled().await;
        assert_eq!(self.driven.borrow().len(), runs);
    }

    pub async fn settled(&self) {
        let driven = self.driven.borrow().clone();
        for run in driven {
            run.await;
        }
    }

    pub async fn runs(&self) -> Vec<String> {
        self.app.orchestrator.list_runs().await.unwrap()
    }

    pub async fn created(&self, run_id: &str) -> Option<RunCreated> {
        let events = self.app.orchestrator.stores().events.read(run_id).await.unwrap();
        events.into_iter().next().map(|first| match first.payload {
            OrreryEventPayload::RunCreated(created) => created,
            other => panic!("not created: {other:?}"),
        })
    }

    pub async fn roots(&self) -> Vec<String> {
        let mut roots = Vec::new();
        for run_id in self.runs().await {
            let created = self.created(&run_id).await;
            if created.is_some_and(|created| created.parent_run_id.is_none()) {
                roots.push(run_id);
            }
        }
        roots
    }

    /// It answers clients, until this is dropped.
    pub async fn serve(&self) -> Served {
        self.serve_with(|_| {}).await
    }

    /// The same, with what `more` changes of its options.
    pub async fn serve_with(&self, more: impl FnOnce(&mut DaemonOptions)) -> Served {
        let orchestrator = self.app.orchestrator.clone();
        let engine = EngineSource::new(orchestrator.clone());
        let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
        let mut sources = MethodSources::new("test", vec![DaemonCapability::RunsRead, DaemonCapability::RunsControl]);
        sources.identity = Some(HelloResultIdentity {
            workspace_id: WORKSPACE_ID.to_owned(),
            instance_id: "00000000-0000-4000-8000-000000000002".to_owned(),
        });
        sources.control = Some(Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator: orchestrator.clone(),
            reads: reads.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        })));
        sources.reads = Some(reads);
        sources.source = Some(engine.clone());
        sources.submission_workspace_id = Some(WORKSPACE_ID.to_owned());
        sources.admission_retries = Some(self.admissions.clone());
        let auth = TokenAuthOptions::new(self.auth.credentials.clone(), self.auth.ownership.clone(), engine);
        let mut options = DaemonOptions::new(sources, DaemonAuthOptions::Token(auth));
        options.workspace_id = Some(WORKSPACE_ID.to_owned());
        let mut operator = OperatorSources::new(orchestrator.stores().events.clone());
        operator.generations = Some(self.app.generations.clone());
        options.operator = Some(operator);
        more(&mut options);
        Served(start_daemon(options).await.unwrap())
    }
}

pub struct Served(DaemonHandle);

impl Served {
    pub async fn call(&self, token: &str, method: &str, params: Json) -> Result<Json, ProtocolError> {
        let Served(daemon) = self;
        let stream = TcpStream::connect((daemon.host.as_str(), daemon.port)).await.unwrap();
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .unwrap();
        spawn(connection);
        let body = json!({ "kind": "request", "id": 1, "method": method, "params": params });
        let request = Request::post("/rpc")
            .header("host", format!("{}:{}", daemon.host, daemon.port))
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Full::new(Bytes::from(stringify(&body))))
            .unwrap();
        let answer = sender.send_request(request).await.unwrap().into_body().collect().await;
        match from_value(parse_slice(&answer.unwrap().to_bytes()).unwrap()).unwrap() {
            ResponseMessage::Ok(answer) => Ok(answer.result),
            ResponseMessage::NotOk(answer) => Err(answer.error),
        }
    }

    /// What it refuses a call with.
    pub async fn refusal(&self, token: &str, method: &str, params: Json) -> ProtocolError {
        match self.call(token, method, params).await {
            Ok(answer) => panic!("{method} answered {answer}"),
            Err(error) => error,
        }
    }

    pub async fn close(self) {
        self.0.close().await.unwrap();
    }
}
