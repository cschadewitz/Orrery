//! What a daemon tells its clients of a run with sensitive launch values, which is never a value: the half of
//! packages/engine/test/protected-execution-inputs.test.ts that is over the wire. The other half is
//! crates/orrery-engine/tests/engine/protected_execution_inputs.rs.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::DaemonAuthOptions;
use orrery_auth::EngineSource;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::notifications::notifications_for;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_auth::transport::TokenAuthOptions;
use orrery_base::{JsonObject, Promise, Resolver, Result, json, system_clock};
use orrery_contracts::agents::{AgentRegistry, AgentSession, OpenSessionOptions};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::parse_workflow;
use orrery_engine::executors::builtin_executors;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{from_value, stringify};
use orrery_model::{AgentUpdate, OrreryEvent, VarsSet};
use orrery_protocol::{DaemonCapability, RunsGetParams};
use orrery_reads::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::WorkflowRegistry;
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin, StartRunOptions};
use orrery_run::step::{NodeExecutor, StepContext, StepOutcome};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_server::{DaemonOptions, MethodSources, start_daemon};
use orrery_store::{EventFilter, EventRange, Stores, memory_stores};
use pretty_assertions::assert_eq;
use serde::Serialize;

use crate::security_harness::issue;
use crate::support::{request, rpc_as, run};

const TOKEN: &str = "sensitive-launch-token-91a";

/// `secret-child` alone has the token, by its default; the step of `parent-only` copies it.
const WORKFLOWS: [&str; 2] = [
    r"
id: parent-only
name: Parent
version: '1'
start: call
nodes:
  call: { type: subworkflow, workflow: secret-child }
  probe: { type: custom:probe }
  gate: { type: gate, question: Continue?, options: [yes] }
  end: { type: end }
edges: [{ from: call, to: probe }, { from: probe, to: gate }, { from: gate, to: end }]
",
    r"
id: secret-child
name: Child
version: '1'
inputSchema:
  fields:
    token: { type: string, sensitive: true, default: sensitive-launch-token-91a }
start: end
nodes: { end: { type: end } }
edges: []
",
];

#[track_caller]
fn no_secret(value: &(impl Serialize + ?Sized)) {
    let text = stringify(value);
    assert!(!text.contains(TOKEN), "the token is in {text}");
}

struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        panic!("no step here runs an agent")
    }
}

/// Copies the child's token into the run's vars, says it as an agent would, and waits to be let go.
struct Probe {
    reached: Resolver<()>,
    held: Promise<()>,
}

#[async_trait(?Send)]
impl NodeExecutor for Probe {
    fn node_type(&self) -> &'static str {
        "custom:probe"
    }

    async fn execute(&self, ctx: Rc<dyn StepContext>) -> Result<StepOutcome> {
        let token = ctx.evaluate("steps.call.result.data.childVars.token", None).await?;
        let token = token.to_json().expect("a value");
        assert_eq!(token, json!(TOKEN));
        let vars = [("copied".to_owned(), token.clone())].into_iter().collect();
        ctx.emit(VarsSet { vars }.into()).await?;
        let said = AgentUpdate {
            step_run_id: ctx.step_id().to_owned(),
            session_id: "session".to_owned(),
            update: from_value(json!({ "kind": "agent_message_chunk", "text": token })).unwrap(),
        };
        ctx.emit(said.into()).await?;
        self.reached.resolve(());
        self.held.clone().await;
        Ok(StepOutcome::completed_data(JsonObject::new()))
    }
}

fn engine(stores: &Stores, probe: Probe) -> Rc<Orchestrator> {
    let mut workflows = WorkflowRegistry::default();
    for source in WORKFLOWS {
        workflows.register(parse_workflow(source, "workflow").unwrap());
    }
    let executors = builtin_executors();
    executors.register(Rc::new(probe));
    let options = OrchestratorOptions::new(
        stores.clone(),
        Rc::new(AgentRegistry::new(system_clock())),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(NoAgents),
    );
    Orchestrator::new(OrchestratorOptions {
        executors: Some(Rc::new(executors)),
        human_input: Some(Rc::new(PausingHumanInput)),
        workspace_provider: Some(Rc::new(LocalWorkspaceProvider::new("/tmp"))),
        ..options
    })
}

#[test]
fn reads_and_notifications_never_show_a_sensitive_value() {
    run(async {
        let stores = memory_stores(None);
        let events: Rc<RefCell<Vec<OrreryEvent>>> = Rc::default();
        let heard = events.clone();
        let listener = Rc::new(move |event: &OrreryEvent| heard.borrow_mut().push(event.clone()));
        let _subscription = stores.events.subscribe(listener, EventFilter::default());
        let ((ready, reached), (held, release)) = (Promise::with_resolver(), Promise::with_resolver());
        let orchestrator = engine(&stores, Probe { reached, held });
        let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
        let options = StartRunOptions {
            workflow_id: Some("parent-only".to_owned()),
            ..StartRunOptions::default()
        };
        let id = orchestrator.start_run(options, None).await.unwrap();
        let running = {
            let (orchestrator, id) = (orchestrator.clone(), id.clone());
            Promise::spawn(async move { orchestrator.run(&id).await })
        };
        tokio::select! {
            () = ready => {}
            ended = running.clone() => panic!("ended before the step waited: {ended:?}"),
        }
        // While the step has the value.
        no_secret(&reads.runs_get(&RunsGetParams::new(id.clone())).await.unwrap());
        release.resolve(());
        running.await.unwrap();

        let replayed = stores.events.read_range(&id, EventRange::default()).await.unwrap();
        for (events, subscription) in [(&*events.borrow(), "live"), (&replayed, "replay")] {
            let sent = events.iter().flat_map(|event| notifications_for(event, subscription));
            let sent: Vec<_> = sent.map(|notification| notification.params).collect();
            assert!(sent.len() > events.len());
            no_secret(&sent);
        }

        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let token = issue(&credentials, "parent-test", PresetName::Owner).await.token;
        let source = EngineSource::new(orchestrator);
        let mut sources = MethodSources::new("integration", vec![DaemonCapability::RunsRead]);
        sources.reads = Some(reads);
        sources.source = Some(source.clone());
        let auth = TokenAuthOptions::new(credentials, OwnershipStore::in_memory(), source);
        let options = DaemonOptions::new(sources, DaemonAuthOptions::Token(auth));
        let daemon = start_daemon(options).await.unwrap();
        for method in ["runs.get", "runs.events"] {
            let reply = rpc_as(&daemon, &token, &request(1, method, json!({ "runId": id }))).await;
            assert_eq!(reply["ok"], true, "{reply}");
            no_secret(&reply);
        }
        daemon.close().await.unwrap();
    });
}
