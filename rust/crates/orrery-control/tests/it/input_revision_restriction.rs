//! From packages/daemon/test/input-revision-restriction.test.ts: a pinned action id restricts ordinary
//! answers without reading or granting a revision boundary. Here it is what the read model says of a
//! row. The server's projection over the rows that a caller may see is the server's to test.

use std::cell::Cell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Json, Result, json};
use orrery_core::workflow::workflow_revision;
use orrery_model::*;
use orrery_protocol::generated::inputs::InputKind;
use orrery_protocol::{InputsListParams, OpenInputView};
use orrery_reads::ReadModel;
use orrery_run::generation::{GenerationMaterial, Generations};
use orrery_store::{LeaseRequest, memory_stores};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::runs::{Runs, options, workflow};
use crate::support::stores::Watched;
use crate::support::{code, refusal};

fn definition() -> WorkflowDefinition {
    workflow(
        "
id: restricted
name: Restricted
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
  agent: {type: agent, agent: worker, prompt: PRIVATE-PROMPT}
  end: {type: end}
edges:
  - {from: gate, to: agent, when: \"choice == 'changes'\"}
  - {from: gate, to: end, when: \"choice == 'done'\"}
  - {from: agent, to: end}
",
    )
}

/// The definition with a change that no parser has to accept.
fn changed(definition: &WorkflowDefinition, change: impl FnOnce(&mut Json)) -> WorkflowDefinition {
    let mut json = orrery_js::json::to_value(definition);
    change(&mut json);
    orrery_js::json::from_value(json).unwrap()
}

fn without_revision() -> WorkflowDefinition {
    changed(&definition(), |json| {
        json["nodes"]["gate"].as_object_mut().unwrap().remove("revision");
    })
}

struct Setup {
    definition: WorkflowDefinition,
    pinned: bool,
    provenance: bool,
    node_type: &'static str,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            definition: definition(),
            pinned: true,
            provenance: true,
            node_type: "gate",
        }
    }
}

struct Fixture {
    setup: Setup,
    stores: Watched,
    reads: ReadModel,
    row: OpenInputView,
}

async fn fixture(setup: Setup) -> Fixture {
    let stores = Watched::over(memory_stores(None));
    stores.stores.workflows.put(&setup.definition).await.unwrap();
    let orchestrator = Runs::new(options(stores.stores.clone(), [setup.definition.clone()]));
    let reads = ReadModel::new(orchestrator, None);
    let id = setup.definition.id.clone();
    let revision = workflow_revision(&setup.definition);
    add_run(&stores, &setup, "run", &id, &revision).await;
    let row = first(&reads, "run").await;
    Fixture {
        setup,
        stores,
        reads,
        row,
    }
}

async fn add_run(stores: &Watched, setup: &Setup, run_id: &str, workflow_id: &str, revision: &str) {
    let version = &setup.definition.version;
    let mut created = json!({
        "workflowId": workflow_id,
        "workflowVersion": version,
        "vars": {},
        "workspace": { "hostId": "local", "cwd": "/tmp" },
    });
    if setup.pinned {
        created["workflowStored"] = json!(true);
    }
    if setup.provenance {
        created["provenance"] = json!({
            "configGeneration": "historical-generation",
            "workflow": { "id": workflow_id, "version": version, "revision": revision },
            "inputs": [],
            "selections": [],
        });
    }
    let step = format!("{run_id}-step");
    let events = [
        ("run.created", created),
        ("run.started", json!({})),
        (
            "step.scheduled",
            json!({ "stepRunId": step, "nodeId": "gate", "nodeType": setup.node_type, "attempt": 1 }),
        ),
        ("step.started", json!({ "stepRunId": step, "inputArtifactIds": [] })),
        (
            "human.requested",
            json!({
                "requestId": format!("{run_id}-ask"),
                "stepRunId": step,
                "kind": "decision",
                "question": "Continue?",
                "options": [{ "id": "changes", "label": "Changes" }, { "id": "done", "label": "Done" }],
                "context": {},
            }),
        ),
        ("step.waiting", json!({ "stepRunId": step, "on": "human" })),
        ("run.paused", json!({})),
    ];
    for (kind, payload) in events {
        append(stores, run_id, kind, payload).await;
    }
}

async fn append(stores: &Watched, run_id: &str, kind: &str, payload: Json) {
    let event = json!({ "runId": run_id, "type": kind, "payload": payload });
    let event = orrery_js::json::from_value(event).unwrap();
    stores.stores.events.append(event).await.unwrap();
}

async fn first(reads: &ReadModel, run_id: &str) -> OpenInputView {
    let params = InputsListParams {
        run_id: Some(run_id.to_owned()),
        ..InputsListParams::default()
    };
    reads.inputs_list(&params, None).await.unwrap().inputs.remove(0)
}

impl Fixture {
    async fn action(&self) -> Result<Option<String>> {
        self.reads.input_revision_action_id(&self.row).await
    }

    async fn action_of(&self, change: impl FnOnce(&mut OpenInputView)) -> Result<Option<String>> {
        let mut row = self.row.clone();
        change(&mut row);
        self.reads.input_revision_action_id(&row).await
    }

    fn lookups(&self) -> usize {
        self.stores.workflows.get.count()
    }
}

fn changes() -> Option<String> {
    Some("changes".to_owned())
}

#[test]
fn projects_only_the_authorized_restriction_while_an_execution_lease_remains_held() {
    local(async {
        let f = fixture(Setup::default()).await;
        let leases = &f.stores.stores.leases;
        let lease = LeaseRequest {
            resource: "run:run".to_owned(),
            holder: "interpreter".to_owned(),
            ..LeaseRequest::default()
        };
        let lease = leases.acquire(lease).await.unwrap();
        let page = f.reads.inputs_list(&InputsListParams::default(), None).await.unwrap();
        assert_eq!(page.waiting, 1);
        assert_eq!(page.inputs[0].id, "run-ask");
        assert_eq!(f.action().await.unwrap(), changes());
        assert_eq!(page.inputs[0].revision, None);
        let page = orrery_js::json::stringify(&page);
        for private in ["PRIVATE-PROMPT", "inputSchema", "expectedRevision", "destinationNodeId"] {
            assert!(!page.contains(private));
        }
        let held = leases.get("run:run").await.unwrap().unwrap();
        assert_eq!(held.guarded_id, lease.guarded_id);
        leases.release(&lease).await.unwrap();
    });
}

/// Generations of which none is active.
struct Unavailable;

#[async_trait(?Send)]
impl Generations for Unavailable {
    fn current(&self) -> Rc<GenerationMaterial> {
        panic!("active generation unavailable")
    }
    async fn restore(&self, _: &str) -> Result<Rc<GenerationMaterial>> {
        panic!("active generation unavailable")
    }
}

#[test]
fn keeps_historical_pinned_definitions_despite_different_current_defaults() {
    local(async {
        let f = fixture(Setup::default()).await;
        let newer = changed(&f.setup.definition, |json| {
            json["version"] = json!("2");
            json["nodes"] = json!({ "end": { "type": "end", "outcome": "success" } });
            json["start"] = json!("end");
            json["edges"] = json!([]);
        });
        let workflows = [f.setup.definition.clone(), newer];
        let orchestrator = Runs::new(options(f.stores.stores.clone(), workflows));
        orchestrator.engine.generations.set(Some(Rc::new(Unavailable)));
        let reads = ReadModel::new(orchestrator.clone(), None);
        let row = first(&reads, "run").await;
        assert_eq!(reads.input_revision_action_id(&row).await.unwrap(), changes());
        assert_eq!(orchestrator.defined.get(), 0);
    });
}

#[test]
fn fails_closed_on_a_changed_stored_pin_instead_of_making_the_declared_action_ordinary() {
    local(async {
        let faults = [
            "missing",
            "id",
            "version",
            "revision",
            "node",
            "declaration",
            "membership",
        ];
        for fault in faults {
            let f = fixture(Setup {
                provenance: fault == "revision",
                ..Setup::default()
            })
            .await;
            let pin = changed(&f.setup.definition, |json| match fault {
                "id" => json["id"] = json!("other"),
                "version" => json["version"] = json!("2"),
                "revision" => json["name"] = json!("changed"),
                "node" => drop(json["nodes"].as_object_mut().unwrap().remove("gate")),
                "declaration" => json["nodes"]["gate"]["revision"]["actionId"] = json!(""),
                "membership" => json["nodes"]["gate"]["revision"]["actionId"] = json!("undeclared"),
                _ => {}
            });
            let pin = (fault != "missing").then_some(pin);
            f.stores.workflows.get.always(move |_, _| {
                let pin = pin.clone();
                async move { Ok(pin) }
            });
            let refused = refusal(f.action().await);
            assert_eq!(refused.code, "RUN_STATE", "{fault}");
            assert_eq!(refused.message, "The pinned input declaration is unavailable");
            let refused = orrery_js::json::stringify(&refused);
            for private in ["PRIVATE-PROMPT", "undeclared", "historical-generation"] {
                assert!(!refused.contains(private));
            }
        }
    });
}

#[test]
fn rejects_the_wrong_row_before_a_private_lookup() {
    local(async {
        let wrong = || "wrong".to_owned();
        let changes: [fn(&mut OpenInputView, String); 4] = [
            |row, wrong| row.run_id = wrong,
            |row, wrong| row.step_run_id = wrong,
            |row, wrong| row.id = wrong,
            |row, wrong| row.node_id = Some(wrong),
        ];
        for change in changes {
            let f = fixture(Setup::default()).await;
            let before = f.lookups();
            assert_eq!(code(f.action_of(|row| change(row, wrong())).await), "RUN_STATE");
            assert_eq!(f.lookups(), before);
        }
    });
}

#[test]
fn rejects_action_membership_mismatches_in_this_exact_request_or_row() {
    local(async {
        let f = fixture(Setup::default()).await;
        let only_done = |row: &mut OpenInputView| row.options.retain(|option| option.id == "done");
        assert_eq!(code(f.action_of(only_done).await), "RUN_STATE");
    });
}

#[test]
fn preserves_a_restriction_if_the_exact_row_is_answered_during_the_definition_read() {
    local(async {
        let f = fixture(Setup::default()).await;
        let stores = f.stores.clone();
        f.stores.workflows.get.always(move |_, get| {
            let stores = stores.clone();
            async move {
                let pinned = get.await;
                let answered = json!({ "requestId": "run-ask", "stepRunId": "run-step", "answer": "done" });
                append(&stores, "run", "human.answered", answered).await;
                pinned
            }
        });
        assert_eq!(f.action().await.unwrap(), changes());
    });
}

#[test]
fn proves_ordinary_and_permission_inputs_gain_no_capability() {
    local(async {
        let f = fixture(Setup {
            definition: without_revision(),
            ..Setup::default()
        })
        .await;
        assert_eq!(f.action().await.unwrap(), None);
        assert_eq!(f.row.revision_action_id, None);
        assert_eq!(f.row.revision, None);
        let before = f.lookups();
        for kind in [InputKind::Permission, InputKind::Question] {
            assert_eq!(f.action_of(|row| row.kind = kind).await.unwrap(), None);
        }
        assert_eq!(f.lookups(), before);
    });
}

#[test]
fn supports_stored_older_pins_without_provenance_and_refuses_truly_unpinned_history() {
    local(async {
        let old_pinned = fixture(Setup {
            provenance: false,
            ..Setup::default()
        })
        .await;
        assert_eq!(old_pinned.action().await.unwrap(), changes());
        let unpinned = fixture(Setup {
            pinned: false,
            provenance: false,
            ..Setup::default()
        })
        .await;
        let before = unpinned.lookups();
        assert_eq!(code(unpinned.action().await), "RUN_STATE");
        assert_eq!(unpinned.lookups(), before);
    });
}

#[test]
fn resolves_nested_gates_only_inside_the_exact_stored_enclosing_root() {
    local(async {
        for path in ["loop", "parallel::branch", "each"] {
            let inner = orrery_js::json::to_value(&definition());
            let graph = json!({ "start": inner["start"], "nodes": inner["nodes"], "edges": inner["edges"] });
            let enclosing = changed(&definition(), |json| {
                json["nodes"]["loop"] = json!({
                    "type": "loop",
                    "mode": "while",
                    "condition": "true",
                    "itemVar": "item",
                    "indexVar": "index",
                    "maxIterations": 1,
                    "body": { "graph": graph },
                    "breakOnFailure": true,
                });
                json["nodes"]["parallel"] = json!({
                    "type": "parallel",
                    "branches": { "branch": { "graph": graph } },
                    "concurrency": 1,
                    "join": "all",
                    "failFast": true,
                });
                json["nodes"]["each"] = json!({
                    "type": "parallel",
                    "forEach": { "items": "items", "itemVar": "item", "indexVar": "index", "body": { "graph": graph } },
                    "concurrency": 1,
                    "join": "all",
                    "failFast": true,
                });
            });
            let f = fixture(Setup {
                definition: enclosing,
                ..Setup::default()
            })
            .await;
            let workflow_id = format!("restricted::{path}");
            let expected = changed(&definition(), |json| {
                json["id"] = json!(workflow_id);
                json["name"] = json!(workflow_id);
            });
            let revision = workflow_revision(&expected);
            add_run(&f.stores, &f.setup, "child", &workflow_id, &revision).await;
            let row = first(&f.reads, "child").await;
            assert_eq!(
                f.reads.input_revision_action_id(&row).await.unwrap(),
                changes(),
                "{path}"
            );
            let missing = format!("{workflow_id}::missing");
            add_run(&f.stores, &f.setup, "wrong-child", &missing, &revision).await;
            let wrong = first(&f.reads, "wrong-child").await;
            assert_eq!(code(f.reads.input_revision_action_id(&wrong).await), "RUN_STATE");
        }
    });
}

#[test]
fn leaves_agent_origin_decisions_unaffected_with_and_without_a_pin() {
    local(async {
        for pinned in [true, false] {
            let f = fixture(Setup {
                definition: changed(&definition(), |json| {
                    json["nodes"]["gate"] = json["nodes"]["agent"].clone();
                }),
                node_type: "agent",
                pinned,
                ..Setup::default()
            })
            .await;
            assert_eq!(f.action().await.unwrap(), None);
            assert_eq!(f.row.revision, None);
        }
    });
}

#[test]
fn rechecks_the_identity_of_valid_ordinary_pinned_gates_after_the_private_read() {
    local(async {
        let f = fixture(Setup {
            definition: without_revision(),
            ..Setup::default()
        })
        .await;
        let reads = Rc::new(Cell::new(0));
        let counted = reads.clone();
        f.stores.events.read.always(move |_, read| {
            counted.set(counted.get() + 1);
            let second = counted.get() == 2;
            async move {
                let mut events = read.await?;
                if second && let OrreryEventPayload::RunCreated(created) = &mut events[0].payload {
                    created.workflow_version = "mismatched".to_owned();
                }
                Ok(events)
            }
        });
        assert_eq!(code(f.action().await), "RUN_STATE");
        assert_eq!(reads.get(), 2);
    });
}

#[test]
fn validates_the_decision_nodes_declaration_class() {
    local(async {
        for (human, declared) in [(true, true), (false, false), (false, true)] {
            let f = fixture(Setup {
                definition: changed(&definition(), |json| {
                    let gate = json["nodes"]["gate"].clone();
                    let source = match human {
                        true => json!({ "kind": "human", "question": "Continue?" }),
                        false => json!({ "kind": "expression", "expr": "'done'" }),
                    };
                    json["nodes"]["gate"] = json!({ "type": "decision", "source": source, "options": gate["options"] });
                    if declared {
                        json["nodes"]["gate"]["revision"] = gate["revision"].clone();
                    }
                }),
                node_type: "decision",
                ..Setup::default()
            })
            .await;
            if !human && declared {
                assert_eq!(code(f.action().await), "RUN_STATE");
            } else {
                assert_eq!(f.action().await.unwrap(), human.then_some("changes".to_owned()));
            }
        }
    });
}
