//! packages/daemon/test/ui-data-canary-1968.test.ts, "nothing a source does not declare leaves the
//! daemon through a view (#1968)": every source over the fixture, whose store holds the secrets. The
//! allowlist itself is in `ui_data_canary_1968`.

use std::collections::BTreeSet;

use indexmap::IndexMap;
use orrery_base::{Clock, Json, json};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_js::string::byte_len;
use orrery_protocol::agent_ui_catalog::{UiDataShape, UiFieldType};
use orrery_protocol::agent_ui_limits::UI_DATA_LIMITS;
use orrery_protocol::{UI_DATA_QUERY_RESULT_SCHEMA, UiBindingResult, ui_data_source};
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::ui_data_fixture::{Fixture, canaries};

fn every_source(f: &Fixture) -> Json {
    let sso = &f.plans.sso;
    json!({
        "runs": { "source": "runs.list", "limit": 100 },
        "failed": { "source": "runs.list", "params": { "status": ["failed"] } },
        "byStatus": { "source": "runs.countByStatus" },
        "byWorkflow": { "source": "runs.countByWorkflow" },
        "steps": { "source": "run.steps", "params": { "runId": f.runs.alice } },
        "canarySteps": { "source": "run.steps", "params": { "runId": "run-canary" } },
        "inputs": { "source": "inputs.list" },
        "agents": { "source": "agents.list" },
        "slots": { "source": "agents.sessionSlots" },
        "claims": { "source": "claims.list" },
        "plans": { "source": "plans.list" },
        "items": { "source": "plan.items", "params": { "planId": sso } },
        "schedule": { "source": "plan.schedule", "params": { "planId": sso } },
        "workflows": { "source": "workflows.list" },
        // Spec 1.1 (#1976).
        "perHour": { "source": "runs.countByTime", "params": { "window": "P1D" } },
        "finishedPerDay": { "source": "runs.countByTime", "params": { "window": "P30D", "by": "finished" } },
        "dependencies": { "source": "plan.dependencies", "params": { "planId": sso } },
        "nodes": { "source": "workflow.nodes", "params": { "workflowId": "gated" } },
        "edges": { "source": "workflow.edges", "params": { "workflowId": "gated" } },
    })
}

struct Planted {
    f: Fixture,
    results: IndexMap<String, UiBindingResult>,
    /// What the owner's own direct calls return, for comparison: the secrets are really there.
    direct: String,
}

async fn planted() -> Planted {
    let f = Fixture::new().await;
    // A run with a secret wherever its log and its artifacts can hold one.
    let (run_id, step) = ("run-canary", "step-canary");
    let event = async |kind: &str, payload: Json| {
        f.append(json!({ "type": kind, "runId": run_id, "payload": payload }))
            .await;
    };
    let secret = canaries::LAUNCH_VAR;
    event(
        "run.created",
        json!({
            "workflowId": "gated",
            "workflowVersion": "1",
            "workspace": { "hostId": "local", "cwd": format!("/tmp/{secret}") },
            "vars": { "apiKey": secret, "nested": { "token": secret } },
        }),
    )
    .await;
    event("run.started", json!({})).await;
    event("vars.set", json!({ "vars": { "later": secret } })).await;
    event(
        "step.scheduled",
        json!({ "stepRunId": step, "nodeId": "gate", "nodeType": "agent", "attempt": 1 }),
    )
    .await;
    event("step.started", json!({ "stepRunId": step, "inputArtifactIds": [] })).await;
    let said = json!({ "kind": "agent_message_chunk", "text": canaries::AGENT_OUTPUT });
    event(
        "agent.update",
        json!({ "stepRunId": step, "sessionId": "sess-1", "update": said }),
    )
    .await;
    event(
        "step.waiting",
        json!({ "stepRunId": step, "on": "human-input", "detail": canaries::WAITING_DETAIL }),
    )
    .await;
    let body = format!("# {}\n", canaries::ARTIFACT_BODY);
    let artifact = json!({
        "id": "art-canary",
        "kind": "spec",
        "name": "spec",
        "path": "/tmp/art-canary.md",
        "mediaType": "text/markdown",
        "contentHash": sha256_hex(&body),
        "size": body.len(),
        "version": 1,
        "producedBy": { "runId": run_id, "stepRunId": step, "agentId": "builder" },
        "parents": [],
        "data": { "note": canaries::ARTIFACT_BODY },
        "createdAt": f.clock.iso_now(),
    });
    let stored = from_value(artifact.clone()).unwrap();
    f.stores.artifacts.put(stored, body.into_bytes()).await.unwrap();
    event("artifact.recorded", json!({ "stepRunId": step, "artifact": artifact })).await;

    let owner = &f.principals.owner;
    let results = f.query(owner, every_source(&f)).await.results;
    let mut direct = Vec::new();
    for (method, params) in [
        ("runs.get", json!({ "runId": run_id })),
        ("runs.get", json!({ "runId": f.runs.alice_failed })),
        ("runs.get", json!({ "runId": f.runs.bob_done })),
        ("runs.events", json!({ "runId": run_id })),
        ("artifacts.get", json!({ "artifactId": "art-canary" })),
        ("risks.list", json!({ "planId": f.plans.sso })),
        ("decisions.list", json!({ "planId": f.plans.sso })),
        ("workflows.get", json!({ "id": "gated" })),
        ("dependencies.list", json!({ "planId": f.plans.sso })),
    ] {
        direct.push(f.call(owner, method, params).await.unwrap());
    }
    let direct = stringify(&direct);
    Planted { f, results, direct }
}

#[test]
fn the_secrets_are_really_in_the_store_where_the_owners_direct_reads_find_them() {
    local(async {
        let direct = planted().await.direct;
        for canary in [
            canaries::LAUNCH_VAR,
            canaries::AGENT_OUTPUT,
            canaries::ARTIFACT_BODY,
            canaries::ERROR_TEXT,
            canaries::WAITING_DETAIL,
            canaries::DECISION_QUESTION,
            canaries::RISK_MITIGATION,
            canaries::NODE_DESCRIPTION,
            canaries::EDGE_LABEL,
            canaries::WORKFLOW_VAR,
            canaries::DEPENDENCY_RATIONALE,
        ] {
            assert!(direct.contains(canary), "{canary}");
        }
    });
}

#[test]
fn answers_every_source_and_no_answer_holds_a_canary() {
    local(async {
        let results = planted().await.results;
        for (id, result) in &results {
            assert_eq!(result.state(), "ok", "{id}");
        }
        let text = stringify(&results);
        for canary in canaries::ALL {
            assert!(!text.contains(canary), "{canary}");
        }
        assert!(!text.contains("CANARY"));
        // The canary run itself is there: by id, status and step, never by what it said.
        assert!(text.contains("run-canary"));
        assert!(text.contains("step-canary"));
        // The failed run shows its code and not its message.
        let failed = to_value(&results["failed"]);
        let failed = failed["rows"]["items"].as_array().unwrap().iter();
        let failed: Vec<&Json> = failed.map(|row| &row["errorCode"]).collect();
        assert_eq!(failed, ["AGENT_TRANSPORT"]);
    });
}

#[test]
fn is_a_result_the_wire_schema_takes_within_the_results_byte_bound() {
    local(async {
        let Planted { f, results, .. } = planted().await;
        let result = json!({
            "viewId": "view_01JEXAMP1E0000000000000000",
            "revision": 1,
            "bindings": to_value(&results),
            "asOf": f.clock.iso_now(),
        });
        assert!(UI_DATA_QUERY_RESULT_SCHEMA.safe_parse(&result).is_ok());
        assert!((byte_len(&stringify(&result)) as i64) < UI_DATA_LIMITS.result_bytes);
    });
}

fn keys(fields: &Json) -> BTreeSet<&str> {
    fields.as_object().unwrap().keys().map(String::as_str).collect()
}

#[test]
fn carries_only_the_fields_each_source_declares_each_a_value_of_its_declared_type() {
    local(async {
        let Planted { f, results, .. } = planted().await;
        for (id, binding) in every_source(&f).as_object().unwrap() {
            let result = to_value(&results[id]);
            assert_eq!(result["state"], "ok", "{id}");
            let source = ui_data_source(binding["source"].as_str().unwrap()).unwrap();
            for (name, shape) in [
                ("rows", UiDataShape::Rows),
                ("record", UiDataShape::Record),
                ("groups", UiDataShape::Groups),
            ] {
                let declared = source.shape(shape);
                assert_eq!(result.get(name).is_some(), declared.is_some(), "{id}.{name}");
                let Some(declared) = declared else { continue };
                let answered = &result[name];
                let declared_names = declared.fields.iter().map(|field| field.name).collect();
                assert_eq!(keys(&answered["fields"]), declared_names, "{id}.{name}");
                let rows = match answered.get("items") {
                    Some(items) => items.as_array().unwrap().clone(),
                    None => vec![answered["values"].clone()],
                };
                for (field, value) in rows.iter().flat_map(|row| row.as_object().unwrap()) {
                    let declared = declared.fields.iter().find(|declared| declared.name == field);
                    let about = format!("{id}.{name}.{field}");
                    let declared = declared.unwrap_or_else(|| panic!("{about} is not a declared field"));
                    match declared.r#type {
                        UiFieldType::Id => {
                            let cell = keys(value);
                            assert!(
                                cell.contains("id") && cell.is_subset(&BTreeSet::from(["id", "name"])),
                                "{about}"
                            );
                        }
                        UiFieldType::Duration | UiFieldType::Count => assert!(value.is_number(), "{about}"),
                        _ => assert!(value.is_string(), "{about}"),
                    }
                }
            }
        }
    });
}
