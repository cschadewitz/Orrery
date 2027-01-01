//! One-off workflows for the coordinator (#2442, #2445; incubating flag `one-off-workflows`), through
//! the real daemon, transport, gateway and guard with the scripted stand-in agent: a check answers
//! every problem and writes nothing; a proposal is one card holding the daemon's own reading of the
//! graph; approving it starts that graph once, and only while everything the card showed still holds.
//! The start (#2444) is a stand-in here. Synthetic credentials.
//!
//! From packages/daemon/test/coordinator-one-off-2445.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_auth::Permission;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::PresetName;
use orrery_base::{Clock, FakeClock, Json, OrreryError, Result, json, system_clock};
use orrery_contracts::agents::AgentRegistry;
use orrery_coordinator::gateway::{
    ActionApproval, CoordinatorApprovals, CoordinatorMandateLimits, ReadApproval, coordinator_digest,
};
use orrery_coordinator::one_off::{CoordinatorOneOffSource, OneOffStartRefused, StartOneOff, one_off_shell};
use orrery_coordinator::one_off_start::{OneOffStartAnswer, OneOffStartInput};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{OneOffCheckContext, WorkflowRegistry, workflow_revision};
use orrery_guards::permissions::permission_policy_path;
use orrery_hosts::LocalHost;
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_model::{AgentSpec, LocalHost as LocalSpec, ONE_OFF_GRAPH_FORMAT, OrreryConfig, WorkflowDefinition};
use orrery_protocol::generated::coordinator::{CoordinatorActionDetailView, CoordinatorActionsListResult};
use orrery_protocol::one_off::OneOffShell;
use orrery_protocol::one_off_card::one_off_card_refusal;
use orrery_protocol::{CheckOneOffWorkflowResult, CoordinatorOneOffActionArgs, OPERATOR_TOOLS};
use orrery_run::generation::{GenerationMaterial, GenerationSnapshot};
use orrery_schema::Parse;
use orrery_store::{CoordinatorJournalOptions, InMemoryCoordinatorJournal};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

use crate::coordinated::{Coordinated, Service};
use crate::scripted::{ScriptedCoordinator, Step, call, say};
use crate::support::assert_includes;

fn both_on() -> OnlyFeatures {
    only_features(&["coordinator", "one-off-workflows"])
}

const CHECK: &str = "check_one_off_workflow";
const RUN: &str = "run_one_off_workflow";

/* ---- what is published ---- */

fn spec(raw: Json) -> AgentSpec {
    let mut whole = json!({ "command": "agent" });
    for (name, value) in raw.as_object().unwrap() {
        whole[name] = value.clone();
    }
    AgentSpec::parse(&whole).unwrap()
}

fn published(id: &str, version: &str, step: Json) -> WorkflowDefinition {
    let definition = json!({
        "id": id,
        "name": format!("The {id}"),
        "version": version,
        "start": "start",
        "nodes": { "start": { "type": "start" }, "step": step, "end": { "type": "end" } },
        "edges": [{ "from": "start", "to": "step" }, { "from": "step", "to": "end" }],
    });
    WorkflowDefinition::parse(&definition).unwrap()
}

fn inner() -> WorkflowDefinition {
    published(
        "inner",
        "1",
        json!({ "type": "agent", "agent": "asks", "prompt": "Lint it." }),
    )
}

fn suite() -> WorkflowDefinition {
    published("suite", "3", json!({ "type": "subworkflow", "workflow": "inner" }))
}

/// One configuration generation, built by hand.
pub struct Generation {
    id: &'static str,
    suite: WorkflowDefinition,
    /// The default model of the agent `asks`.
    model: Option<&'static str>,
    /// The body of the template `tone`.
    tone: String,
}

impl Default for Generation {
    fn default() -> Self {
        Generation {
            id: "generation-1",
            suite: suite(),
            model: None,
            tone: "Be brief.".to_owned(),
        }
    }
}

impl Generation {
    pub fn material(self) -> Rc<GenerationMaterial> {
        let agents = AgentRegistry::default();
        let host = LocalHost::new(LocalSpec::new("local".to_owned()));
        agents.add_host(Rc::new(host)).unwrap();
        let mut asks = spec(json!({ "id": "asks", "driver": "claude-agent-sdk", "roles": ["reviewer"] }));
        asks.default_model = self.model.map(str::to_owned);
        agents.add_agent(asks).unwrap();
        let open = json!({ "id": "open", "permissions": { "default": "allow" } });
        agents.add_agent(spec(open)).unwrap();
        let mut templates = TemplateRegistry::default();
        for source in [
            "---\nid: review\n---\nReview {{ vars.area }}.\n{{> tone }}".to_owned(),
            format!("---\nid: tone\n---\n{}", self.tone),
        ] {
            templates.register_source(&source, None).unwrap();
        }
        let mut workflows = WorkflowRegistry::default();
        workflows.register(inner()).register(self.suite);
        Rc::new(GenerationMaterial {
            snapshot: Rc::new(GenerationSnapshot {
                id: self.id.to_owned(),
                saved_revision: String::new(),
                config: OrreryConfig::parse(&json!({})).unwrap(),
                workflows: Vec::new(),
                workflow_definitions: None,
                templates: Vec::new(),
                workspace_inputs: None,
                runtime_binding: None,
                runtime_fingerprint: None,
                runtime_bootstrap_bound: None,
                runtime_hosts: None,
                effective_agents: None,
                effective_roles: None,
                plugin_restoration: None,
            }),
            agents: Rc::new(agents),
            workflows: Rc::new(workflows),
            templates: Rc::new(templates),
            executors: None,
        })
    }
}

/// What a graph is checked against in `material`: what exists, and nothing else.
pub fn context(material: &Rc<GenerationMaterial>) -> OneOffCheckContext<'static> {
    let [workflows, templates, agents] = std::array::from_fn(|_| material.clone());
    OneOffCheckContext::new(
        move |id| workflows.workflows.get(id).ok().cloned(),
        move |id| templates.templates.has(id),
        move |selector| agents.agents.can_resolve(selector),
    )
}

/* ---- what the agent writes ---- */

fn graph() -> Json {
    json!({
        "start": "start",
        "inputSchema": { "fields": { "area": { "type": "string", "required": true } } },
        "nodes": {
            "start": { "type": "start" },
            "write": { "type": "agent", "agent": "open", "prompt": "Write it under {{ vars.area }}." },
            "read": { "type": "agent", "agent": { "role": "reviewer" }, "template": "review" },
            "keep": { "type": "gate", "question": "Keep it?" },
            "suite": { "type": "subworkflow", "workflow": "suite" },
            "end": { "type": "end" },
        },
        "edges": [
            { "from": "start", "to": "write" },
            { "from": "write", "to": "read" },
            { "from": "read", "to": "keep" },
            { "from": "keep", "to": "suite" },
            { "from": "suite", "to": "end" },
        ],
    })
}

fn bad_graph() -> Json {
    let mut graph = graph();
    graph["nodes"]["write"] = json!({ "type": "agent", "agent": "nobody", "prompt": "x" });
    graph
}

fn args() -> Json {
    json!({ "task": "Add a CSV export", "graph": graph(), "inputs": { "area": "src/runs" } })
}

/// The same with `field` set to `value`.
fn args_with(field: &str, value: Json) -> Json {
    let mut args = args();
    args[field] = value;
    args
}

fn propose() -> Vec<Step> {
    vec![call(RUN, args()), say("Approve it to start.")]
}

/* ---- the daemon ---- */

/// Read by the daemon afresh at every check, so a test can change it.
struct Live {
    material: RefCell<Rc<GenerationMaterial>>,
    run: Cell<ActionApproval>,
    started: RefCell<Vec<OneOffStartInput>>,
}

impl Live {
    fn publish(&self, generation: Generation) {
        self.material.replace(generation.material());
    }
}

type Start = Rc<dyn Fn(OneOffStartInput) -> Result<OneOffStartAnswer>>;

struct Given {
    /// What starts an approved graph; `None` when nothing can.
    start: Option<Start>,
    clock: Rc<dyn Clock>,
    one_off_max_turns: Option<i64>,
    /// The owner's grants instead of the preset's.
    permissions: Option<Vec<Permission>>,
    live: Rc<Live>,
}

impl Default for Given {
    fn default() -> Self {
        let live = Rc::new(Live {
            material: RefCell::new(Generation::default().material()),
            run: Cell::new(ActionApproval::Ask),
            started: RefCell::default(),
        });
        let starts = live.clone();
        Given {
            start: Some(Rc::new(move |input| {
                (input.check)()?;
                starts.started.borrow_mut().push(input);
                Ok(started("run_one", "op_one"))
            })),
            clock: system_clock(),
            one_off_max_turns: None,
            permissions: None,
            live,
        }
    }
}

pub fn started(run_id: &str, operation_id: &str) -> OneOffStartAnswer {
    OneOffStartAnswer::Started {
        run_id: run_id.to_owned(),
        operation_id: operation_id.to_owned(),
    }
}

struct OneOffs {
    on: Coordinated,
    script: Rc<ScriptedCoordinator>,
    live: Rc<Live>,
    dir: TempWorkspace,
    thread_id: String,
}

impl OneOffs {
    async fn start(turns: Vec<Vec<Step>>) -> Self {
        Self::with(turns, Given::default()).await
    }

    async fn with(turns: Vec<Vec<Step>>, given: Given) -> Self {
        let dir = TempWorkspace::new();
        let mut service = Service::playing(turns);
        service.journal = Rc::new(InMemoryCoordinatorJournal::in_memory(CoordinatorJournalOptions {
            clock: Some(given.clock.clone()),
            ..CoordinatorJournalOptions::default()
        }));
        service.clock = given.clock;
        service.section.service.one_off_max_turns = given.one_off_max_turns;
        service.section.service.mandates = Some(CoordinatorMandateLimits {
            max_actions: 20,
            max_hours: 24,
        });
        let (section, live) = (service.section.clone(), given.live.clone());
        let one_off = CoordinatorOneOffSource {
            material: {
                let live = live.clone();
                Rc::new(move || live.material.borrow().clone())
            },
            context: Rc::new(context),
            permission_files: vec![permission_policy_path(dir.path().to_str().unwrap())],
            start: given.start.map(|start| -> StartOneOff {
                Rc::new(move |input| {
                    let start = start.clone();
                    Box::pin(async move { start(input) })
                })
            }),
        };
        service.with = Some(Box::new(move |source| {
            source.one_off = Some(one_off);
            source.config = Rc::new(move || {
                let mut section = section.clone();
                section.approvals = Some(CoordinatorApprovals {
                    read: ReadApproval::Allow,
                    message: Some(ActionApproval::Ask),
                    mutate: Some(ActionApproval::Ask),
                    run: Some(live.run.get()),
                });
                Some(section)
            });
        }));
        let script = service.script.clone();
        let mut on = Coordinated::start(service).await;
        if let Some(permissions) = given.permissions {
            let options = IssueOptions {
                principal: "laptop".to_owned(),
                preset: Some(PresetName::Owner),
                permissions: Some(permissions),
                ..IssueOptions::default()
            };
            on.owner = on.daemon.credentials.issue(options).await.unwrap().token;
        }
        let thread_id = on.open().await;
        OneOffs {
            on,
            script,
            live: given.live,
            dir,
            thread_id,
        }
    }

    async fn ok(&self, method: &str, params: Json) -> Json {
        let answer = self.on.call(method, params).await;
        answer.unwrap_or_else(|error| panic!("{method}: {error:?}"))
    }

    async fn turn(&self, text: &str) {
        self.on.turn(&self.thread_id, text).await;
    }

    async fn actions(&self) -> Vec<CoordinatorActionDetailView> {
        let listed = self.ok("coordinator.actions.list", json!({ "threadId": self.thread_id }));
        CoordinatorActionsListResult::parse(&listed.await).unwrap().actions
    }

    /// Decides the first action. Answers it as it came out.
    async fn decide(&self, decision: &str) -> Json {
        let action = self.actions().await.remove(0);
        let mut params = json!({ "threadId": self.thread_id, "actionId": action.id, "decision": decision });
        if decision == "approve" {
            params["argsDigest"] = json!(action.args_digest);
        }
        let decided = self.on.call("coordinator.actions.decide", params).await;
        decided.map_or(Json::Null, |mut decided| decided["action"].take())
    }

    /// What the agent was answered for its `n`th call.
    fn said(&self, n: usize) -> String {
        let records = self.script.records.borrow();
        let mut answers = records.iter().flat_map(|record| record.answers());
        answers.nth(n).expect("the call")
    }

    /// The same, parsed.
    fn answer(&self, n: usize) -> Json {
        parse(&self.said(n)).unwrap()
    }

    fn last_prompt(&self) -> String {
        let records = self.script.records.borrow();
        let prompts = records.iter().flat_map(|record| record.prompts.borrow().clone());
        prompts.last().expect("a prompt")
    }

    async fn listed(&self) -> Vec<Json> {
        let listed = self.ok("coordinator.tools.list", json!({ "threadId": self.thread_id }));
        match listed.await["tools"].take() {
            Json::Array(tools) => tools,
            other => panic!("no tools: {other}"),
        }
    }

    /// The names of the one-off tools it is offered.
    async fn tools(&self) -> Vec<String> {
        let tools = self.listed().await;
        let names = tools.iter().map(|tool| tool["name"].as_str().unwrap());
        names
            .filter(|name| name.contains("one_off"))
            .map(str::to_owned)
            .collect()
    }

    fn started(&self) -> usize {
        self.live.started.borrow().len()
    }

    async fn close(self) {
        self.on.daemon.close().await;
    }
}

fn permissions() -> Vec<Permission> {
    vec![
        Permission::CoordinatorUse,
        Permission::ConfigRead,
        Permission::ConfigWrite,
        Permission::RunsRead,
        Permission::RunsStart,
    ]
}

/* ---- which coordinators are offered the tools ---- */

#[test]
fn offers_both_and_neither_is_in_the_registry_an_outside_client_reads() {
    local(async {
        let _on = both_on();
        let s = OneOffs::start(Vec::new()).await;
        let tools = s.listed().await;
        let one_off = |tool: &&Json| tool["name"].as_str().unwrap().contains("one_off");
        let offered: Vec<_> = tools
            .iter()
            .filter(one_off)
            .map(|tool| [tool["name"].as_str().unwrap(), tool["effect"].as_str().unwrap()])
            .collect();
        assert_eq!(offered, [[CHECK, "read"], [RUN, "run"]]);
        // The format the real-model test measured (#2441), word for word.
        let check = tools.iter().find(one_off).unwrap();
        assert!(check["description"].as_str().unwrap().contains(ONE_OFF_GRAPH_FORMAT));
        assert!(OPERATOR_TOOLS.iter().all(|tool| !tool.name.contains("one_off")));
        let mandate = tools.iter().find(|tool| tool["name"] == json!("request_mandate"));
        let mandate = mandate.expect("a mandate can be asked for");
        assert!(!stringify(&mandate["inputSchema"]).contains("one_off"));
        s.close().await;
    });
}

#[test]
fn offers_neither_with_the_flag_off() {
    local(async {
        let _on = only_features(&["coordinator"]);
        let s = OneOffs::start(vec![vec![call(CHECK, json!({ "graph": graph() })), say("No.")]]).await;
        assert_eq!(s.tools().await, [""; 0]);
        s.turn("check it").await;
        assert!(s.said(0).contains("no tool check_one_off_workflow"), "{}", s.said(0));
        s.close().await;
    });
}

#[test]
fn offers_only_the_check_when_nothing_can_start_one_or_runs_are_denied() {
    local(async {
        let _on = both_on();
        let given = Given {
            start: None,
            ..Given::default()
        };
        let s = OneOffs::with(Vec::new(), given).await;
        assert_eq!(s.tools().await, [CHECK]);
        s.close().await;
        let denied = Given::default();
        denied.live.run.set(ActionApproval::Deny);
        let s = OneOffs::with(Vec::new(), denied).await;
        assert_eq!(s.tools().await, [CHECK]);
        s.close().await;
    });
}

#[test]
fn needs_every_grant_that_writing_and_starting_any_workflow_takes() {
    local(async {
        let _on = both_on();
        let offered = async |permissions: Vec<Permission>| {
            let given = Given {
                permissions: Some(permissions),
                ..Given::default()
            };
            let s = OneOffs::with(Vec::new(), given).await;
            let tools = s.tools().await;
            s.close().await;
            tools
        };
        assert_eq!(offered(permissions()).await, [CHECK, RUN]);
        for missing in [Permission::ConfigRead, Permission::ConfigWrite, Permission::RunsStart] {
            let mut rest = permissions();
            rest.retain(|permission| *permission != missing);
            assert_eq!(offered(rest).await, [""; 0], "{missing:?}");
        }
    });
}

/* ---- check_one_off_workflow ---- */

#[test]
fn answers_the_guards_of_a_valid_graph_and_proposes_nothing() {
    local(async {
        let _on = both_on();
        let checks = call(CHECK, json!({ "graph": graph(), "inputs": args()["inputs"] }));
        let s = OneOffs::start(vec![vec![checks, say("Fine.")]]).await;
        s.turn("check it").await;
        let result = CheckOneOffWorkflowResult::parse(&s.answer(0)).unwrap();
        assert!(result.validation.ok);
        assert_eq!(result.validation.errors, []);
        let guards = result.guards.expect("the guards");
        assert!(guards.graph_revision.starts_with("sha256:"));
        assert_eq!(guards.config_generation, "generation-1");
        assert_eq!(s.actions().await, []);
        assert_eq!(s.started(), 0);
        s.close().await;
    });
}

#[test]
fn names_every_problem_and_its_place_and_gives_no_guards() {
    local(async {
        let _on = both_on();
        let checks = call(CHECK, json!({ "graph": bad_graph(), "inputs": {} }));
        let s = OneOffs::start(vec![vec![checks, say("Not yet.")]]).await;
        s.turn("check it").await;
        let result = CheckOneOffWorkflowResult::parse(&s.answer(0)).unwrap();
        assert!(!result.validation.ok);
        let said_of = |start: &str| {
            result
                .validation
                .errors
                .iter()
                .any(|error| error.path.starts_with(start))
        };
        assert!(said_of("graph.nodes.write") && said_of("inputs"), "{result:?}");
        assert_eq!(result.guards, None);
        s.close().await;
    });
}

/* ---- run_one_off_workflow ---- */

#[test]
fn is_one_card_with_the_daemons_reading_of_everything_that_would_run() {
    local(async {
        let _on = both_on();
        let given = Given {
            one_off_max_turns: Some(12),
            ..Given::default()
        };
        let s = OneOffs::with(vec![propose()], given).await;
        s.turn("add an export").await;
        assert_includes(&s.answer(0), json!({ "waiting": true }));
        let card = s.actions().await.remove(0);
        assert_includes(&card, json!({ "tool": RUN, "effect": "run", "status": "proposed" }));
        let stored = to_value(&card.args);
        let checked = CoordinatorOneOffActionArgs::parse(&stored).unwrap().checked;
        assert_includes(&stored, args());
        assert!(checked.graph_revision.starts_with("sha256:"));
        let text = &checked.agents[1].template.as_ref().expect("the template").text;
        assert_eq!(
            text.as_str(),
            "Review {{ vars.area }}.\n{{> tone }}\n\n--- included template: tone ---\nBe brief."
        );
        assert_eq!(
            to_value(&checked),
            json!({
                "graphRevision": checked.graph_revision,
                "configGeneration": "generation-1",
                "turnLimit": { "max": 12 },
                "agents": [
                    { "path": "graph.nodes.write", "agentId": "open", "hostId": "local", "shell": "any" },
                    {
                        "path": "graph.nodes.read",
                        "agentId": "asks",
                        "hostId": "local",
                        "shell": "none",
                        "template": { "id": "review", "text": text },
                    },
                ],
                "questions": [{ "path": "graph.nodes.keep", "automatic": null }],
                "runs": [{ "path": "graph.nodes.suite.workflow", "id": "suite" }],
                "workflows": [
                    {
                        "id": "suite",
                        "name": "The suite",
                        "version": "3",
                        "revision": workflow_revision(&suite()),
                        "agents": [],
                        "questions": [],
                        "runs": ["inner"],
                        "extras": [],
                    },
                    {
                        "id": "inner",
                        "name": "The inner",
                        "version": "1",
                        "revision": workflow_revision(&inner()),
                        "agents": [{
                            "path": "workflow(inner).nodes.step",
                            "agentId": "asks",
                            "hostId": "local",
                            "shell": "none",
                        }],
                        "questions": [],
                        "runs": [],
                        "extras": [],
                    },
                ],
            })
        );
        assert_eq!(one_off_card_refusal(&stored), None);
        // The digest a person approves covers the graph, the inputs, the limit and the generation.
        assert_eq!(card.args_digest, coordinator_digest(&stored));
        assert_eq!(s.started(), 0);
        s.close().await;
    });
}

#[test]
fn starts_exactly_that_graph_once_as_the_person_and_tells_the_agent_the_run() {
    local(async {
        let _on = both_on();
        let s = OneOffs::start(vec![propose(), vec![say("It runs.")]]).await;
        s.turn("add an export").await;
        let card = s.actions().await.remove(0);
        let executed = json!({ "status": "executed", "outcome": "ok", "receipt": "run_one" });
        assert_includes(&s.decide("approve").await, executed);
        assert_eq!(s.started(), 1);
        let checked = CoordinatorOneOffActionArgs::parse(&to_value(&card.args))
            .unwrap()
            .checked;
        {
            let started = s.live.started.borrow();
            let input = &started[0];
            let asked = json!({ "task": input.task, "graph": input.graph, "inputs": input.inputs });
            assert_eq!(asked, args());
            assert_eq!(input.turn_limit.max, 30);
            assert_eq!(input.graph_revision, checked.graph_revision);
            assert_eq!(input.config_generation, "generation-1");
            let workflows = input.workflows.iter();
            let workflows: Vec<_> = workflows.map(|of| (&*of.id, &*of.version, &*of.revision)).collect();
            let (suite, inner) = (workflow_revision(&suite()), workflow_revision(&inner()));
            assert_eq!(workflows, [("suite", "3", &*suite), ("inner", "1", &*inner)]);
            assert_eq!(input.approver.principal_id, "laptop");
            assert_eq!([&input.via.coordinator, &input.via.action], [&s.thread_id, &card.id]);
        }
        s.decide("approve").await;
        assert_eq!(s.started(), 1);
        s.turn("how did it go?").await;
        assert!(s.last_prompt().contains("run run_one"), "{}", s.last_prompt());
        s.close().await;
    });
}

#[test]
fn answers_an_invalid_graph_to_the_agent_and_never_raises_a_card() {
    local(async {
        let _on = both_on();
        let s = OneOffs::start(vec![
            vec![call(RUN, args_with("graph", bad_graph())), say("I will fix it.")],
            vec![call(RUN, args_with("checked", json!({ "shell": "none" }))), say("No.")],
        ])
        .await;
        s.turn("add an export").await;
        let answer = s.answer(0);
        assert_eq!(answer["error"]["code"], json!("WORKFLOW_INVALID"));
        let message = answer["error"]["message"].as_str().unwrap();
        assert!(message.contains("graph.nodes.write"), "{message}");
        // The daemon's reading is never the agent's to supply.
        s.turn("again").await;
        assert_eq!(s.answer(1)["error"]["code"], json!("PROTOCOL_MESSAGE"));
        assert_eq!(s.actions().await, []);
        s.close().await;
    });
}

#[test]
fn refuses_a_graph_that_is_over_the_action_limit_only_with_its_reading_added() {
    local(async {
        let _on = both_on();
        let s = OneOffs::start(vec![propose()]).await;
        s.live.publish(Generation {
            tone: "Be brief. ".repeat(7000),
            ..Generation::default()
        });
        s.turn("add an export").await;
        assert!(s.said(0).contains("over the 64 KiB"), "{}", s.said(0));
        assert_eq!(s.actions().await, []);
        s.close().await;
    });
}

#[test]
fn refuses_a_graph_its_card_cannot_show_whole_with_the_reason_and_raises_no_card() {
    local(async {
        let _on = both_on();
        // Valid to run, but two of its branches have one path, so the card cannot tell which was checked.
        let suite = json!({ "workflow": "suite" });
        let inner = json!({
            "start": "start",
            "nodes": {
                "start": { "type": "start" },
                "fan": { "type": "parallel", "branches": { "b": suite } },
                "end": { "type": "end" },
            },
            "edges": [{ "from": "start", "to": "fan" }, { "from": "fan", "to": "end" }],
        });
        let mut graph = graph();
        graph["nodes"]["suite"] = json!({
            "type": "parallel",
            "branches": { "a": { "graph": inner }, "a.graph.nodes.fan.branches.b": suite },
        });
        let check = json!({ "graph": graph, "inputs": args()["inputs"] });
        let s = OneOffs::start(vec![
            vec![call(CHECK, check), say("It is valid.")],
            vec![call(RUN, args_with("graph", graph)), say("I will rewrite it.")],
        ])
        .await;
        s.turn("add an export").await;
        assert_includes(&s.answer(0), json!({ "validation": { "ok": true } }));
        s.turn("run it").await;
        let answer = s.answer(1);
        assert_eq!(answer["error"]["code"], json!("WORKFLOW_INVALID"));
        let message = answer["error"]["message"].as_str().unwrap();
        assert!(message.contains("names one step twice"), "{message}");
        assert_eq!(s.actions().await, []);
        assert_eq!(s.started(), 0);
        s.close().await;
    });
}

#[test]
fn starts_nothing_when_it_is_denied() {
    local(async {
        let _on = both_on();
        let s = OneOffs::start(vec![propose()]).await;
        s.turn("add an export").await;
        s.decide("deny").await;
        assert_includes(&s.actions().await[0], json!({ "status": "denied" }));
        assert_eq!(s.started(), 0);
        s.close().await;
    });
}

#[test]
fn starts_nothing_once_anything_the_card_showed_has_changed() {
    type Change = fn(&OneOffs);
    let changes: [(&str, Change); 4] = [
        ("the configuration generation", |s| {
            s.live.publish(Generation {
                id: "generation-2",
                ..Generation::default()
            });
        }),
        ("a published workflow", |s| {
            let other = json!({ "type": "agent", "agent": "open", "prompt": "Something else." });
            s.live.publish(Generation {
                suite: published("suite", "3", other),
                ..Generation::default()
            });
        }),
        ("an agent's model", |s| {
            s.live.publish(Generation {
                model: Some("another"),
                ..Generation::default()
            });
        }),
        ("an agent's saved permissions", |s| {
            let rule = json!({ "match": { "kind": "execute" }, "decision": "allow" });
            let saved = json!({ "version": 1, "agents": { "asks": [rule] } });
            let file = permission_policy_path(s.dir.path().to_str().unwrap());
            std::fs::write(file, stringify(&saved)).unwrap();
        }),
    ];
    local(async {
        let _on = both_on();
        for (what, change) in changes {
            let s = OneOffs::start(vec![propose(), vec![say("I will propose it again.")]]).await;
            s.turn("add an export").await;
            change(&s);
            let refused = json!({ "outcome": "failed", "code": "ONE_OFF_CHANGED", "attempted": false });
            assert_includes(&s.decide("approve").await, refused);
            assert_eq!(s.started(), 0, "{what}");
            s.close().await;
        }
    });
}

#[test]
fn starts_nothing_when_the_approval_lapses_or_the_grant_goes_before_the_first_write() {
    local(async {
        let _on = both_on();
        // 2026-12-25T00:00:00Z.
        let clock = FakeClock::at(1_798_156_800_000);
        let slow = clock.clone();
        let given = Given {
            clock: Rc::new(clock),
            start: Some(Rc::new(move |input| {
                slow.advance(6 * 60_000);
                (input.check)()?;
                Ok(started("run_late", "op_late"))
            })),
            ..Given::default()
        };
        let s = OneOffs::with(vec![propose()], given).await;
        s.turn("add an export").await;
        let lapsed = json!({ "outcome": "failed", "code": "lapsed", "attempted": false });
        assert_includes(&s.decide("approve").await, lapsed);
        s.close().await;

        let mut given = Given::default();
        let live = given.live.clone();
        given.start = Some(Rc::new(move |input| {
            live.run.set(ActionApproval::Deny);
            (input.check)()?;
            Ok(started("run_late", "op_late"))
        }));
        let s = OneOffs::with(vec![propose()], given).await;
        s.turn("add an export").await;
        let cut = json!({ "outcome": "failed", "code": "AUTH_FORBIDDEN", "attempted": false });
        assert_includes(&s.decide("approve").await, cut);
        s.close().await;
    });
}

#[test]
fn records_a_refused_start_as_failed_and_an_unconfirmed_or_broken_one_as_unknown() {
    let outcomes: [(fn() -> Result<OneOffStartAnswer>, Json); 4] = [
        (
            || {
                Ok(OneOffStartAnswer::Refused {
                    code: "LIMIT_EXCEEDED".to_owned(),
                    message: "busy".to_owned(),
                })
            },
            json!({ "outcome": "failed", "code": "LIMIT_EXCEEDED", "attempted": false }),
        ),
        (
            || {
                Ok(OneOffStartAnswer::Unknown {
                    message: "cut off".to_owned(),
                    operation_id: None,
                    run_id: Some("run_maybe".to_owned()),
                })
            },
            json!({ "outcome": "unknown", "code": "unconfirmed" }),
        ),
        (
            || Err(OrreryError::plain("disk")),
            json!({ "outcome": "unknown", "code": "unconfirmed" }),
        ),
        (
            || Err(OneOffStartRefused::error("lapsed", "late")),
            json!({ "outcome": "failed", "code": "lapsed", "attempted": false }),
        ),
    ];
    local(async {
        let _on = both_on();
        for (answer, expected) in outcomes {
            let given = Given {
                start: Some(Rc::new(move |_| answer())),
                ..Given::default()
            };
            let s = OneOffs::with(vec![propose()], given).await;
            s.turn("add an export").await;
            assert_includes(&s.decide("approve").await, expected);
            s.close().await;
        }
    });
}

/* ---- whether an agent may run commands without asking ---- */

#[test]
fn says_whether_an_agent_may_run_commands_without_asking() {
    use OneOffShell::{Any, None, Some, Unknown};
    let sdk = |permissions: Json| json!({ "id": "a", "driver": "claude-agent-sdk", "permissions": permissions });
    let rules = |rules: Json| json!({ "rules": rules });
    let allow = |given: Json| json!({ "match": given, "decision": "allow" });
    let npm_test = || json!({ "kind": "execute", "titlePattern": "^npm test$" });
    let hooked = |permissions: Json| json!({ "id": "a", "nativeToolHook": "experimental", "permissions": permissions });
    let cases = [
        ("no rules: every command asks", sdk(json!({})), None),
        ("default allow", sdk(json!({ "default": "allow" })), Any),
        (
            "every command allowed",
            sdk(rules(json!([allow(json!({ "kind": "execute" }))]))),
            Any,
        ),
        (
            "a rule for any kind of call",
            sdk(rules(json!([allow(json!({}))]))),
            Any,
        ),
        (
            "unclassified calls, which may be commands",
            sdk(rules(json!([allow(json!({ "kind": "other" }))]))),
            Any,
        ),
        (
            "a place does not limit what a command does",
            sdk(rules(json!([allow(
                json!({ "kind": "execute", "scope": "workspace" })
            )]))),
            Any,
        ),
        ("certain commands", sdk(rules(json!([allow(npm_test())]))), Some),
        (
            "a pattern that matches everything",
            sdk(rules(json!([allow(
                json!({ "kind": "execute", "titlePattern": ".*" })
            )]))),
            Any,
        ),
        (
            "a rule about edits",
            sdk(rules(json!([allow(json!({ "kind": "edit" }))]))),
            None,
        ),
        (
            "an earlier ask for every command",
            sdk(rules(json!([
                { "match": { "kind": "execute" }, "decision": "ask" },
                allow(json!({ "kind": "execute" })),
            ]))),
            None,
        ),
        (
            "a command rule turns every allow into an ask",
            sdk(rules(json!([
                { "match": { "kind": "execute", "command": "git push" }, "decision": "deny" },
                allow(json!({ "kind": "edit" })),
            ]))),
            None,
        ),
        ("an ACP agent may allow more itself", json!({ "id": "a" }), Unknown),
        ("an ACP agent that only opted into the hook", hooked(json!({})), Unknown),
        (
            "an ACP agent with the hook and a narrow rule",
            hooked(rules(json!([allow(npm_test())]))),
            Unknown,
        ),
        (
            "an ACP agent allowed everything",
            json!({ "id": "a", "permissions": { "default": "allow" } }),
            Any,
        ),
        (
            "Codex app-server runs commands in its sandbox",
            json!({ "id": "a", "command": "codex", "driver": "codex-app-server" }),
            Any,
        ),
        (
            "another daemon's agents",
            json!({ "id": "a", "type": "orrery-daemon", "command": "", "profile": "box", "workflow": "w" }),
            Unknown,
        ),
    ];
    local(async {
        for (what, agent, expected) in cases {
            assert_eq!(one_off_shell(&spec(agent), &[]).await.unwrap(), expected, "{what}");
        }
    });
}

#[test]
fn is_unknown_when_the_saved_permissions_cannot_be_read() {
    local(async {
        let dir = TempWorkspace::new();
        let file = permission_policy_path(dir.path().to_str().unwrap());
        std::fs::write(&file, "not json").unwrap();
        let agent = spec(json!({ "id": "a", "driver": "claude-agent-sdk" }));
        assert_eq!(one_off_shell(&agent, &[file]).await.unwrap(), OneOffShell::Unknown);
    });
}
