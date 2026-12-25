use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use orrery_base::{FakeClock, Json, Result, json};
use orrery_model::{Artifact, HostSpec, OrreryEvent, Request, WorkItem, WorkflowDefinition};
use orrery_reads::{ListScope, ReadModel};
use orrery_run::live_sessions::LiveSessions;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::HeldRunLease;
use orrery_store::{ExecutionInputs, Lease, WorkItemClaim};
use orrery_testkit::local;
use orrery_vectors::{Answer, load};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::support::{Events, Hidden, Host, ReadOnly, memory_stores};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Recorded {
    now: i64,
    events: Vec<Vec<OrreryEvent>>,
    requests: Vec<Request>,
    work_items: Vec<WorkItem>,
    artifacts: Vec<RecordedArtifact>,
    claims: Vec<WorkItemClaim>,
    leases: Vec<RecordedLease>,
    inputs: Vec<ExecutionInputs>,
    hosts: Vec<HostSpec>,
    workflows: Vec<WorkflowDefinition>,
    stored: Vec<WorkflowDefinition>,
}

#[derive(Deserialize)]
struct RecordedArtifact {
    artifact: Artifact,
    body: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordedLease {
    run_id: String,
    lapsed: bool,
    lease: Lease,
}

async fn open(recorded: Recorded) -> ReadModel {
    let clock = FakeClock::at(recorded.now);
    let events = Rc::new(Events::default());
    for event in recorded.events.into_iter().flatten() {
        events.add(event);
    }
    let stores = memory_stores(events, &clock);
    for request in recorded.requests {
        stores.requests.put(request).await.unwrap();
    }
    for item in recorded.work_items {
        stores.work_items.put(item).await.unwrap();
    }
    for RecordedArtifact { artifact, body } in recorded.artifacts {
        stores
            .artifacts
            .put(artifact, STANDARD.decode(body).unwrap())
            .await
            .unwrap();
    }
    for claim in recorded.claims {
        stores.claims.claim(claim).await.unwrap();
    }
    for inputs in recorded.inputs {
        stores.execution.put_inputs(inputs).await.unwrap();
    }
    for def in &recorded.stored {
        stores.workflows.put(def).await.unwrap();
    }
    let agents = AgentRegistry::new(Rc::new(clock.clone()));
    for spec in recorded.hosts {
        agents.add_host(Rc::new(Host(spec))).unwrap();
    }
    let mut workflows = WorkflowRegistry::default();
    for def in recorded.workflows {
        workflows.register(Rc::new(def));
    }
    let leases = recorded
        .leases
        .into_iter()
        .map(|held| HeldRunLease {
            lease: held.lease,
            run_id: held.run_id,
            lapsed: held.lapsed,
        })
        .collect();
    let orchestrator = ReadOnly {
        stores: Rc::new(stores),
        clock: Rc::new(clock),
        agents: Rc::new(agents),
        workflows: Rc::new(workflows),
        leases,
        live_sessions: Rc::new(LiveSessions::default()),
    };
    ReadModel::new(Rc::new(orchestrator), None)
}

#[derive(Deserialize)]
struct Call {
    store: String,
    method: String,
    params: Json,
    hidden: Option<Vec<String>>,
}

fn params<T: DeserializeOwned>(params: &Json) -> T {
    serde_json::from_value(params.clone()).unwrap()
}

async fn call(reads: &ReadModel, method: &str, given: &Json, scope: Option<&ListScope>) -> Result<Json> {
    let answer = |value: std::result::Result<Json, serde_json::Error>| Ok(value.unwrap());
    match method {
        "runs.list" => answer(serde_json::to_value(reads.runs_list(&params(given), scope).await?)),
        "runs.get" => answer(serde_json::to_value(reads.runs_get(&params(given)).await?)),
        "runs.events" => answer(serde_json::to_value(reads.runs_events(&params(given)).await?)),
        "inputs.list" => answer(serde_json::to_value(reads.inputs_list(&params(given), scope).await?)),
        "claims.list" => answer(serde_json::to_value(reads.claims_list(&params(given), scope).await?)),
        "artifacts.list" => answer(serde_json::to_value(reads.artifacts_list(&params(given), scope).await?)),
        "artifacts.get" => answer(serde_json::to_value(reads.artifacts_get(&params(given)).await?)),
        "workflows.list" => answer(serde_json::to_value(reads.workflows_list())),
        "workflows.get" => answer(serde_json::to_value(reads.workflows_get(&params(given)).await?)),
        "revisions" => {
            let mut out = serde_json::Map::new();
            for input in reads.inputs_list(&params(given), None).await?.inputs {
                let revision = match reads.input_revision_action_id(&input).await {
                    Ok(id) => id.map_or(Json::Null, Json::String),
                    Err(e) => format!("{}: {}", e.code(), e.message()).into(),
                };
                out.insert(input.id, revision);
            }
            Ok(Json::Object(out))
        }
        _ => panic!("no such method: {method}"),
    }
}

/// Every read, over the stores of packages/daemon/test/fixture.ts and one with the rest of what a log
/// can hold, answers what TypeScript does: rust/vectors/reads/read-model.rec.mjs.
#[test]
fn answers_as_typescript_does() {
    let mut stores: HashMap<String, ReadModel> = HashMap::new();
    for case in load("reads/read-model.stores").cases() {
        let recorded: Recorded = case.answer.output();
        stores.insert(case.input(), local(open(recorded)));
    }
    load("reads/read-model.calls").check_values(|case| {
        let Call {
            store,
            method,
            params,
            hidden,
        } = case.input();
        let hidden = hidden.map(|runs| {
            Rc::new(Hidden {
                runs,
                applied: Cell::new(false),
            })
        });
        let scope: Option<ListScope> = hidden.clone().map(|hidden| hidden as ListScope);
        match local(call(&stores[&store], &method, &params, scope.as_ref())) {
            Ok(answer) => {
                let mut out = json!({ "answer": answer });
                if let Some(hidden) = &hidden {
                    out["applied"] = hidden.applied.get().into();
                }
                Answer::Output(orrery_js::json::stringify(&out))
            }
            Err(e) => {
                let details = e
                    .details()
                    .map(|details| orrery_js::json::stringify(&Json::Object(details.clone())));
                Answer::error(Some(e.code().as_str()), e.message(), details.as_deref())
            }
        }
    });
}
