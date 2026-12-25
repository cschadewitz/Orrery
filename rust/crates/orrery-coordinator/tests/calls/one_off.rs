//! One-off workflows for the coordinator (#2445) against the TypeScript, over made-up agents, templates
//! and published workflows (rust/vectors/coordinator/one-off.rec.mjs): which shell commands an agent
//! runs without asking, what a proposal's card shows, and what its approval starts once some of it has
//! changed. The suite's own cases are in ../daemon/one_off.rs.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{Json, JsonObject, OrreryError, Result, json};
use orrery_contracts::agents::AgentRegistry;
use orrery_coordinator::one_off::{
    ApprovedOneOff, CoordinatorOneOff, CoordinatorOneOffSource, OneOffStartRefused, StartOneOff, one_off_shell,
};
use orrery_coordinator::one_off_start::{OneOffStartAnswer, OneOffStartInput};
use orrery_core::template::TemplateRegistry;
use orrery_core::workflow::{OneOffCheckContext, WorkflowRegistry};
use orrery_hosts::LocalHost;
use orrery_js::json::{parse, stringify};
use orrery_model::{
    AgentSpec, CoordinatorVia, LocalHost as LocalSpec, MutationActor, OrreryConfig, WorkflowDefinition,
};
use orrery_run::generation::{GenerationMaterial, GenerationSnapshot};
use orrery_schema::Parse;
use orrery_testkit::local;
use orrery_vectors::{Answer, Case, load};

fn input(case: &Case) -> Json {
    parse(&case.input).unwrap()
}

fn thrown(error: &OrreryError) -> Answer {
    let details = error.details().map(stringify);
    Answer::error(Some(error.code().as_str()), &error.message(), details.as_deref())
}

fn spec(raw: &Json) -> AgentSpec {
    let mut whole = json!({ "command": "agent" });
    for (name, value) in raw.as_object().unwrap() {
        whole[name] = value.clone();
    }
    AgentSpec::parse(&whole).unwrap()
}

#[test]
fn reads_an_agents_shell_access_from_its_rules_as_typescript_does() {
    local(async {
        let vectors = load("coordinator/one-off.shell");
        let mut answers = Vec::new();
        for case in vectors.cases() {
            answers.push(one_off_shell(&spec(&input(case)), &[]).await.unwrap());
        }
        let mut answers = answers.iter();
        vectors.check(|_| Answer::json(answers.next().unwrap()));
    });
}

/// The configuration generation that `given` describes.
fn generation(given: &Json) -> Rc<GenerationMaterial> {
    let list = |field: &str| given[field].as_array().unwrap().iter();
    let agents = AgentRegistry::default();
    let host = LocalHost::new(LocalSpec::new("local".to_owned()));
    agents.add_host(Rc::new(host)).unwrap();
    for agent in list("agents") {
        agents.add_agent(spec(agent)).unwrap();
    }
    let mut templates = TemplateRegistry::default();
    for template in list("templates") {
        let [id, text] = [0, 1].map(|at| template[at].as_str().unwrap());
        let source = format!("---\nid: {id}\n---\n{text}");
        templates.register_source(&source, None).unwrap();
    }
    let mut workflows = WorkflowRegistry::default();
    for raw in list("workflows") {
        workflows.register(WorkflowDefinition::parse(raw).unwrap());
    }
    Rc::new(GenerationMaterial {
        snapshot: Rc::new(GenerationSnapshot {
            id: given["id"].as_str().unwrap().to_owned(),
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

/// What a graph is checked against in `material`: what exists, and nothing else.
fn context(material: &Rc<GenerationMaterial>) -> OneOffCheckContext<'static> {
    let [workflows, templates, agents] = std::array::from_fn(|_| material.clone());
    OneOffCheckContext::new(
        move |id| workflows.workflows.get(id).ok().cloned(),
        move |id| templates.templates.has(id),
        move |selector| agents.agents.can_resolve(selector),
    )
}

/// What the start does once its last check has passed.
fn starts(how: &str) -> Result<OneOffStartAnswer> {
    match how {
        "starts" => Ok(OneOffStartAnswer::Started {
            run_id: "run_one".to_owned(),
            operation_id: "op_one".to_owned(),
        }),
        "refuses" => Ok(OneOffStartAnswer::Refused {
            code: "RUN_LIMIT".to_owned(),
            message: "too many runs".to_owned(),
        }),
        "breaks" => Err(OrreryError::plain("the disk is full")),
        "lapses" => Err(OneOffStartRefused::error(
            "lapsed",
            "the approval lapsed before the run was started",
        )),
        other => panic!("a start that {other}"),
    }
}

/// A question that is answered yes so many times, then no.
fn times(left: &Json) -> Rc<dyn Fn() -> bool> {
    let left = Cell::new(left.as_i64().unwrap());
    Rc::new(move || left.replace(left.get() - 1) > 0)
}

fn seen(input: &OneOffStartInput) -> Json {
    json!({
        "task": input.task,
        "graph": input.graph,
        "inputs": input.inputs,
        "turnLimit": input.turn_limit,
        "graphRevision": input.graph_revision,
        "configGeneration": input.config_generation,
        "workflows": input.workflows,
        "approver": input.approver,
        "via": input.via,
    })
}

async fn card(case: &Case) -> Result<Json> {
    let case = input(case);
    let live = Rc::new(RefCell::new(generation(&case["before"])));
    let given: Rc<RefCell<Json>> = Rc::default();
    let start = case.get("start").map(|how| -> StartOneOff {
        let (how, given) = (how.as_str().unwrap().to_owned(), given.clone());
        Rc::new(move |input| {
            given.replace(seen(&input));
            let answer = (input.check)().and_then(|()| starts(&how));
            Box::pin(async move { answer })
        })
    });
    let source = CoordinatorOneOffSource {
        material: {
            let live = live.clone();
            Rc::new(move || live.borrow().clone())
        },
        context: Rc::new(context),
        permission_files: Vec::new(),
        start,
    };
    let one_off = CoordinatorOneOff::new(source, Rc::new(|_| true));
    let max_turns = case.get("maxTurns").and_then(Json::as_i64);
    let stored: JsonObject = match one_off.propose(&case["args"], max_turns).await? {
        Ok(stored) => stored,
        Err(refused) => {
            return Ok(json!({
                "ok": false,
                "outcome": "error",
                "code": refused.code,
                "message": refused.message,
            }));
        }
    };
    let mut after = case["before"].clone();
    for (field, value) in case["after"].as_object().unwrap() {
        after[field] = value.clone();
    }
    live.replace(generation(&after));
    let approver = MutationActor {
        credential_id: Some("cred_1".to_owned()),
        ..MutationActor::new("laptop".to_owned())
    };
    let via = CoordinatorVia::new("thr_01J00000000000000000000000".to_owned(), "act_1".to_owned());
    let answer = one_off
        .start(ApprovedOneOff {
            approver: &approver,
            stored: &stored,
            via: &via,
            due: &times(&case["due"]),
            may_run: times(&case["mayRun"]),
        })
        .await;
    let given = given.borrow();
    Ok(json!({ "checked": stored["checked"], "answer": answer, "given": *given }))
}

#[test]
fn shows_and_starts_a_graph_as_typescript_does() {
    local(async {
        let vectors = load("coordinator/one-off.card");
        let mut answers = Vec::new();
        for case in vectors.cases() {
            answers.push(match card(case).await {
                Ok(answer) => Answer::Output(stringify(&answer)),
                Err(error) => thrown(&error),
            });
        }
        let mut answers = answers.into_iter();
        vectors.check(|_| answers.next().unwrap());
    });
}
