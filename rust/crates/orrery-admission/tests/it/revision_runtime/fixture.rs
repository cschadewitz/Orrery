//! One run whose gate asked for a person's correction, with the runtime and the service over it.

use std::cell::{Cell, RefCell};
use std::ops::Deref;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use async_trait::async_trait;
use orrery_admission::revision::delivery::{RevisionDeliveryAuthority, RevisionHandoff};
use orrery_admission::revision::input::{
    RevisionAccess, RevisionAccessSource, RevisionBoundary, RevisionGrants, RevisionInputService,
    RevisionServiceOptions,
};
use orrery_admission::revision::runtime::{RevisionRuntime, RevisionRuntimeOptions};
use orrery_admission::revision::seam::{RevisionInput, RevisionStepRuntime};
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result, json, silent_logger, system_clock};
use orrery_core::events::reduce_run;
use orrery_core::workflow::parse_workflow;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::admission_retry::{
    RetryAuthority, RetryClaims, RetryContext, RetryOperation, RetryOptions, RetryResult,
};
use orrery_model::revision_input::{
    PendingRevisionTarget, ReplacePendingRevisionCommand, RevisionCommand, RevisionPayload, RevisionReceipt,
};
use orrery_model::{
    GateOption, MutationActor, NodeDef, OrreryEvent, OrreryEventInput, OrreryEventPayload, OrreryEventType, RunState,
    WorkflowDefinition,
};
use orrery_run::human_input::{HumanInputKind, HumanInputQuery};
use orrery_run::run_context::{RunContext, RunContextDeps, WorkItemProjectionSink};
use orrery_store::{Lease, LeaseRequest, Stores, execution_events, file_stores};
use orrery_sys::crypto::{random_uuid, sha256_hex};
use orrery_testkit::{TempWorkspace, assert_includes};

use super::stores::Watched;

const WORKFLOW: &str = "
id: revise
name: Revise
version: '1'
start: gate
nodes:
  gate:
    type: gate
    question: Continue?
    options: [changes, done]
    revision:
      actionId: changes
      destinationNodeId: agent
      payload: {kind: text, maxBytes: 1024}
      composition: replace-revision-slot
  agent: {type: agent, agent: worker, prompt: Original}
  end: {type: end}
edges:
  - {from: gate, to: agent, when: \"choice == 'changes'\"}
  - {from: gate, to: end, when: \"choice == 'done'\"}
  - {from: agent, to: end}
";

struct NoWorkItems;

#[async_trait(?Send)]
impl WorkItemProjectionSink for NoWorkItems {
    async fn project(&self, _: &Stores, _: &RunState, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
}

/// What one retry claim keeps for its operation.
pub struct Context {
    operation_id: String,
    binding: RefCell<Option<JsonObject>>,
    authority: Option<(Rc<dyn RetryAuthority>, Json)>,
}

impl Context {
    pub fn new(operation_id: &str) -> Rc<Self> {
        Rc::new(Context {
            operation_id: operation_id.to_owned(),
            binding: RefCell::default(),
            authority: None,
        })
    }

    /// The revision this operation was bound to.
    pub fn revision_id(&self) -> String {
        let binding = self.binding.borrow();
        let bound = binding.as_ref().expect("a binding");
        bound["revisionId"].as_str().unwrap().to_owned()
    }
}

#[async_trait(?Send)]
impl RetryContext for Context {
    fn operation_id(&self) -> &str {
        &self.operation_id
    }
    async fn read_binding(&self) -> Result<Option<JsonObject>> {
        Ok(self.binding.borrow().clone())
    }
    async fn bind(&self, binding: JsonObject) -> Result<()> {
        self.binding.replace(Some(binding));
        Ok(())
    }
    async fn reauthorize(&self) -> Result<()> {
        match &self.authority {
            Some((authority, command)) => authority.authorize(command).await,
            None => Ok(()),
        }
    }
}

/// Claims that keep nothing: every call is a new operation.
struct Retries;

#[async_trait(?Send)]
impl RetryClaims for Retries {
    async fn execute(
        &self,
        operation: Rc<dyn RetryOperation>,
        command: Json,
        _: RetryOptions,
        authority: Rc<dyn RetryAuthority>,
    ) -> Result<RetryResult<Json>> {
        let operation_id = random_uuid();
        let context = Context {
            operation_id: operation_id.clone(),
            binding: RefCell::default(),
            authority: Some((authority, command.clone())),
        };
        let result = operation.prepare(command, Rc::new(context)).await?;
        Ok(RetryResult::Resolved {
            operation_id,
            replayed: false,
            result,
        })
    }
}

/// The person who corrects, with every grant.
struct User;

#[async_trait(?Send)]
impl RevisionAccess for User {
    fn principal_id(&self) -> &str {
        "user"
    }
    fn workspace_id(&self) -> &str {
        "workspace"
    }
    async fn actor(&self) -> Result<MutationActor> {
        Ok(MutationActor {
            principal_id: "user".to_owned(),
            credential_id: None,
            via: None,
        })
    }
    async fn read(&self, _: &str) -> Result<RevisionGrants> {
        Ok(RevisionGrants {
            content: true,
            mutate: true,
        })
    }
    async fn mutate(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

#[async_trait(?Send)]
impl RetryAuthority for User {
    fn principal_id(&self) -> &str {
        "user"
    }
    fn workspace_id(&self) -> &str {
        "workspace"
    }
    async fn authorize(&self, _: &Json) -> Result<()> {
        Ok(())
    }
}

/// The live authority of an execution. It is asked again at every step.
#[derive(Default)]
pub struct Authority {
    pub asked: Cell<usize>,
    /// The next check fails with this message.
    pub refusal: Cell<Option<&'static str>>,
}

#[async_trait(?Send)]
impl RevisionDeliveryAuthority for Authority {
    async fn authorize(&self, _: &str) -> Result<()> {
        self.asked.set(self.asked.get() + 1);
        self.refusal
            .take()
            .map_or(Ok(()), |message| Err(OrreryError::plain(message)))
    }
}

pub struct Destination {
    pub rc: Rc<RunContext>,
    pub hooks: Rc<dyn RevisionInput>,
    pub step_id: String,
}

impl Destination {
    /// Claims the correction with this base prompt.
    pub async fn claim(&self, base: &'static str) -> Result<RevisionHandoff> {
        let render = move |_| Box::pin(async move { Ok(base.to_owned()) }) as _;
        self.hooks.claim(Box::new(render)).await
    }
}

pub struct Fixture {
    pub dir: TempWorkspace,
    pub watched: Watched,
    pub def: Arc<WorkflowDefinition>,
    pub adapter: RevisionRuntime,
    pub service: RevisionInputService,
    pub authorize_execution: Rc<Authority>,
    pub boundary: RevisionBoundary,
}

impl Deref for Fixture {
    type Target = Watched;

    fn deref(&self) -> &Watched {
        &self.watched
    }
}

pub fn text(text: &str) -> RevisionPayload {
    RevisionPayload::Text { text: text.to_owned() }
}

pub fn query() -> Rc<HumanInputQuery> {
    Rc::new(HumanInputQuery {
        run_id: "run".to_owned(),
        step_run_id: "gate-step".to_owned(),
        request_id: "ask".to_owned(),
        kind: HumanInputKind::Decision,
        question: "Continue?".to_owned(),
        options: vec![GateOption::new("changes".to_owned(), "Changes".to_owned())],
        permission_options: None,
        elicitation: None,
        needs_person: false,
        context: JsonObject::new(),
        presentation: RefCell::default(),
        signal: None,
        answer_note: RefCell::default(),
        live: RefCell::default(),
        on_note: None,
    })
}

fn event(kind: &str, payload: Json) -> OrreryEventInput {
    from_value(json!({ "runId": "run", "type": kind, "payload": payload })).unwrap()
}

pub async fn emit(rc: &RunContext, kind: &str, payload: Json) {
    rc.emit(event(kind, payload).payload).await.unwrap();
}

/// Schedules and starts a step.
async fn start_step(rc: &RunContext, id: &str, node: &str) {
    let scheduled = json!({ "stepRunId": id, "nodeId": node, "nodeType": node, "attempt": 1 });
    emit(rc, "step.scheduled", scheduled).await;
    emit(rc, "step.started", json!({ "stepRunId": id, "inputArtifactIds": [] })).await;
}

/// `declareRevision` of the gate's step.
pub async fn declare(adapter: &RevisionRuntime, rc: &Rc<RunContext>) -> Result<()> {
    let step = rc.state.borrow().steps["gate-step"].clone();
    let declare = adapter
        .for_step(rc, &step)
        .declare_revision
        .expect("a gate with a revision");
    declare(query()).await
}

pub fn runtime(stores: Rc<Stores>, authorize_execution: Rc<Authority>) -> RevisionRuntime {
    RevisionRuntime::new(RevisionRuntimeOptions {
        stores,
        authorize_execution,
        clock: None,
        stale: None,
    })
    .unwrap()
}

impl Fixture {
    /// `setup()`: a gate that takes a text.
    pub async fn new() -> Self {
        Self::of(parse_workflow(WORKFLOW, "<inline>").unwrap()).await
    }

    /// `setup(true)`: a gate that takes values.
    pub async fn with_values() -> Self {
        let mut def = parse_workflow(WORKFLOW, "<inline>").unwrap();
        let Some(NodeDef::Gate(gate)) = def.nodes.get_mut("gate") else {
            panic!("the gate");
        };
        gate.revision.as_mut().unwrap().payload = from_value(json!({
            "kind": "values",
            "maxBytes": 1024,
            "inputSchema": { "fields": { "secret": { "type": "string", "required": true } }, "unknown": "reject" },
        }))
        .unwrap();
        Self::of(def).await
    }

    async fn of(def: WorkflowDefinition) -> Self {
        let dir = TempWorkspace::new();
        let path = dir.path().to_str().unwrap();
        let watched = Watched::new(path);
        let stores = watched.stores.clone();
        stores.workflows.put(&def).await.unwrap();
        let created = json!({
            "workflowId": def.id,
            "workflowVersion": def.version,
            "vars": {},
            "workspace": { "hostId": "local", "cwd": path },
            "provenance": {
                "configGeneration": "generation",
                "workflow": { "id": def.id, "version": def.version, "revision": "revision" },
                "inputs": [],
                "selections": [],
            },
        });
        stores.events.append(event("run.created", created)).await.unwrap();
        stores.events.append(event("run.started", json!({}))).await.unwrap();
        let def = Arc::new(def);
        let authorize_execution = Rc::new(Authority::default());
        let adapter = runtime(stores.clone(), authorize_execution.clone());

        let rc = attach(&stores, &def).await;
        start_step(&rc, "gate-step", "gate").await;
        let requested = json!({
            "stepRunId": "gate-step",
            "requestId": "ask",
            "kind": "decision",
            "question": "Continue?",
            "options": [{ "id": "changes", "label": "Changes" }, { "id": "done", "label": "Done" }],
            "context": {},
        });
        emit(&rc, "human.requested", requested).await;
        declare(&adapter, &rc).await.unwrap();
        release(&stores, &rc).await;

        let boundary = adapter.read_boundaries("run").await.unwrap().remove(0);
        let options = RevisionServiceOptions {
            journal: adapter.journal(),
            read_journal: Some(adapter.read_journal()),
            assert_retry_fence: None,
            stale: Rc::new(|| OrreryError::new(ErrorCode::RevisionStale, "stale")),
            now: None,
        };
        let access = RevisionAccessSource::Fixed(Rc::new(User));
        Fixture {
            service: RevisionInputService::new(options, Rc::new(Retries), access),
            dir,
            watched,
            def,
            adapter,
            authorize_execution,
            boundary,
        }
    }

    /// The run as its interpreter drives it, under a lease.
    pub async fn attach(&self) -> Rc<RunContext> {
        attach(&self.stores, &self.def).await
    }

    pub async fn release(&self, rc: &RunContext) {
        release(&self.stores, rc).await;
    }

    pub async fn lease(&self) -> Lease {
        lease(&self.stores, random_uuid()).await
    }

    /// The same workspace opened again.
    pub fn restarted(&self) -> RevisionRuntime {
        let stores = file_stores(self.dir.path().to_str().unwrap(), None, None).unwrap();
        runtime(Rc::new(stores), Rc::default())
    }

    pub fn command(&self, payload: RevisionPayload) -> RevisionCommand {
        RevisionCommand {
            target: self.boundary.target.clone(),
            payload,
            action_id: "changes".to_owned(),
            supersedes_revision_id: None,
        }
    }

    pub async fn submit_payload(&self, payload: RevisionPayload) -> Result<RevisionReceipt> {
        let command = self.command(payload);
        let response = self
            .service
            .submit(&command, RetryOptions::default(), Rc::new(User))
            .await?;
        Ok(response.result().expect("a resolved operation").clone())
    }

    pub async fn submit(&self, correction: &str) -> Result<RevisionReceipt> {
        self.submit_payload(text(correction)).await
    }

    pub async fn submitted(&self) -> RevisionReceipt {
        self.submit("PRIVATE CORRECTION").await.unwrap()
    }

    pub async fn replace(&self, receipt: &RevisionReceipt, correction: &str) -> Result<RevisionReceipt> {
        let command = ReplacePendingRevisionCommand {
            target: pending(receipt),
            payload: text(correction),
            expected_revision: receipt.expected_revision.clone(),
        };
        let retry = RetryOptions::default();
        let response = self.service.replace_pending(&command, retry, Rc::new(User)).await?;
        Ok(response.result().expect("a resolved operation").clone())
    }

    pub async fn reserve(&self, rc: &Rc<RunContext>, node: &str) -> Result<Option<String>> {
        self.adapter.reserve_step(rc, node).await
    }

    /// The agent step that waits for the correction, scheduled and started.
    pub async fn destination(&self) -> Destination {
        let rc = self.attach().await;
        let step_id = self.reserve(&rc, "agent").await.unwrap().expect("a reservation");
        start_step(&rc, &step_id, "agent").await;
        let step = rc.state.borrow().steps[&step_id].clone();
        let hooks = self.adapter.for_step(&rc, &step).revision_input.expect("its input");
        Destination { rc, hooks, step_id }
    }

    /// A correction as an operation of the retry claims, begun or recovered.
    pub async fn prepare(&self, correction: &str, context: &Rc<Context>) -> Result<RevisionReceipt> {
        let command = to_value(&self.command(text(correction)));
        let prepared = self.service.submit_operation.prepare(command, context.clone()).await?;
        Ok(from_value(prepared).unwrap())
    }

    pub async fn recover(&self, correction: &str, context: &Rc<Context>) -> Result<RevisionReceipt> {
        let command = to_value(&self.command(text(correction)));
        let recovered = self.service.submit_operation.recover(command, context.clone()).await?;
        Ok(from_value(recovered).unwrap())
    }

    pub async fn read(&self) -> Vec<OrreryEvent> {
        self.stores.events.read("run").await.unwrap()
    }

    pub async fn last_seq(&self) -> i64 {
        self.stores.events.last_seq("run").await.unwrap().unwrap()
    }

    /// The journal's events with their private payloads.
    pub async fn journal_events(&self) -> Vec<OrreryEvent> {
        let types = [OrreryEventType::RevisionRecorded];
        let events = self.stores.events.read_types("run", &types).await.unwrap();
        execution_events(events, &*self.stores.execution).await.unwrap()
    }

    /// How many events decide the gate together with a correction.
    pub async fn decisions(&self) -> usize {
        let events = self.read().await;
        let decides = |event: &&OrreryEvent| matches!(&event.payload, OrreryEventPayload::RevisionRecorded(recorded) if recorded.decision.is_some());
        events.iter().filter(decides).count()
    }

    pub async fn public_text(&self) -> String {
        stringify(&self.read().await)
    }

    /// The gate's answer as anyone sees it.
    pub async fn answer(&self) -> Option<String> {
        let state = reduce_run(&self.read().await).unwrap();
        state.human_inputs["ask"].answer.clone()
    }

    pub fn log(&self) -> PathBuf {
        self.dir.join("runs/run.jsonl")
    }

    pub fn log_bytes(&self) -> Vec<u8> {
        std::fs::read(self.log()).unwrap()
    }

    /// Puts an earlier copy of the public log back.
    pub fn rewind(&self, log: &[u8]) {
        std::fs::write(self.log(), log).unwrap();
    }
}

async fn attach(stores: &Rc<Stores>, def: &Arc<WorkflowDefinition>) -> Rc<RunContext> {
    let read = stores.clone();
    let deps = RunContextDeps {
        stores: stores.clone(),
        clock: system_clock(),
        logger: silent_logger(),
        load_state: Rc::new(move |run_id| {
            let stores = read.clone();
            Box::pin(async move {
                let events = stores.events.read(&run_id).await?;
                reduce_run(&execution_events(events, &*stores.execution).await?)
            })
        }),
        work_items: Rc::new(NoWorkItems),
    };
    let rc = RunContext::load("run", def.clone(), deps).await.unwrap();
    rc.lease.replace(Some(lease(stores, random_uuid()).await));
    rc
}

async fn lease(stores: &Stores, holder: String) -> Lease {
    let request = LeaseRequest {
        resource: "run:run".to_owned(),
        holder,
        ..LeaseRequest::default()
    };
    stores.leases.acquire(request).await.unwrap()
}

async fn release(stores: &Stores, rc: &RunContext) {
    let lease = rc.lease.borrow().clone().expect("a lease");
    stores.leases.release(&lease).await.unwrap();
}

/// The correction that a receipt is for.
pub fn pending(receipt: &RevisionReceipt) -> PendingRevisionTarget {
    PendingRevisionTarget {
        run_id: "run".to_owned(),
        destination_id: receipt.target.destination_id.clone(),
        attempt_id: receipt.attempt_id.clone(),
        revision_id: receipt.revision_id.clone(),
    }
}

pub fn digest(parts: &[&str]) -> String {
    sha256_hex(stringify(&to_value(parts)).as_bytes())
}

/// Where a publication guard is kept.
pub fn guard_address(parts: &[&str]) -> String {
    format!("revision-publication:{}", digest(parts))
}

/// `expect(result).rejects.toMatchObject(expected)`.
#[track_caller]
pub fn refused<T>(result: Result<T>, expected: Json) {
    let Err(error) = result else {
        panic!("not refused, where {expected} was due");
    };
    let shown = json!({ "code": error.code().as_str(), "message": error.message(), "details": error.details() });
    assert_includes(&shown, expected);
}

/// `expect(result).rejects.toThrow(message)`.
#[track_caller]
pub fn fails_with<T>(result: Result<T>, message: &str) {
    let error = result.err().expect("a failure");
    assert!(error.message().contains(message), "{error:?}");
}

/// The refusal of evidence without its marker, of this operation if the case names one.
pub fn uncertain(operation_id: Option<&str>) -> Json {
    let mut details = json!({ "reason": "revision-publication-uncertain" });
    if let Some(operation_id) = operation_id {
        details["operationId"] = operation_id.into();
    }
    json!({ "code": "RUN_STATE", "details": details })
}

/// The refusal of protected evidence that is not what it has to be, which no other evidence explains.
pub fn unavailable() -> Json {
    json!({
        "code": "RUN_STATE",
        "message": "protected execution record is missing or invalid",
        "details": { "diagnostics": { "protectedState": "unavailable" } },
    })
}
