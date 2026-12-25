//! coordinator-workflow-drafts-1891.test.ts, what needs a daemon: the scripted coordinator opens the
//! person's workflow draft with one approval, which then covers its edits, its review and its dry run,
//! through the real draft service, and each covered call is bound at its effect (#1891). What needs no
//! daemon is in ../calls/workflow_drafts.rs.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::{Permission, unrestricted};
use orrery_base::{Clock, FakeClock, Json, OrreryError, Result, Subscription, Work, json, system_clock};
use orrery_config::config_model::ChangedWorkflow;
use orrery_config::workflow_drafts::WorkflowDraftOptions;
use orrery_config::{
    Check, ConfigGenerationProvider, ConfigHost, ConfigModel, ConfigModelOptions, WorkflowDraftService,
};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_coordinator::gateway::{ActionApproval, CoordinatorApprovals};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{ValidationContext, parse_workflow};
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::{parse, to_value};
use orrery_model::coordinator::CoordinatorThread;
use orrery_model::{OrreryEvent, OrreryEventInput};
use orrery_protocol::generated::coordinator::{CoordinatorActionDetailView, CoordinatorActionsListResult};
use orrery_protocol::{
    ConfigApplyParams, ConfigApplyResult, ConfigGenerationStatus, ConfigGetResult, WorkflowDraftGetResult,
    WorkflowDraftView,
};
use orrery_reads::read_model::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_schema::Parse;
use orrery_server::{CoordinatorSection, DaemonOptions};
use orrery_store::{CoordinatorJournal, EventFilter, EventListener, EventStore, memory_stores};
use orrery_testkit::{TempWorkspace, local, until};
use pretty_assertions::{assert_eq, assert_ne};
use tokio::sync::Notify;

use crate::coordinated::{Coordinated, Service};
use crate::daemon::{Answer, Parts};
use crate::fixture::Fixture;
use crate::scripted::{Factory, ScriptedCoordinator, Step, call, say};
use crate::support::{agent_config, ask_everything, assert_includes, coordinator_on, typed};

const GATED: &str = r#"id: gated
name: Gated
version: "1"
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: "Ship it?", options: [ship, hold] }
  shipped: { type: end }
  held: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped, when: "choice == 'ship'" }
  - { from: gate, to: held }
"#;
const RENAMED: &str = "Gated, renamed by the coordinator";

/// Longer than the clock's step, so that a draft made after it is made at another time.
const A_MOMENT: Duration = Duration::from_millis(5);

/// A daemon with one coordinator thread on it, and what its person and its agent do there.
pub struct Talk {
    pub on: Coordinated,
    pub thread: String,
    pub script: Rc<ScriptedCoordinator>,
    pub journal: Rc<dyn CoordinatorJournal>,
    /// The `coordinator:` section. Its approvals are read again at the effect boundary of a call, so a test
    /// changes them mid-call.
    pub section: Rc<RefCell<CoordinatorSection>>,
}

impl Talk {
    /// Over the daemon of `parts`, with an agent that plays `turns`: every read is allowed, and every change
    /// is asked for.
    pub async fn over(parts: Parts, turns: Vec<Vec<Step>>) -> Self {
        let section = Rc::new(RefCell::new(CoordinatorSection {
            service: agent_config(),
            approvals: Some(ask_everything()),
        }));
        let service = Service::playing(turns);
        let (script, journal) = (service.script.clone(), service.journal.clone());
        let in_force = section.clone();
        let service = Service {
            with: Some(Box::new(move |source| {
                source.config = Rc::new(move || Some(in_force.borrow().clone()));
            })),
            ..service
        };
        let on = Coordinated::over(parts, service).await;
        Talk {
            thread: on.open().await,
            on,
            script,
            journal,
            section,
        }
    }

    /// Say `text`, and wait for the turn it starts to end.
    pub async fn turn(&self, text: &str) {
        self.on.turn(&self.thread, text).await;
    }

    /// Say `text`, without waiting for the turn it starts to end. Answers its id.
    pub async fn send(&self, text: &str) -> String {
        self.on.send(&self.thread, text).await
    }

    pub async fn settled(&self) {
        self.on.turn_ended(&self.thread).await;
    }

    /// The turn that comes after those the script has.
    pub fn then(&self, steps: Vec<Step>) {
        self.script.turns.borrow_mut().push(steps);
    }

    /// What the agent was answered for its `n`th call.
    pub fn answer(&self, n: usize) -> Json {
        parse(&self.script.record(0).answers()[n]).unwrap()
    }

    /// The action that the agent's `n`th call waits for.
    #[track_caller]
    pub fn waits(&self, n: usize) -> String {
        let answer = self.answer(n);
        assert_eq!(answer["waiting"], json!(true), "{answer}");
        let action = answer["actionId"].as_str().expect("an action");
        assert!(action.starts_with("act_"), "{action}");
        action.to_owned()
    }

    pub async fn actions(&self) -> Vec<CoordinatorActionDetailView> {
        let listed = self
            .on
            .call("coordinator.actions.list", json!({ "threadId": self.thread }));
        CoordinatorActionsListResult::parse(&listed.await.unwrap())
            .unwrap()
            .actions
    }

    pub async fn action(&self, id: &str) -> CoordinatorActionDetailView {
        let mut actions = self.actions().await.into_iter();
        actions.find(|action| action.id == id).expect("an action of the thread")
    }

    /// Approve the action, as the person who has just read it. Answers what was decided.
    pub async fn approve(&self, id: &str) -> Json {
        let params = json!({
            "threadId": self.thread,
            "actionId": id,
            "decision": "approve",
            "argsDigest": self.action(id).await.args_digest,
        });
        let mut decided = self.on.call("coordinator.actions.decide", params).await.unwrap();
        decided["action"].take()
    }

    pub async fn state(&self) -> CoordinatorThread {
        self.journal.state(&self.thread).await.unwrap().thread.unwrap()
    }

    /// The journaled result of the thread's only call of `tool`, once it has one.
    pub async fn result_of(&self, tool: &str) -> Option<Json> {
        let calls = to_value(&self.state().await.tool_calls);
        let mut calls = calls.as_object().unwrap().values();
        calls.find(|call| call["tool"] == tool)?.get("result").cloned()
    }

    /// The person's own call.
    pub async fn call(&self, method: &str, params: Json) -> Answer {
        self.on.call(method, params).await
    }
}

/// The approvals of a person who stopped offering any change.
pub fn denying_changes() -> CoordinatorApprovals {
    CoordinatorApprovals {
        mutate: Some(ActionApproval::Deny),
        ..ask_everything()
    }
}

/// The store a daemon has whose engine knows the workflow `text`, on a clock that stands still. `events`
/// makes its event store from the one in memory.
pub fn knowing(text: &str, events: impl FnOnce(Rc<dyn EventStore>) -> Rc<dyn EventStore>) -> Fixture {
    let clock = FakeClock::new();
    let ticking: Rc<dyn Clock> = Rc::new(clock.clone());
    let mut stores = memory_stores(Some(ticking.clone()));
    stores.events = events(stores.events);
    let mut workflows = WorkflowRegistry::default();
    workflows.register(parse_workflow(text, "<inline>").unwrap());
    let options = OrchestratorOptions::new(
        stores.clone(),
        Rc::new(AgentRegistry::new(ticking.clone())),
        Rc::new(workflows),
        Rc::new(TemplateRegistry::default()),
        Rc::new(Factory(ScriptedCoordinator::playing(Vec::new()))),
    );
    let orchestrator = Orchestrator::new(OrchestratorOptions {
        human_input: Some(Rc::new(PausingHumanInput)),
        clock: Some(ticking),
        ..options
    });
    Fixture {
        clock,
        stores,
        orchestrator,
    }
}

/// Something of the daemon's that waits until the test lets it go on.
#[derive(Clone, Default)]
struct Hold {
    reached: Rc<Cell<bool>>,
    released: Rc<Notify>,
}

impl Hold {
    async fn waiting(&self) {
        until(|| self.reached.get()).await;
    }

    fn release(&self) {
        self.released.notify_one();
    }

    async fn wait(&self) {
        self.reached.set(true);
        self.released.notified().await;
    }
}

/// The configuration of the draft service: the real files, with an active generation that nothing can
/// replace.
struct Host {
    config: Rc<ConfigModel>,
    /// Holds the next command of the draft service just after the guard and the command's own authority
    /// check, before it reads the draft.
    held: RefCell<Option<Hold>>,
    /// Set when the next draft was read and found valid.
    checked: RefCell<Option<Rc<Cell<bool>>>>,
    /// A command that writes the configuration began.
    published: Cell<bool>,
}

#[async_trait(?Send)]
impl ConfigHost for Host {
    async fn read_config(&self) -> Result<ConfigGetResult> {
        let held = self.held.take();
        if let Some(held) = held {
            held.wait().await;
        }
        let view = self.config.get(None, true).await?;
        let revision = &view.config.revision;
        let generation = typed(json!({
            "savedRevision": revision,
            "activeRevision": revision,
            "activeGeneration": "11111111-1111-4111-8111-111111111111",
            "state": "active",
            "restartRequired": [],
        }));
        Ok(ConfigGetResult {
            generation: Some(generation),
            ..view
        })
    }

    async fn exclusive(&self, command: Work<'_>) -> Result<()> {
        self.published.set(true);
        command().await
    }

    async fn apply_locked(self: Rc<Self>, _: ConfigApplyParams, _: Option<Check>) -> Result<ConfigApplyResult> {
        Err(OrreryError::plain("a coordinator draft was published"))
    }

    async fn changed(&self) -> Result<()> {
        Ok(())
    }

    fn validation_context(&self) -> Option<ValidationContext<'static>> {
        if let Some(checked) = self.checked.take() {
            checked.set(true);
        }
        Some(ValidationContext::default())
    }
}

/// Generations, so that the daemon answers the draft methods. Nothing asks for them: the draft service has a
/// host of its own.
struct NoGenerations;

#[async_trait(?Send)]
impl ConfigGenerationProvider for NoGenerations {
    fn effective_config(&self) -> Json {
        unreachable!("the active configuration was read")
    }
    fn status(&self, _: Option<&Json>, _: &str) -> Result<ConfigGenerationStatus> {
        unreachable!("the active configuration was read")
    }
    async fn apply(&self, _: Option<Json>, _: &str, _: &str, _: bool, _: Check) -> Result<ConfigApplyResult> {
        unreachable!("the configuration was applied")
    }
    fn on_change(&self, _: Box<dyn Fn(&ConfigGenerationStatus, &[ChangedWorkflow])>) -> Subscription {
        Subscription::none()
    }
}

/// Events whose list of runs waits, once it is held.
struct Listing {
    own: Rc<dyn EventStore>,
    held: Rc<RefCell<Option<Hold>>>,
}

#[async_trait(?Send)]
impl EventStore for Listing {
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.own.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.own.read(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        let held = self.held.take();
        if let Some(held) = held {
            held.wait().await;
        }
        self.own.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.own.subscribe(listener, filter)
    }
}

/// A coordinator over the drafts of a workspace that has one workflow, `gated`.
struct Drafting {
    talk: Talk,
    host: Rc<Host>,
    control: Rc<ControlModel>,
    list_held: Rc<RefCell<Option<Hold>>>,
    workspace: TempWorkspace,
}

impl std::ops::Deref for Drafting {
    type Target = Talk;
    fn deref(&self) -> &Talk {
        &self.talk
    }
}

fn config_over(workspace: &TempWorkspace, generations: Option<Rc<dyn ConfigGenerationProvider>>) -> Rc<ConfigModel> {
    ConfigModel::new(ConfigModelOptions {
        config_dir: workspace.path().to_str().unwrap().to_owned(),
        generations,
        ..ConfigModelOptions::default()
    })
}

impl Drafting {
    async fn playing(turns: Vec<Vec<Step>>) -> Self {
        let workspace = TempWorkspace::new();
        workspace.write("orrery.config.yaml", "workflows: ['workflows/*.yaml']\ntemplates: []\n");
        workspace.write("workflows/gated.yaml", GATED);
        let host = Rc::new(Host {
            config: config_over(&workspace, None),
            held: RefCell::default(),
            checked: RefCell::default(),
            published: Cell::new(false),
        });
        let drafts = WorkflowDraftService::new(WorkflowDraftOptions {
            base_dir: workspace.path().to_str().unwrap().to_owned(),
            host: host.clone(),
            clock: system_clock(),
        });
        let mut config = config_over(&workspace, Some(Rc::new(NoGenerations)));
        Rc::get_mut(&mut config).unwrap().workflow_drafts = Rc::new(drafts);

        let list_held = Rc::<RefCell<Option<Hold>>>::default();
        let held = list_held.clone();
        let fixture = knowing(GATED, |own| Rc::new(Listing { own, held }));
        let orchestrator = fixture.orchestrator.clone();
        let control = ControlModelOptions {
            reads: Rc::new(ReadModel::new(orchestrator.clone(), None)),
            orchestrator: orchestrator.clone(),
            generations: None,
            permissions_file: None,
            config: None,
            clock: None,
        };
        let control = Rc::new(ControlModel::with_dry_runs(control, orchestrator));
        let own_control = control.clone();
        let parts = Parts {
            with: Some(Box::new(move |options: &mut DaemonOptions| {
                options.sources.config = Some(config);
                options.sources.control = Some(own_control);
            })),
            ..Parts::over(fixture)
        };
        Drafting {
            talk: Talk::over(parts, turns).await,
            host,
            control,
            list_held,
            workspace,
        }
    }

    /// One whose agent opens the draft in its first turn and plays `second` in its next.
    async fn two_turns(second: Vec<Step>) -> Self {
        Self::playing(vec![vec![open_draft()], second]).await
    }

    /// Holds the next edit, discard or other command of the draft service before it reads the draft, until
    /// released: for an edit, the window between the gateway reading the draft's approval and the edit's
    /// effect.
    fn hold(&self) -> Hold {
        let hold = Hold::default();
        self.host.held.replace(Some(hold.clone()));
        hold
    }

    /// Holds the next dry run just after its locked source read, until released: the window between the draft
    /// read the run is made from and the run's admission. A dry run waits there for the list of those that an
    /// earlier daemon left behind, which is what waits here.
    async fn hold_dry_run_after_read(&self) -> Hold {
        let listing = Hold::default();
        self.list_held.replace(Some(listing.clone()));
        let control = self.control.clone();
        orrery_base::spawn(async move { control.settle_interrupted_dry_runs(None).await });
        listing.waiting().await;
        // The draft is checked after it was read, and nothing awaits between that and the wait.
        let checked = Rc::new(Cell::new(false));
        self.host.checked.replace(Some(checked.clone()));
        Hold {
            reached: checked,
            released: listing.released,
        }
    }

    /// The approval of the agent's first call, which opened the draft. Answers that draft.
    async fn opened(&self) -> WorkflowDraftView {
        self.turn("open gated").await;
        self.approve(&self.waits(0)).await;
        self.draft().await.expect("the draft")
    }

    async fn draft_of(&self, token: &str) -> Option<WorkflowDraftView> {
        let read = self
            .on
            .daemon
            .call(token, "workflowDrafts.get", json!({ "workflowId": "gated" }));
        WorkflowDraftGetResult::parse(&read.await.unwrap()).unwrap().draft
    }

    /// The owner's draft.
    async fn draft(&self) -> Option<WorkflowDraftView> {
        self.draft_of(&self.on.owner).await
    }

    /// The person discards the draft in the editor and opens a new one, at the same revision.
    async fn replace_draft(&self) {
        let discarded = self
            .call("workflowDrafts.discard", gated(json!({ "expectedRevision": 0 })))
            .await;
        discarded.unwrap();
        tokio::time::sleep(A_MOMENT).await;
        self.call("workflowDrafts.open", gated(json!({}))).await.unwrap();
    }

    fn published(&self) -> String {
        std::fs::read_to_string(self.workspace.join("workflows/gated.yaml")).unwrap()
    }
}

/// `rest`, for the workflow `gated`.
fn gated(mut rest: Json) -> Json {
    rest["workflowId"] = json!("gated");
    rest
}

fn renaming() -> Json {
    gated(json!({ "expectedRevision": 0, "ops": [{ "op": "setWorkflow", "name": RENAMED }] }))
}

fn open_draft() -> Step {
    call("open_workflow_draft", gated(json!({})))
}

fn edit() -> Step {
    call("edit_workflow_draft", renaming())
}

fn dry_run(revision: u64) -> Step {
    let fixtures = json!({ "choices": { "gate": "hold" } });
    call(
        "dry_run_workflow_draft",
        gated(json!({ "expectedRevision": revision, "fixtures": fixtures })),
    )
}

#[track_caller]
fn assert_error(answer: &Json, code: &str) {
    assert_eq!(answer["error"]["code"], code, "{answer}");
}

#[track_caller]
fn assert_message(answer: &Json, part: &str) {
    let message = answer["error"]["message"].as_str().unwrap();
    assert!(message.contains(part), "{message}");
}

#[test]
fn one_approval_opens_the_persons_draft_and_covers_its_edits_review_and_dry_run_nothing_is_published() {
    let _coordinator = coordinator_on();
    local(async {
        let reviewed = gated(json!({ "expectedRevision": 1 }));
        let s = Drafting::playing(vec![
            // Before any approval: open asks; an edit is refused, not asked for.
            vec![open_draft(), edit()],
            // After it: every draft call answers at once, as the person.
            vec![
                open_draft(),
                edit(),
                edit(),
                call("review_workflow_draft", reviewed.clone()),
                dry_run(1),
                call("discard_workflow_draft", reviewed),
            ],
            vec![say("Done.")],
        ])
        .await;
        let tools = s
            .call("coordinator.tools.list", json!({ "threadId": s.thread }))
            .await
            .unwrap();
        let tools = tools["tools"].as_array().unwrap().iter();
        let names: Vec<&str> = tools.map(|tool| tool["name"].as_str().unwrap()).collect();
        for name in ["create", "open", "edit", "review", "dry_run", "discard"] {
            assert!(
                names.contains(&format!("{name}_workflow_draft").as_str()),
                "{name}: {names:?}"
            );
        }
        // Publishing is its own always-asked action (#1892), never one of the draft's covered calls.
        let publishes = names.iter().filter(|name| name.contains("publish"));
        assert_eq!(publishes.collect::<Vec<_>>(), [&"publish_workflow_draft"]);

        s.turn("make the gated workflow's name clearer").await;
        let opened = s.waits(0);
        assert_error(&s.answer(1), "AUTH_FORBIDDEN");
        assert_message(&s.answer(1), "open_workflow_draft");
        // Only the open became an action; nothing was written yet.
        let asked: Vec<String> = s.actions().await.into_iter().map(|action| action.tool).collect();
        assert_eq!(asked, ["open_workflow_draft"]);
        assert_eq!(s.draft().await, None);

        let grant = s.approve(&opened).await;
        assert_includes(&grant, json!({ "status": "executed", "outcome": "ok" }));
        // The draft is the person's own, so it opens in their workflow editor.
        let draft = s.draft().await.unwrap();
        let owner = json!({ "principalId": "laptop", "you": true });
        assert_includes(&draft, gated(json!({ "revision": 0, "owner": owner })));
        assert_eq!(grant["receipt"], format!("workflow-draft:gated@{}", draft.created_at));
        let seen = s.draft_of(&s.on.other).await.unwrap();
        assert_eq!(to_value(&seen.owner), json!({ "principalId": "laptop", "you": false }));

        s.turn("go on").await;
        let prompt = s.script.record(0).prompts.borrow()[1].clone();
        assert!(prompt.contains("their draft of workflow gated"), "{prompt}");
        assert!(
            prompt.contains("now run as the person without asking again"),
            "{prompt}"
        );
        // The re-open answers at once with the draft; the YAML's parsed copy is left out.
        let reopened = s.answer(2);
        assert_includes(&reopened, gated(json!({ "revision": 0, "owner": { "you": true } })));
        assert_eq!(reopened.get("document"), None);
        assert_includes(&s.answer(3), json!({ "revision": 1, "dirty": true }));
        assert!(s.answer(3)["text"].as_str().unwrap().contains(RENAMED));
        // The same revision again is stale: the agent hears CONFIG_STALE and what to do.
        assert_error(&s.answer(4), "CONFIG_STALE");
        assert_message(&s.answer(4), "Open the draft again");
        let review = s.answer(5);
        let expected = json!({ "revision": 1, "baseVersion": "1", "nextVersion": "2", "baseText": GATED });
        assert_includes(&review, expected);
        assert!(review["text"].as_str().unwrap().contains(RENAMED));
        // The dry run's report is readable: its choices, what was never reached; no rendered prompts.
        let dry = s.answer(6);
        assert_includes(&dry["run"]["dryRun"], json!({ "draftRevision": 1 }));
        let report = &dry["report"];
        assert_eq!(report["choices"].as_array().map(Vec::len), Some(1), "{report}");
        assert_includes(&report["choices"][0], json!({ "nodeId": "gate", "choice": "hold" }));
        assert_eq!(report["unreachedNodes"].as_array().map(Vec::len), Some(1), "{report}");
        assert_eq!(report["unreachedNodes"][0]["nodeIds"], json!(["shipped"]));
        assert_eq!(dry.get("simulatedPrompts"), None);
        // Discard is never covered: it asks.
        s.waits(7);

        // Each covered call is journaled with the approval that covered it, and made as the person with
        // via naming it, on the audit record and on the dry run's events.
        let calls = to_value(&s.state().await.tool_calls);
        let results = calls.as_object().unwrap().values();
        let covered: Vec<&Json> = results
            .filter(|call| call["result"].get("coveredBy").is_some())
            .collect();
        let outcomes: Vec<Json> = covered
            .iter()
            .map(|call| json!([call["tool"], call["result"]["outcome"], call["result"].get("code")]))
            .collect();
        let expected = [
            json!(["open_workflow_draft", "ok", null]),
            json!(["edit_workflow_draft", "ok", null]),
            json!(["edit_workflow_draft", "error", "CONFIG_STALE"]),
            json!(["review_workflow_draft", "ok", null]),
            json!(["dry_run_workflow_draft", "ok", null]),
        ];
        assert_eq!(outcomes, expected);
        for call in covered {
            assert_eq!(call["result"]["coveredBy"], grant["id"]);
        }
        let via = json!({ "coordinator": s.thread, "action": grant["id"] });
        let audited = to_value(&*s.on.daemon.audit.records.borrow());
        for operation in ["workflowDrafts.apply", "workflowDrafts.dryRun"] {
            let made = json!({
                "operation": operation,
                "transport": "coordinator",
                "outcome": "succeeded",
                "via": via,
            });
            let mut audited = audited.as_array().unwrap().iter();
            let record = audited.find(|record| {
                ["operation", "transport", "outcome", "via"]
                    .iter()
                    .all(|field| record.get(field) == made.get(field))
            });
            let record = record.unwrap_or_else(|| panic!("no record of {operation}: {audited:?}"));
            assert_eq!(record["actor"]["principal"], "laptop");
        }
        let events = &s.on.daemon.fixture.stores.events;
        let run = events.read(dry["runId"].as_str().unwrap()).await.unwrap();
        let mut run = run.iter().map(to_value);
        let created = run.find(|event| event["type"] == "run.created").expect("the run");
        let actor = json!({ "actor": { "principalId": "laptop", "via": via } });
        assert_includes(&created["payload"], actor);

        // Nothing is published: the workflow file is as it was, and publish was never reached.
        assert_eq!(s.published(), GATED);
        assert!(!s.host.published.get());
        assert_eq!(s.draft().await.unwrap().revision, 1);
    });
}

#[test]
fn an_approval_covers_only_the_draft_it_opened_discarded_and_opened_again_by_hand_it_asks_again() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Drafting::two_turns(vec![edit(), open_draft()]).await;
        s.opened().await;
        // The person discards the draft in the editor and opens a new one.
        s.replace_draft().await;

        s.turn("edit it").await;
        assert_error(&s.answer(1), "AUTH_FORBIDDEN");
        s.waits(2);
        assert_eq!(s.draft().await.unwrap().revision, 0);
    });
}

#[test]
fn a_draft_that_is_another_persons_is_never_covered_and_an_approval_of_it_grants_nothing() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Drafting::two_turns(vec![edit()]).await;
        // Another person already has the workflow's draft: opening it shows theirs, read-only.
        s.on.call_as_other("workflowDrafts.open", gated(json!({})))
            .await
            .unwrap();
        s.turn("open gated").await;
        let approved = s.approve(&s.waits(0)).await;
        assert_includes(&approved, json!({ "status": "executed", "outcome": "ok" }));
        let receipt = approved["receipt"].as_str().unwrap();
        assert!(receipt.starts_with("coordinator:act_"), "{receipt}");
        s.turn("edit it").await;
        assert_error(&s.answer(1), "AUTH_FORBIDDEN");
        assert_eq!(s.draft_of(&s.on.other).await.unwrap().revision, 0);
    });
}

#[test]
fn a_covered_call_is_made_only_while_the_persons_current_credential_may_make_it() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Drafting::two_turns(vec![edit()]).await;
        // The same person, through a credential that may use the coordinator but not write configuration.
        let looker = IssueOptions {
            principal: "laptop".to_owned(),
            permissions: Some(vec![
                Permission::RunsRead,
                Permission::WorkflowsRead,
                Permission::ConfigRead,
                Permission::CoordinatorUse,
            ]),
            scope: Some(unrestricted()),
            ..IssueOptions::default()
        };
        let looker = s.on.daemon.credentials.issue(looker).await.unwrap().token;
        s.opened().await;
        // The next turn runs as a credential of the same person without config.write: the approval does
        // not lend it one, so the edit is not even offered, and the draft is untouched.
        let edit = json!({ "threadId": s.thread, "text": "edit it" });
        s.on.daemon.call(&looker, "coordinator.send", edit).await.unwrap();
        s.settled().await;
        assert_error(&s.answer(1), "NOT_SUPPORTED");
        assert_eq!(s.draft().await.unwrap().revision, 0);
        let calls = to_value(&s.state().await.tool_calls);
        let mut calls = calls.as_object().unwrap().values();
        assert!(calls.all(|call| call["result"].get("coveredBy").is_none()));
    });
}

#[test]
fn a_draft_discarded_and_opened_again_while_the_call_waited_is_not_edited() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Drafting::two_turns(vec![edit()]).await;
        let approved = s.opened().await;
        let hold = s.hold();
        s.send("edit it").await;
        hold.waiting().await;
        // The approval was read and the call dispatched; now the person replaces the draft by hand, at
        // the same revision, before the edit reaches it.
        s.replace_draft().await;
        hold.release();
        s.settled().await;
        assert_error(&s.answer(1), "AUTH_FORBIDDEN");
        let now = s.draft().await.unwrap();
        assert_ne!(now.created_at, approved.created_at);
        assert_eq!((now.revision, now.text.as_str()), (0, GATED));
        // Not covered: the approval made nothing happen to the new draft.
        let result = s.result_of("edit_workflow_draft").await.unwrap();
        assert_includes(&result, json!({ "outcome": "denied", "code": "AUTH_FORBIDDEN" }));
        assert_eq!(result.get("coveredBy"), None);
    });
}

#[test]
fn a_draft_replaced_through_the_editor_after_the_source_read_makes_no_run() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Drafting::two_turns(vec![dry_run(0)]).await;
        let approved = s.opened().await;
        let hold = s.hold_dry_run_after_read().await;
        s.send("dry run it").await;
        hold.waiting().await;
        // The dry run has read the approved draft at revision 0. Now the person replaces it in the
        // editor, at the same revision and with the same text: this thread's draft actions are untouched.
        s.replace_draft().await;
        let now = s.draft().await.unwrap();
        assert_eq!((now.revision, now.text.as_str()), (0, GATED));
        assert_ne!(now.created_at, approved.created_at);
        hold.release();
        s.settled().await;
        assert_error(&s.answer(1), "AUTH_FORBIDDEN");
        let result = s.result_of("dry_run_workflow_draft").await.unwrap();
        assert_includes(&result, json!({ "outcome": "denied", "code": "AUTH_FORBIDDEN" }));
        // No run of any kind was made, dry or not.
        let runs = s.on.daemon.fixture.stores.events.list_runs().await.unwrap();
        assert_eq!(runs, Vec::<String>::new());
        // Nothing is published.
        assert_eq!(s.published(), GATED);
        assert!(!s.host.published.get());
    });
}

#[test]
fn a_draft_edited_through_the_editor_after_the_source_read_makes_no_run_of_the_old_text() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Drafting::two_turns(vec![dry_run(0)]).await;
        s.opened().await;
        let hold = s.hold_dry_run_after_read().await;
        s.send("dry run it").await;
        hold.waiting().await;
        // The same draft, still the approved one, but no longer the revision the dry run read.
        s.call("workflowDrafts.apply", renaming()).await.unwrap();
        hold.release();
        s.settled().await;
        assert_error(&s.answer(1), "CONFIG_STALE");
        let runs = s.on.daemon.fixture.stores.events.list_runs().await.unwrap();
        assert_eq!(runs, Vec::<String>::new());
        assert_eq!(s.draft().await.unwrap().revision, 1);
        assert!(!s.host.published.get());
    });
}

#[test]
fn an_unchanged_draft_is_dry_run_as_before_and_its_lock_is_free_again_once_the_run_is_made() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Drafting::two_turns(vec![dry_run(0)]).await;
        s.opened().await;
        s.turn("dry run it").await;
        let dry = s.answer(1);
        assert_includes(&dry["run"]["dryRun"], json!({ "draftRevision": 0 }));
        let runs = s.on.daemon.fixture.stores.events.list_runs().await.unwrap();
        assert_eq!(json!(runs), json!([dry["runId"]]));
        // The editor is not blocked after the admission.
        s.call("workflowDrafts.apply", renaming()).await.unwrap();
        assert!(!s.host.published.get());
    });
}

#[test]
fn an_approval_the_approvals_in_force_no_longer_offer_mid_call_writes_nothing() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Drafting::two_turns(vec![edit()]).await;
        s.opened().await;
        let hold = s.hold();
        s.send("edit it").await;
        hold.waiting().await;
        s.section.borrow_mut().approvals = Some(denying_changes());
        hold.release();
        s.settled().await;
        assert_error(&s.answer(1), "AUTH_FORBIDDEN");
        let now = s.draft().await.unwrap();
        assert_eq!((now.revision, now.text.as_str()), (0, GATED));
        let result = s.result_of("edit_workflow_draft").await.unwrap();
        assert_eq!(result["outcome"], "denied");
    });
}

#[test]
fn a_turn_that_ended_while_the_call_waited_makes_no_edit() {
    let _coordinator = coordinator_on();
    local(async {
        let s = Drafting::two_turns(vec![edit()]).await;
        s.opened().await;
        let hold = s.hold();
        let turn = s.send("edit it").await;
        hold.waiting().await;
        // The person cancels the turn; it ends once the agent stops, which waits for its call.
        let cancelling = s.call(
            "coordinator.cancelTurn",
            json!({ "threadId": s.thread, "turnId": turn }),
        );
        // The held edit reaches the draft only now, after its turn was cancelled: it is refused there.
        let releasing = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            hold.release();
        };
        let (cancelled, ()) = tokio::join!(cancelling, releasing);
        cancelled.unwrap();
        s.settled().await;
        let now = s.draft().await.unwrap();
        assert_eq!((now.revision, now.text.as_str()), (0, GATED));
        let result = s.result_of("edit_workflow_draft").await.unwrap();
        assert_includes(&result, json!({ "outcome": "error", "code": "turn-ended" }));
        assert_eq!(result.get("coveredBy"), None);
    });
}

#[test]
fn a_discard_that_starts_while_a_covered_edit_waits_ends_the_approval_under_it_the_edit_is_not_made() {
    let _coordinator = coordinator_on();
    local(async {
        let discard = call("discard_workflow_draft", gated(json!({ "expectedRevision": 0 })));
        let s = Drafting::two_turns(vec![discard, edit()]).await;
        s.opened().await;
        let edit = s.hold();
        s.send("tidy up").await;
        edit.waiting().await;
        let discard = s.action(&s.waits(1)).await;
        assert_eq!(discard.tool, "discard_workflow_draft");
        assert_eq!(to_value(&discard.status), json!("proposed"));
        // The person approves the discard; it starts, and is held before it touches the draft.
        let unlink = s.hold();
        let meanwhile = async {
            unlink.waiting().await;
            // The edit reaches the draft first, which is still there and still the approved one: but the
            // approval it read has ended, so it is refused, not written.
            edit.release();
            let refused = loop {
                if let Some(result) = s.result_of("edit_workflow_draft").await {
                    break result;
                }
                tokio::time::sleep(A_MOMENT).await;
            };
            assert_includes(&refused, json!({ "outcome": "denied", "code": "AUTH_FORBIDDEN" }));
            assert_eq!(s.draft().await.unwrap().revision, 0);
            unlink.release();
        };
        let (decided, ()) = tokio::join!(s.approve(&discard.id), meanwhile);
        s.settled().await;
        assert_includes(&decided, json!({ "status": "executed", "outcome": "ok" }));
        assert_eq!(s.draft().await, None);
    });
}
