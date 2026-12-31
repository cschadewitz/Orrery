//! Memory consolidation (#1402) with a real Claude Code on the Claude Agent SDK route, the only route that
//! enforces its per-request spend cap (`memory.consolidate.maxBudgetUsd`): the shipped `memory-consolidate`
//! workflow and template, started by the consolidator when a request ends, and the answer checked and written
//! by the shipped nodes.
//!
//! The request's record is written into the store as a program run leaves it (a person's answers with their
//! verified actor), so each case controls exactly what the record holds. The model answers the consolidation
//! turn by writing the candidates with Claude Code's own Write tool, and reports a price per call, so Claude
//! Code's spend estimate is real.
//!
//! From packages/cli/test/claude-memory-consolidation-1402.test.ts. Its live case, which asks a real model
//! with a paid key through the limits of `live-model-proxy.ts`, stays there.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use orrery_base::{LogLevel, SystemClock, json};
use orrery_core::memory::{memory_entries, memory_session_place};
use orrery_core::template::{load_templates, parse_deliverables_block};
use orrery_engine::orchestrator::Orchestrator;
use orrery_js::json::{Value, from_value, stringify, to_value};
use orrery_memory::{
    ConsolidationLaunch, ConsolidationLaunched, ConsolidationSpend, MemoryConsolidationSettings,
    MemoryConsolidationSource, MemoryConsolidator, MemoryConsolidatorOptions, MemoryPeople, MemoryService,
    MemoryServiceOptions, bind_memory_consolidation, consolidation_spend,
};
use orrery_model::{MemoryEntry, MemoryStatus, MutationActor, OrreryConfigMemoryAdmission, Request, RunStatus};
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_schema::Parse;
use orrery_store::{ExecutionInputs, Stores};
use orrery_testkit::Lines;
use pretty_assertions::assert_eq;

use crate::engine::engine;
use crate::place::{Place, real_with};

const WORKSPACE: &str = "3c1e9a6b-2f4d-4b8e-9a0c-1d2e3f4a5b6c";
const OWNER: &str = "local-owner";
const CORRECTIONS: [&str; 2] = ["Use pnpm, not npm.", "Again: Use pnpm, not npm."];

/// The daemon's owner, and nobody else.
struct Owner;

impl MemoryPeople for Owner {
    fn person_for(&self, actor: &MutationActor) -> Option<String> {
        (actor.principal_id == OWNER).then(|| OWNER.to_owned())
    }
}

/// The consolidation turn answers with a Write of the deliverable: a note that cites every answer of the
/// person's that the prompt shows. Each call reports this many input tokens, so Claude Code prices it.
fn remembers_pnpm(p: &Place, tokens: u64) {
    p.model.tokens.set(Some(tokens));
    p.model.calls.replace(Some(Rc::new(|prompt| {
        let deliverable = parse_deliverables_block(prompt).unwrap().into_iter().next()?;
        // The ids of the person's answers, in order.
        let answers = prompt.lines().filter_map(|line| {
            let (id, rest) = line.strip_prefix("### ")?.split_once(' ')?;
            rest.starts_with("· human.answered · a person's words").then_some(id)
        });
        let cite = |id| json!({ "event": id, "kind": "human.answered", "quote": "Use pnpm, not npm" });
        let note = json!({
            "action": "add",
            "kind": "convention",
            "text": "Use pnpm, not npm.",
            "topic": "package-manager",
            "citations": answers.map(cite).collect::<Vec<_>>(),
        });
        let content = format!(
            "---\n{}\n---\nConsolidated.\n",
            stringify(&json!({ "candidates": [note] }))
        );
        let input = json!({ "file_path": deliverable.path, "content": content });
        Some(json!({ "name": "Write", "input": input }))
    })));
}

async fn append(stores: &Stores, run_id: &str, kind: &str, payload: Value) -> String {
    let event = json!({ "type": kind, "runId": run_id, "payload": payload });
    stores.events.append(from_value(event).unwrap()).await.unwrap().id
}

/// An ended request whose program run, the owner's, holds these gate answers, each with the owner as its
/// verified actor and the note they typed. Returns the answers' ids too.
async fn ended_request(stores: &Stores, id: &str, said: &[&str]) -> (Request, Vec<String>) {
    let run_id = format!("run_{id}");
    let inputs = json!({
        "runId": run_id,
        "workflowId": "program",
        "workflowVersion": "1",
        "vars": {},
        "sensitiveNames": [],
        "secrets": [],
    });
    let inputs = ExecutionInputs::parse(&inputs).unwrap();
    stores.execution.put_inputs(inputs).await.unwrap();
    let created = json!({
        "workflowId": "program",
        "workflowVersion": "1",
        "workspace": { "hostId": "local", "cwd": "/w" },
        "vars": {},
        "actor": { "principalId": OWNER, "credentialId": format!("cred-{OWNER}") },
    });
    append(stores, &run_id, "run.created", created).await;
    let mut answers = Vec::new();
    for (i, note) in said.iter().enumerate() {
        let (step, request) = (format!("s{i}"), format!("hr{i}"));
        let asked = json!({
            "stepRunId": step,
            "requestId": request,
            "kind": "decision",
            "question": "Approve the plan for adding a CI workflow?",
            "options": [{ "id": "approve", "label": "Approve" }, { "id": "reject", "label": "Reject" }],
            "context": {},
        });
        append(stores, &run_id, "human.requested", asked).await;
        let answered = json!({
            "stepRunId": step,
            "requestId": request,
            "answer": "reject",
            "note": note,
            "actor": { "principalId": OWNER },
        });
        answers.push(append(stores, &run_id, "human.answered", answered).await);
    }
    let request = json!({
        "id": id,
        "title": "Add CI",
        "body": "Add a GitHub Actions workflow that installs dependencies and runs the tests.",
        "status": "completed",
        "programRunId": run_id,
        "createdAt": "2026-12-02T00:00:00.000Z",
        "updatedAt": orrery_js::date::now_iso(),
    });
    let request = Request::parse(&request).unwrap();
    stores.requests.put(request.clone()).await.unwrap();
    (request, answers)
}

struct Fixture {
    orchestrator: Rc<Orchestrator>,
    consolidator: MemoryConsolidator,
    launched: Rc<RefCell<Vec<String>>>,
    lines: Rc<Lines>,
    max_budget_usd: f64,
}

/// A daemon's consolidation, whose agent may write in its workspace and nothing else.
fn fixture(p: &Place, max_budget_usd: f64) -> Fixture {
    let repository = concat!(env!("CARGO_MANIFEST_DIR"), "/../../..");
    let workflow = std::fs::read_to_string(Path::new(repository).join("workflows/memory-consolidate.yaml")).unwrap();
    let templates = load_templates(&["templates/memory/*.md".to_owned()], repository).unwrap();
    let writes = json!({ "match": { "kind": "edit", "scope": "workspace" }, "decision": "allow" });
    let agent = p.agent(json!({
        "id": "keeper",
        "hostId": "local",
        "permissions": { "default": "deny", "rules": [writes] },
    }));
    let orchestrator = Orchestrator::new(engine(p, agent, &workflow, templates));
    let stores = orchestrator.stores().clone();
    let options = MemoryServiceOptions {
        events: stores.events.clone(),
        execution: stores.execution.clone(),
        workspace: WORKSPACE.to_owned(),
        repo: None,
        people: Rc::new(Owner),
        home: None,
        clock: None,
    };
    let memory = MemoryService::new(stores.memory.clone().unwrap(), options).unwrap();
    let settings = MemoryConsolidationSettings {
        workflow: "memory-consolidate".to_owned(),
        agent: Some("keeper".to_owned()),
        model: None,
        evidence_chars: 24_000,
        max_budget_usd: Some(max_budget_usd),
        admission: OrreryConfigMemoryAdmission::Ask,
        promotion: Default::default(),
    };
    let (lines, launched) = (Lines::new(), Rc::new(RefCell::new(Vec::new())));
    let (engine, runs) = (Rc::downgrade(&orchestrator), launched.clone());
    let consolidator = MemoryConsolidator::new(MemoryConsolidatorOptions {
        source: MemoryConsolidationSource {
            memory,
            place: Rc::new(|_| memory_session_place(WORKSPACE, None)),
            settings: Rc::new(move |_| Some(settings.clone())),
            admission_gates: None,
        },
        stores,
        launch: Rc::new(move |launch: ConsolidationLaunch| {
            let (engine, runs) = (engine.upgrade().unwrap(), runs.clone());
            Box::pin(async move {
                let start = StartRunOptions {
                    workflow_id: Some(launch.workflow_id),
                    vars: Some(launch.vars),
                    overrides: launch.overrides,
                    ..StartRunOptions::default()
                };
                let run_id = engine.start_run(start, None).await?;
                runs.borrow_mut().push(run_id.clone());
                let status = engine.run(&run_id).await?.run.status.as_str().to_owned();
                Ok(ConsolidationLaunched { run_id, status })
            })
        }),
        logger: lines.clone(),
        catch_up_limit: None,
        catch_up_window_ms: None,
        clock: Rc::new(SystemClock),
    });
    bind_memory_consolidation(&orchestrator.executors, consolidator.source(), Some(lines.clone()));
    let budget = consolidator.clone();
    orchestrator.consolidation_budget.set(Some(Rc::new(move |asked| {
        let budget = budget.clone();
        Box::pin(async move { budget.budget(asked).await })
    })));
    Fixture {
        orchestrator,
        consolidator,
        launched,
        lines,
        max_budget_usd,
    }
}

impl Fixture {
    fn stores(&self) -> &Stores {
        self.orchestrator.stores()
    }

    async fn consolidate(&self, request: &Request) {
        self.consolidator.settled(request);
        self.consolidator.idle().await;
    }

    /// The first consolidation run.
    fn run(&self) -> String {
        self.launched.borrow()[0].clone()
    }

    /// The notes that this run left.
    async fn notes_from(&self, run_id: &str) -> Vec<Arc<MemoryEntry>> {
        let memory = self.stores().memory.clone().unwrap();
        let mut notes = memory_entries(&memory.state(WORKSPACE).await.unwrap());
        notes.retain(|note| note.origin.run_id.as_deref() == Some(run_id));
        notes
    }

    async fn spend(&self, request: &Request) -> ConsolidationSpend {
        let events = &*self.stores().events;
        consolidation_spend(events, &request.id, self.max_budget_usd, &Default::default())
            .await
            .unwrap()
    }
}

#[test]
fn proposes_the_note_claude_writes_citing_both_corrections_and_counts_claude_codes_spend() {
    real_with(&["project-memory"], async |p| {
        let f = fixture(p, 1.0);
        remembers_pnpm(p, 1_000);
        let (request, mut answers) = ended_request(f.stores(), "req_pnpm", &CORRECTIONS).await;
        f.consolidate(&request).await;
        let state = f.orchestrator.get_state(&f.run()).await.unwrap();
        assert_eq!(state.run.status, RunStatus::Completed, "{:?}", state.run.error);
        let notes = f.notes_from(&f.run()).await;
        let [note] = &notes[..] else {
            panic!("{notes:?}");
        };
        assert_eq!(note.status, MemoryStatus::Proposed);
        assert_eq!(note.text, "Use pnpm, not npm.");
        let mut cited: Vec<_> = note.sources.iter().map(|source| source.r#ref.clone()).collect();
        cited.sort();
        answers.sort();
        assert_eq!(cited, answers);
        // Claude Code's estimate reached the run's record as a number, and is what the cap counts.
        let spend = f.spend(&request).await;
        assert_eq!(spend.unreported, 0);
        assert!(spend.spent_usd > 0.0 && spend.spent_usd < 1.0, "{spend:?}");
    });
}

#[test]
fn ends_the_turn_on_claude_codes_own_budget_cap_writes_nothing_and_never_tries_again() {
    real_with(&["project-memory"], async |p| {
        // One call's price is far above this cap.
        let f = fixture(p, 0.0001);
        remembers_pnpm(p, 200_000);
        let (request, _) = ended_request(f.stores(), "req_capped", &CORRECTIONS).await;
        f.consolidate(&request).await;
        let state = f.orchestrator.get_state(&f.run()).await.unwrap();
        assert_eq!(state.run.status, RunStatus::Failed);
        let step = state.steps.values().find(|step| step.node_id == "consolidate");
        let error = to_value(&step.expect("its step").error);
        let why = [&error["code"], &error["details"]["reason"]];
        assert_eq!(why, ["AGENT_CAP_REACHED", "budget-cap"]);
        assert_eq!(f.notes_from(&f.run()).await, []);
        assert!(f.spend(&request).await.spent_usd > 0.0001);

        let calls = p.model.count();
        f.consolidator.catch_up().await.unwrap();
        f.consolidator.idle().await;
        f.consolidate(&request).await;
        assert_eq!(f.launched.borrow().len(), 1);
        assert_eq!(p.model.count(), calls);
        let said = f.lines.at(LogLevel::Info);
        let given_up = "memory consolidation of this request spent its budget; it is not tried again";
        assert!(said.iter().any(|line| line == given_up), "{said:?}");
    });
}
