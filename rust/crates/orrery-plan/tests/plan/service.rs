//! PlanService without agents: registration across requests, dependency resolution, risks, decisions, artifact
//! intake, scheduling. From packages/engine/test/plan.service.test.ts.

use orrery_core::plan::{SchedulingPolicyOverrides, decision_blocks};
use orrery_js::json::{self, Value, json, to_value};
use orrery_model::{
    DecisionDecidedBy, DecisionStatus, DependencyStatus, DependencyType, PlanOriginKind, RiskLevel, RiskStatus,
    RunOutcome, RunState, RunStatus, SchedulingStrategy, WorkItemStatus,
};
use orrery_plan::{
    DecisionChoice, EnsurePlanInput, PlanChanges, Reconciled, RiskChanges, WorkItemChanges, project_work_items,
};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::{
    Fixture, art, art_of, assert_holds, assert_like, assert_matches, assert_refused, entry, fields, human, make,
    matches, origin, pluck, run_of, system,
};

fn choose(chosen: &str, decided_by: Option<DecisionDecidedBy>, rationale: Option<&str>) -> DecisionChoice {
    DecisionChoice {
        chosen: Some(chosen.to_owned()),
        decided_by,
        rationale: rationale.map(str::to_owned),
    }
}

fn agent() -> orrery_model::PlanOrigin {
    origin(PlanOriginKind::Agent)
}

/// `run(state)`: a run's log as far as the projection reads it.
pub fn dispatch_state(step_id: &str, children: Value) -> RunState {
    let state = json!({
        "run": {
            "id": "run_program",
            "workflowId": "program",
            "workflowVersion": "1",
            "status": "running",
            "workspace": { "hostId": "local", "cwd": "/w" },
            "vars": {},
            "createdAt": "t",
        },
        "stepOrder": [step_id],
        "steps": {
            step_id: {
                "id": step_id,
                "runId": "run_program",
                "nodeId": "dispatch",
                "nodeType": "custom:plan-dispatch",
                "attempt": 1,
                "status": "running",
                "inputArtifactIds": [],
                "childRunIds": [],
                "children": children,
                "skippedBranches": [],
                "scheduledAt": "t",
                "parked": false,
            },
        },
        "artifacts": {},
        "sessions": {},
        "humanInputs": {},
        "counters": {},
        "lastSeq": 1,
    });
    json::from_value(state).expect("a run state")
}

async fn finished(f: &Fixture, id: &str, item: &orrery_model::WorkItem) {
    let mut run = run_of(id, Some(item), "req_1");
    run.status = RunStatus::Completed;
    run.outcome = Some(RunOutcome::Success);
    f.plan.on_run_finished(&run).await;
}

#[test]
fn preserves_a_human_resolution_against_explicit_and_recommended_agent_choices() {
    local(async {
        let f = make();
        let p = f.plan.ensure_plan(EnsurePlanInput::default(), &system()).await.unwrap();
        let decision = json!({
            "key": "store",
            "title": "Store",
            "criteria": [{ "key": "cost", "name": "Cost" }],
            "options": [
                { "key": "a", "name": "A", "scores": { "cost": 9 } },
                { "key": "b", "name": "B", "scores": { "cost": 2 } },
            ],
        });
        f.plan.upsert_decision(&p.id, &decision, &human()).await.unwrap();
        let choice = choose("b", Some(DecisionDecidedBy::Human), Some("operator choice"));
        f.plan
            .evaluate_decision(&p.id, "store", choice, &human())
            .await
            .unwrap();
        for choice in [choose("a", None, Some("agent choice")), DecisionChoice::default()] {
            let kept = f
                .plan
                .evaluate_decision(&p.id, "store", choice, &agent())
                .await
                .unwrap();
            assert_eq!(kept.choice, "b");
            assert_like(
                &kept.decision,
                json!({ "chosen": "b", "decidedBy": "human", "rationale": "operator choice" }),
            );
        }
        assert_eq!(f.journal(&p, Some("decision.resolved")).await.len(), 1);
        f.plan.reopen_decision(&p.id, "store", &human()).await.unwrap();
        let again = f
            .plan
            .evaluate_decision(&p.id, "store", DecisionChoice::default(), &system())
            .await;
        assert_eq!(again.unwrap().choice, "a");
    });
}

#[test]
fn invalidates_a_ranking_when_reopened_or_when_matrix_inputs_change_and_journals_why() {
    local(async {
        let f = make();
        let p = f.plan.ensure_plan(EnsurePlanInput::default(), &system()).await.unwrap();
        let decision = json!({
            "key": "store",
            "title": "Store",
            "criteria": [{ "key": "cost", "name": "Cost" }],
            "options": [{ "key": "a", "name": "A", "scores": { "cost": 9 } }],
        });
        f.plan.upsert_decision(&p.id, &decision, &human()).await.unwrap();
        let evaluated = f
            .plan
            .evaluate_decision(&p.id, "store", DecisionChoice::default(), &system())
            .await;
        let mut decision = evaluated.unwrap().decision;
        assert_eq!(decision.result.as_ref().unwrap().recommended, "a");
        assert_eq!(
            f.plan.reopen_decision(&p.id, "store", &human()).await.unwrap().result,
            None
        );
        // Existing stores may contain an undecided decision carrying an old matrix result.
        decision.status = DecisionStatus::Deferred;
        f.stores.plan.decisions.put(decision).await.unwrap();
        let changed = json!({
            "key": "store",
            "title": "Store",
            "options": [{ "key": "b", "name": "B", "scores": { "cost": 4 } }],
        });
        let changed = f.plan.upsert_decision(&p.id, &changed, &human()).await.unwrap();
        assert_eq!(changed.result, None);
        let updates = f.journal(&p, Some("decision.updated")).await;
        for why in ["decision reopened", "matrix inputs changed"] {
            assert_holds(
                &updates,
                json!({ "payload": { "changes": { "result": null, "resultInvalidated": why } } }),
            );
        }
    });
}

#[test]
fn registers_work_items_with_dependencies_risks_and_decisions_resolving_refs_batch_first() {
    local(async {
        let f = make();
        let input = EnsurePlanInput {
            request_id: Some("req_1".to_owned()),
            ..EnsurePlanInput::default()
        };
        let p = f.plan.ensure_plan(input, &human()).await.unwrap();
        let input = json!({
            "requestId": "req_1",
            "items": [
                { "slug": "schema", "title": "Schema", "risks": ["migration"] },
                {
                    "slug": "api",
                    "title": "API",
                    "dependsOn": ["schema@spec", "decision:store", "soft:docs"],
                    "priority": "high",
                },
                {
                    "slug": "docs",
                    "title": "Docs",
                    "dependsOn": [{ "on": "api", "type": "informs", "stage": "spec" }, "external:legal-review"],
                },
                // billing is not registered yet
                { "slug": "later", "title": "Later", "dependsOn": ["billing"] },
            ],
            "risks": [{
                "key": "migration",
                "title": "Migration locks table",
                "likelihood": 2,
                "impact": 4,
                "mitigatedBy": ["api"],
            }],
            "decisions": [{
                "key": "store",
                "title": "Session store",
                "options": [{ "key": "cookie", "name": "Cookie" }, { "key": "redis", "name": "Redis" }],
                "blocks": ["api"],
            }],
        });
        let reg = f.register(&p, input).await;
        assert_eq!(pluck(&reg.items, "slug"), ["schema", "api", "docs", "later"]);
        assert_eq!(reg.warnings.len(), 1);
        assert_matches(&reg.warnings[0], "'later' depends on 'billing'.*external dependency");
        let snap = f.plan.snapshot(&p.id).await.unwrap();
        let id_of = |slug: &str| snap.items.iter().find(|item| item.slug == slug).unwrap().id.clone();
        let slug_of = |id: &str| snap.items.iter().find(|item| item.id == id).unwrap().slug.clone();
        let mut targets: Vec<String> = snap
            .dependencies
            .iter()
            .map(|d| {
                let target = json::stringify(&to_value(&d.target));
                format!("{}:{}:{}:{target}", slug_of(&d.from), d.r#type, d.required_by)
            })
            .collect();
        targets.sort();
        let (schema, api, docs) = (id_of("schema"), id_of("api"), id_of("docs"));
        let store = &snap.decisions[0].id;
        let mut expected = [
            format!(r#"api:blocks:start:{{"kind":"decision","decisionId":"{store}"}}"#),
            format!(r#"api:blocks:start:{{"kind":"work-item","workItemId":"{schema}","stage":"spec"}}"#),
            format!(r#"api:soft:start:{{"kind":"work-item","workItemId":"{docs}"}}"#),
            r#"docs:blocks:start:{"kind":"external","key":"legal-review"}"#.to_owned(),
            format!(r#"docs:informs:start:{{"kind":"work-item","workItemId":"{api}","stage":"spec"}}"#),
            r#"later:blocks:start:{"kind":"external","key":"billing"}"#.to_owned(),
        ];
        expected.sort();
        assert_eq!(targets, expected);
        assert_like(
            &snap.risks[0],
            json!({ "key": "migration", "affects": [schema], "mitigatedBy": [api] }),
        );
        assert_like(&snap.decisions[0], json!({ "key": "store", "status": "open" }));
        assert_eq!(decision_blocks(store, &snap.dependencies), std::slice::from_ref(&api));
        assert_eq!(p.request_ids, ["req_1"]);

        // Schedule: only schema is ready; api waits on spec + decision; docs on the external; later on billing.
        assert_like(
            &f.compact(&p).await,
            json!({
                "ready": [{ "slug": "schema" }],
                "waiting": [{ "slug": "api" }, { "slug": "docs" }, { "slug": "later" }],
            }),
        );

        // A stage-level dependency clears as soon as the artifact exists, before the item is done.
        let spec = art("art_spec", "spec", json!({ "status": "ready" }));
        f.plan.record_produced(&schema, &spec, &system()).await.unwrap();
        let evals = f.plan.evaluate_dependencies_of(&api, None).await.unwrap();
        let mut standings: Vec<String> = evals
            .iter()
            .map(|e| format!("{} {}", e.dependency.r#type, to_value(&e.state)))
            .collect();
        standings.sort();
        // spec ok; soft:docs and the decision still open
        let expected = [r#"blocks "satisfied""#, r#"blocks "waiting""#, r#"soft "waiting""#];
        assert_eq!(standings, expected);

        // Deciding through the matrix unblocks api.
        let decision = json!({
            "key": "store",
            "title": "Session store",
            "criteria": [{ "key": "simple", "name": "Simple", "weight": 1 }],
            "options": [
                { "key": "cookie", "name": "Cookie", "scores": { "simple": 9 } },
                { "key": "redis", "name": "Redis", "scores": { "simple": 4 } },
            ],
        });
        f.plan.upsert_decision(&p.id, &decision, &agent()).await.unwrap();
        let decided = f
            .plan
            .evaluate_decision(&p.id, "store", DecisionChoice::default(), &agent())
            .await
            .unwrap();
        assert_eq!(decided.choice, "cookie");
        assert_like(&decided.decision, json!({ "status": "decided", "decidedBy": "matrix" }));
        let evals = to_value(&f.plan.evaluate_dependencies_of(&api, None).await.unwrap());
        let on_decision = evals.as_array().unwrap().iter();
        let on_decision: Vec<Value> = on_decision
            .filter(|e| e["dependency"]["target"]["kind"] == "decision")
            .cloned()
            .collect();
        assert_like(
            &on_decision,
            json!([{ "state": "satisfied", "detail": "decision store = cookie" }]),
        );
        // schema was never dispatched here; api no longer waits
        assert_eq!(fields(&f.compact(&p).await["ready"], "slug"), ["schema", "api"]);
        let types = pluck(&f.journal(&p, None).await, "type");
        for kind in [
            "plan.created",
            "request.linked",
            "work-item.added",
            "dependency.added",
            "risk.raised",
            "decision.opened",
            "work-item.updated",
            "dependency.resolved",
            "decision.resolved",
        ] {
            assert!(types.iter().any(|known| known == kind), "no {kind} in {types:?}");
        }

        // A later request registers `billing`: the placeholder binds to it.
        let input = json!({
            "requestId": "req_2",
            "items": [{ "slug": "billing", "title": "Billing" }, { "slug": "api", "title": "Another API" }],
        });
        let reg2 = f.register(&p, input).await;
        assert_eq!(reg2.warnings.len(), 1);
        assert_matches(&reg2.warnings[0], "slug 'api' already exists.*registered as 'api-2'");
        let snap2 = f.snapshot(&p).await;
        let later = entry(&snap2["dependencies"], "from", &id_of("later"));
        assert_eq!(
            later["target"],
            json!({ "kind": "work-item", "workItemId": reg2.items[0].id })
        );
        assert!(!f.journal(&p, Some("dependency.bound")).await.is_empty());
        let roadmap = f.plan.get_plan("roadmap").await.unwrap().unwrap();
        assert_eq!(roadmap.request_ids, ["req_1", "req_2"]);
        let of_run = f.plan.plan_for_run(&run_of("run_x", None, "req_2")).await.unwrap();
        assert_eq!(of_run.unwrap().id, p.id);

        // Human overrides: waive the external, accept a risk, explain.
        let dependencies = snap2["dependencies"].as_array().unwrap();
        let external = dependencies
            .iter()
            .find(|d| d["target"]["key"] == "legal-review")
            .unwrap();
        let external = external["id"].as_str().unwrap();
        let why = Some("legal signed off by email");
        f.plan
            .resolve_dependency(external, DependencyStatus::Waived, why, &human())
            .await
            .unwrap();
        let ready = fields(&f.compact(&p).await["ready"], "slug");
        assert!(ready.iter().any(|slug| slug == "docs"), "{ready:?}");
        let lines = f.plan.explain(&p.id, "docs").await.unwrap();
        for pattern in [
            "^docs: pending",
            "^ready - position",
            r"dependency \(blocks\): waived: legal signed off",
        ] {
            assert!(
                lines.iter().any(|line| matches(line, pattern)),
                "no {pattern} in {lines:?}"
            );
        }
    });
}

#[test]
fn ingests_artifact_signals_risks_attach_to_the_producing_item_dependencies_are_discovered_decisions_decided() {
    local(async {
        let f = make();
        let p = f.ensure("k", Some("req_1")).await;
        let input = json!({
            "requestId": "req_1",
            "items": [{ "slug": "a", "title": "A" }, { "slug": "b", "title": "B" }],
        });
        let reg = f.register(&p, input).await;
        let (a, b) = (&reg.items[0], &reg.items[1]);
        let spec = art_of(
            "art_1",
            "spec",
            json!({
                "status": "ready",
                "risk": "medium",
                "risks": [
                    "Third-party rate limits",
                    { "key": "pii", "title": "PII in logs", "likelihood": 3, "impact": 5, "affects": ["b"] },
                ],
                "dependencies": ["b#build"],
                "decisions": [{
                    "key": "queue",
                    "title": "Queue tech",
                    "options": [{ "key": "sqs", "name": "SQS" }],
                    "chosen": "sqs",
                    "rationale": "already in use",
                }],
            }),
            "run_a",
        );
        let run_a = run_of("run_a", Some(a), "req_1");
        f.plan.on_artifact_recorded(&run_a, &spec).await;
        let snap = f.snapshot(&p).await;
        assert_eq!(
            entry(&snap["items"], "id", &a.id)["produced"],
            json!({ "spec": "art_1" })
        );
        let risks = snap["risks"].as_array().unwrap().iter();
        let risks: Vec<Value> = risks.map(|risk| json!([risk["key"], risk["affects"]])).collect();
        assert_eq!(
            risks,
            [json!(["third-party-rate-limits", [a.id]]), json!(["pii", [b.id]])]
        );
        let dependencies = snap["dependencies"].as_array().unwrap();
        assert_eq!(dependencies.len(), 1);
        assert_eq!(dependencies[0]["from"], a.id.as_str());
        assert_eq!(
            dependencies[0]["target"],
            json!({ "kind": "work-item", "workItemId": b.id })
        );
        assert_eq!(dependencies[0]["requiredBy"], "build");
        assert_eq!(
            dependencies[0]["origin"],
            json!({ "kind": "artifact", "artifactId": "art_1", "runId": "run_a" })
        );
        assert_like(
            &snap["decisions"][0],
            json!({
                "key": "queue",
                "status": "decided",
                "chosen": "sqs",
                "decidedBy": "agent",
                "rationale": "already in use",
            }),
        );
        // The same artifact again is idempotent.
        f.plan.on_artifact_recorded(&run_a, &spec).await;
        assert_eq!(f.plan.snapshot(&p.id).await.unwrap().dependencies.len(), 1);
        // Upstream context for a: b's artifacts once b produces something.
        let implementation = art_of("art_2", "implementation", json!({ "status": "done" }), "run_b");
        f.stores
            .artifacts
            .put(implementation.clone(), b"# done".to_vec())
            .await
            .unwrap();
        f.plan.record_produced(&b.id, &implementation, &system()).await.unwrap();
        let upstream = f.plan.upstream_context(&a.id).await.unwrap();
        assert_like(&upstream, json!([{ "slug": "b", "requiredBy": "build" }]));
        assert_eq!(
            to_value(&upstream[0].artifacts),
            json!({ "implementation": { "id": "art_2", "data": { "status": "done" } } })
        );
        // Run completion marks the item and reconciles.
        finished(&f, "run_b", b).await;
        let standing = f.plan.evaluate_dependencies_of(&a.id, Some("build")).await.unwrap();
        assert_eq!(to_value(&standing[0].state), json!("satisfied"));
        assert_eq!(standing[0].detail, "b is done");
    });
}

#[test]
fn does_not_re_decide_a_decision_the_artifact_intake_already_decided_with_the_same_choice() {
    local(async {
        let f = make();
        let p = f.ensure("k", Some("req_1")).await;
        let input = json!({
            "requestId": "req_1",
            "items": [{ "slug": "api", "title": "API", "dependsOn": ["decision:store"] }],
            "decisions": [{
                "key": "store",
                "title": "Session store",
                "options": [{ "key": "cookie", "name": "Cookie" }, { "key": "redis", "name": "Redis" }],
                "blocks": ["api"],
            }],
        });
        f.register(&p, input).await;
        let definition = json!({
            "key": "store",
            "title": "Session store",
            "criteria": [{ "key": "simple", "name": "Simplicity", "weight": 1 }],
            "options": [
                { "key": "cookie", "name": "Cookie", "scores": { "simple": 9 } },
                { "key": "redis", "name": "Redis", "scores": { "simple": 4 } },
            ],
        });
        let mut data = definition.clone();
        data["chosen"] = "cookie".into();
        data["rationale"] = "v1 favours simplicity".into();
        let matrix = art_of("art_m", "decision-matrix", data, "run_decide");

        // The decide loop's agent step records the matrix: intake decides it, since it carries a valid `chosen`.
        f.plan
            .on_artifact_recorded(&run_of("run_decide", None, "req_1"), &matrix)
            .await;
        assert_like(
            &f.snapshot(&p).await["decisions"][0],
            json!({ "key": "store", "status": "decided", "chosen": "cookie", "decidedBy": "agent" }),
        );

        // Then `custom:decision-matrix` submits the very same artifact (see resolve_matrix_choice): upsert, then
        // evaluate.
        let mut by_agent = agent();
        by_agent.run_id = Some("run_decide".to_owned());
        by_agent.artifact_id = Some("art_m".to_owned());
        let decision = f.plan.upsert_decision(&p.id, &definition, &by_agent).await.unwrap();
        let choice = choose("cookie", Some(DecisionDecidedBy::Agent), Some("v1 favours simplicity"));
        let evaluated = f
            .plan
            .evaluate_decision(&p.id, &decision.id, choice, &by_agent)
            .await
            .unwrap();
        assert_eq!(evaluated.choice, "cookie");
        assert_like(
            &evaluated.decision,
            json!({
                "status": "decided",
                "chosen": "cookie",
                "decidedBy": "agent",
                "rationale": "v1 favours simplicity",
            }),
        );
        assert_eq!(evaluated.result.unwrap().recommended, "cookie");

        let resolved = f.journal(&p, Some("decision.resolved")).await;
        assert_eq!(resolved.len(), 1);
        assert_eq!(
            resolved[0]["origin"],
            json!({ "kind": "artifact", "artifactId": "art_m", "runId": "run_decide" })
        );
        assert_like(
            &resolved[0]["payload"],
            json!({ "chosen": "cookie", "decidedBy": "agent" }),
        );
        assert_eq!(f.journal(&p, Some("dependency.resolved")).await.len(), 1);

        // A different choice is a real re-decision (a human overriding via `orrery plan decide`) and is
        // journalled ...
        let choice = choose("redis", Some(DecisionDecidedBy::Human), Some("revocation matters"));
        let overridden = f
            .plan
            .evaluate_decision(&p.id, "store", choice, &human())
            .await
            .unwrap();
        let expected = json!({ "chosen": "redis", "decidedBy": "human", "rationale": "revocation matters" });
        assert_like(&overridden.decision, expected.clone());
        assert_eq!(f.journal(&p, Some("decision.resolved")).await.len(), 2);
        // ... while repeating it changes nothing.
        let choice = choose("redis", Some(DecisionDecidedBy::Human), None);
        f.plan
            .evaluate_decision(&p.id, "store", choice, &human())
            .await
            .unwrap();
        assert_eq!(f.journal(&p, Some("decision.resolved")).await.len(), 2);
        assert_like(&f.snapshot(&p).await["decisions"][0], expected);
    });
}

#[test]
fn serialises_intake_so_concurrent_sibling_runs_cannot_duplicate_a_risk_or_re_resolve_a_dependency() {
    local(async {
        let f = make();
        let p = f.ensure("k", Some("req_1")).await;
        let input = json!({
            "requestId": "req_1",
            "items": [
                { "slug": "a", "title": "A" },
                { "slug": "b", "title": "B" },
                { "slug": "c", "title": "C", "dependsOn": ["a@spec"] },
            ],
        });
        let reg = f.register(&p, input).await;

        // All three siblings record a spec at the same moment, each declaring the same risk key.
        let risks = json!([{ "key": "flaky-tests", "title": "Flaky integration tests", "likelihood": 2, "impact": 2 }]);
        let intakes = reg.items.iter().enumerate().map(|(index, item)| {
            let run = run_of(&format!("run_{}", item.slug), Some(item), "req_1");
            let data = json!({ "status": "ready", "risks": risks });
            let spec = art_of(&format!("art_{index}"), "spec", data, &run.id);
            let plan = &f.plan;
            async move { plan.on_artifact_recorded(&run, &spec).await }
        });
        futures_util::future::join_all(intakes).await;

        let snap = f.plan.snapshot(&p.id).await.unwrap();
        assert_eq!(pluck(&snap.risks, "key"), ["flaky-tests"]);
        let mut affects = snap.risks[0].affects.clone();
        affects.sort();
        let mut ids = pluck(&reg.items, "id");
        ids.sort();
        assert_eq!(affects, ids);
        assert_eq!(f.journal(&p, Some("risk.raised")).await.len(), 1);
        // c's stage dependency on a clears exactly once, however many intakes reconciled.
        let resolved = f.journal(&p, Some("dependency.resolved")).await;
        assert_eq!(resolved.len(), 1);
        assert_eq!(
            resolved[0]["payload"],
            json!({
                "dependencyId": snap.dependencies[0].id,
                "status": "satisfied",
                "resolution": "a produced spec",
            })
        );
        assert_eq!(snap.dependencies.len(), 1);
    });
}

#[test]
fn reports_a_rejected_signal_without_dropping_the_ones_behind_it() {
    local(async {
        let f = make();
        let p = f.ensure("k", Some("req_1")).await;
        let input = json!({ "requestId": "req_1", "items": [{ "slug": "a", "title": "A" }] });
        let reg = f.register(&p, input).await;
        let data = json!({
            "status": "ready",
            "decisions": [
                // not one of the options
                {
                    "key": "queue",
                    "title": "Queue tech",
                    "options": [{ "key": "sqs", "name": "SQS" }],
                    "chosen": "kafka",
                },
                { "key": "cache", "title": "Cache", "options": [{ "key": "redis", "name": "Redis" }], "chosen": "redis" },
            ],
            "risks": ["Rate limits"],
            // not a dependency reference
            "dependencies": [42],
        });
        let run = run_of("run_a", Some(&reg.items[0]), "req_1");
        let issues = f.plan.on_artifact_recorded(&run, &art("art_1", "spec", data)).await;
        assert_eq!(issues.len(), 2);
        assert_matches(&issues[0], r"dependencies\[0\]: not a dependency reference");
        assert_matches(&issues[1], "decision 'queue'.*'kafka' is not one of sqs");

        let snap = f.snapshot(&p).await;
        let decisions = snap["decisions"].as_array().unwrap().iter();
        let decisions: Vec<Value> = decisions
            .map(|d| json!([d["key"], d["status"], d.get("chosen")]))
            .collect();
        assert_eq!(
            decisions,
            [json!(["queue", "open", null]), json!(["cache", "decided", "redis"])]
        );
        assert_eq!(fields(&snap["risks"], "key"), ["rate-limits"]);
        let rejected = f.journal(&p, Some("signals.rejected")).await;
        assert_eq!(rejected.len(), 1);
        assert_eq!(
            rejected[0]["payload"],
            json!({ "artifactId": "art_1", "runId": "run_a", "issues": issues })
        );
    });
}

#[test]
fn scores_risks_on_the_plans_matrix_thresholds_follow_the_scale_ratings_must_fit_it_omitted_ratings_sit_mid_grid() {
    local(async {
        let f = make();
        let matrix = |matrix: Value| json::from_value(matrix).expect("a matrix");
        let input = EnsurePlanInput {
            key: Some("small".to_owned()),
            risk_matrix: Some(matrix(json!({ "scale": 3 }))),
            ..EnsurePlanInput::default()
        };
        let p = f.plan.ensure_plan(input, &system()).await.unwrap();
        assert_eq!(
            to_value(&p.risk_matrix),
            json!({ "scale": 3, "thresholds": { "medium": 2, "high": 4, "critical": 6 } })
        );
        let input = json!({ "requestId": "req_1", "items": [{ "slug": "a", "title": "A" }] });
        let reg = f.register(&p, input).await;

        // A 3 x 3 is critical on this grid (it would be low-medium on the 5x5 defaults) ...
        let worst = json!({ "key": "worst", "title": "Worst", "likelihood": 3, "impact": 3, "affects": ["a"] });
        f.plan.upsert_risk(&p.id, &worst, &human()).await.unwrap();
        assert_like(
            &f.schedule(&p).await.held,
            json!([{ "slug": "a", "level": "critical" }]),
        );
        // ... an omitted rating is the midpoint of the grid, not a fixed 3 ...
        let vague = json!({ "key": "vague", "title": "Vague" });
        let vague = f.plan.upsert_risk(&p.id, &vague, &human()).await.unwrap();
        assert_eq!((vague.likelihood, vague.impact), (2, 2));
        // ... and a rating off the grid is refused, on creation and on update.
        let big = json!({ "key": "big", "title": "Big", "likelihood": 4, "impact": 1 });
        assert_refused(
            f.plan.upsert_risk(&p.id, &big, &human()).await,
            r"risk 'big': likelihood=4 outside the plan's risk matrix \(1\.\.3\)",
        );
        let changes = RiskChanges {
            impact: Some(5),
            ..RiskChanges::default()
        };
        assert_refused(
            f.plan.update_risk(&p.id, "vague", changes, &human()).await,
            "risk 'vague': impact=5 outside",
        );
        let risk_keys = async || {
            let mut keys = fields(&f.snapshot(&p).await["risks"], "key");
            keys.sort();
            keys
        };
        assert_eq!(risk_keys().await, ["vague", "worst"]);

        // Artifact intake reports the bad rating as a rejected signal and keeps the rest.
        let data = json!({
            "status": "ready",
            "risks": [
                { "key": "off-grid", "title": "Off grid", "likelihood": 5, "impact": 5 },
                { "key": "fine", "title": "Fine", "likelihood": 1, "impact": 2 },
            ],
        });
        let run = run_of("run_a", Some(&reg.items[0]), "req_1");
        let issues = f
            .plan
            .on_artifact_recorded(&run, &art_of("art_1", "spec", data, "run_a"))
            .await;
        assert_eq!(issues.len(), 1);
        assert_matches(&issues[0], "risk 'off-grid': likelihood=5, impact=5 outside");
        assert_eq!(risk_keys().await, ["fine", "vague", "worst"]);

        // A matrix that cannot be satisfied is refused up front.
        let input = EnsurePlanInput {
            key: Some("broken".to_owned()),
            risk_matrix: Some(matrix(json!({ "scale": 3, "thresholds": { "critical": 16 } }))),
            ..EnsurePlanInput::default()
        };
        assert_refused(
            f.plan.ensure_plan(input, &system()).await,
            "critical=16 is unreachable on a 3x3 grid",
        );
        let changes = PlanChanges {
            risk_matrix: Some(matrix(json!({ "thresholds": { "medium": 4, "high": 2 } }))),
            ..PlanChanges::default()
        };
        assert_refused(
            f.plan.update_plan(&p.id, changes, &human()).await,
            "strictly increasing",
        );
    });
}

#[test]
fn holds_items_above_the_risk_appetite_until_the_risk_is_accepted_honouring_plan_policy() {
    local(async {
        let f = make();
        let input = EnsurePlanInput {
            key: Some("strict".to_owned()),
            policy: Some(SchedulingPolicyOverrides {
                risk_appetite: Some(RiskLevel::Low),
                strategy: Some(SchedulingStrategy::RiskFirst),
                ..SchedulingPolicyOverrides::default()
            }),
            ..EnsurePlanInput::default()
        };
        let p = f.plan.ensure_plan(input, &system()).await.unwrap();
        let input = json!({
            "requestId": "req_1",
            "items": [{ "slug": "x", "title": "X", "risks": ["big"] }, { "slug": "y", "title": "Y" }],
            "risks": [{ "key": "big", "title": "Big", "likelihood": 3, "impact": 3 }],
        });
        let reg = f.register(&p, input).await;
        let schedule = f.schedule(&p).await;
        assert_eq!(pluck(&schedule.held, "slug"), ["x"]);
        assert_eq!(pluck(&schedule.ready, "slug"), ["y"]);
        let changes = RiskChanges {
            status: Some(RiskStatus::Accepted),
            ..RiskChanges::default()
        };
        f.plan.update_risk(&p.id, "big", changes, &human()).await.unwrap();
        assert_eq!(pluck(&f.schedule(&p).await.ready, "slug"), ["x", "y"]);
        assert_eq!(to_value(&reg.items[0])["priority"], "normal");
        assert_eq!(f.journal(&p, Some("risk.updated")).await.len(), 1);
    });
}

#[test]
fn rejects_malformed_references_at_intake_and_warns_about_valid_self_dependencies() {
    local(async {
        let f = make();
        let p = f.ensure("k", Some("req_1")).await;
        let input = json!({
            "requestId": "req_1",
            "items": [{ "slug": "a", "title": "A", "dependsOn": ["@spec"] }],
        });
        assert_refused(f.try_register(&p, input).await, "invalid dependency reference");
        assert_eq!(f.plan.snapshot(&p.id).await.unwrap().items, []);
        let input = json!({
            "requestId": "req_1",
            "items": [{ "slug": "a", "title": "A", "dependsOn": ["a", "b"] }, { "slug": "b", "title": "B" }],
        });
        let reg = f.register(&p, input).await;
        let (a, b) = (&reg.items[0], &reg.items[1]);
        assert_eq!(reg.warnings.len(), 1);
        assert_matches(&reg.warnings[0], "work item 'a' cannot depend on itself");
        let on_b = json!({ "kind": "work-item", "workItemId": b.id });
        assert_eq!(reg.dependencies.len(), 1);
        assert_eq!(reg.dependencies[0].from, a.id);
        assert_eq!(to_value(&reg.dependencies[0].target), on_b);
        assert_like(
            &f.compact(&p).await,
            json!({ "cycles": [], "ready": [{ "slug": "b" }], "waiting": [{ "slug": "a" }] }),
        );
        let add = async |on: &str| {
            let on = json::from_value(json!(on)).expect("a reference");
            f.plan.add_dependency(&p.id, "a", &on, &human()).await
        };
        assert_refused(add("a").await, "cannot depend on itself");
        assert_refused(add("b@").await, "invalid dependency reference 'b@'");
        // Artifact intake reports the bad reference as an issue and keeps the one behind it.
        let data = json!({ "status": "ready", "dependencies": ["#build", "external:legal#build"] });
        let run = run_of("run_a", Some(a), "req_1");
        let issues = f
            .plan
            .on_artifact_recorded(&run, &art_of("art_1", "spec", data, "run_a"))
            .await;
        assert_eq!(issues, ["dependencies[0]: invalid dependency reference '#build'"]);
        let snap = f.plan.snapshot(&p.id).await.unwrap();
        let targets: Vec<Value> = snap.dependencies.iter().map(|d| to_value(&d.target)).collect();
        assert_eq!(targets.len(), 2);
        assert!(targets.contains(&on_b), "{targets:?}");
        assert!(
            targets.contains(&json!({ "kind": "external", "key": "legal" })),
            "{targets:?}"
        );
        assert_eq!(f.journal(&p, Some("signals.rejected")).await.len(), 1);
    });
}

#[test]
fn keeps_a_satisfied_stage_dependency_when_its_upstream_fails_after_producing_the_stage() {
    local(async {
        let f = make();
        let p = f.ensure("k", Some("req_1")).await;
        let input = json!({
            "requestId": "req_1",
            "items": [
                { "slug": "up", "title": "Up" },
                { "slug": "by-stage", "title": "By stage", "dependsOn": ["up@spec"] },
                { "slug": "whole", "title": "Whole", "dependsOn": ["up"] },
            ],
        });
        let items = f.register(&p, input).await.items;
        let (up, by_stage, whole) = (&items[0].id, &items[1].id, &items[2].id);
        let dep_of = async |from: &str| entry(&f.snapshot(&p).await["dependencies"], "from", from).clone();
        let spec = art("art_spec", "spec", json!({ "status": "ready" }));
        f.plan.record_produced(up, &spec, &system()).await.unwrap();
        let produced = json!({ "status": "satisfied", "resolution": "up produced spec" });
        assert_like(&dep_of(by_stage).await, produced.clone());
        assert_like(&dep_of(whole).await, json!({ "status": "open" }));

        let failed = WorkItemChanges {
            status: Some(WorkItemStatus::Failed),
            ..WorkItemChanges::default()
        };
        f.plan.update_work_item(up, failed, &system()).await.unwrap();
        let whole_dep = dep_of(whole).await["id"].as_str().unwrap().to_owned();
        let expected = Reconciled {
            satisfied: Vec::new(),
            failed: vec![whole_dep],
        };
        assert_eq!(f.plan.reconcile(&p.id, &system()).await.unwrap(), expected);
        assert_like(&dep_of(by_stage).await, produced); // sticky
        assert_like(
            &dep_of(whole).await,
            json!({ "status": "failed", "resolution": "up is failed" }),
        );
        let compact = f.compact(&p).await;
        assert_eq!(fields(&compact["ready"], "slug"), ["by-stage"]);
        assert_eq!(
            compact["unschedulable"],
            json!([{ "slug": "whole", "reason": "up is failed" }])
        );
        assert_eq!(compact["failed"], json!(["up"]));
        // The journal records when the stage cleared and when the plain edge failed: once each, whatever
        // reconciles again.
        f.plan.reconcile(&p.id, &system()).await.unwrap();
        let resolved = f.journal(&p, Some("dependency.resolved")).await;
        let statuses: Vec<&Value> = resolved.iter().map(|entry| &entry["payload"]["status"]).collect();
        assert_eq!(statuses, [&json!("satisfied"), &json!("failed")]);
        let lines = f.plan.explain(&p.id, "by-stage").await.unwrap();
        assert!(
            lines.contains(&"dependency (blocks): up produced spec".to_owned()),
            "{lines:?}"
        );
    });
}

#[test]
fn a_superseded_decision_fails_its_dependants_a_deferred_one_keeps_them_waiting_and_reopening_is_evaluated_live() {
    local(async {
        let f = make();
        let p = f.ensure("k", Some("req_1")).await;
        let input = json!({
            "requestId": "req_1",
            "items": [{ "slug": "api", "title": "API", "dependsOn": ["decision:store"] }],
            "decisions": [{
                "key": "store",
                "title": "Session store",
                "options": [{ "key": "cookie", "name": "Cookie" }],
            }],
        });
        let api = f.register(&p, input).await.items.remove(0);
        let decision = f.plan.snapshot(&p.id).await.unwrap().decisions.remove(0);
        let dep = async || f.plan.snapshot(&p.id).await.unwrap().dependencies.remove(0);
        let put = async |status: DecisionStatus| {
            let mut decision = decision.clone();
            decision.status = status;
            f.stores.plan.decisions.put(decision).await.unwrap();
        };
        let waits_on = |schedule: &orrery_core::plan::Schedule| -> Vec<Vec<String>> {
            schedule
                .waiting
                .iter()
                .map(|waiting| pluck(&waiting.waiting_on, "detail"))
                .collect()
        };

        put(DecisionStatus::Deferred).await;
        assert_eq!(f.plan.reconcile(&p.id, &system()).await.unwrap(), Reconciled::default());
        let schedule = f.schedule(&p).await;
        assert_eq!(waits_on(&schedule), [["waiting for decision store (deferred)"]]);
        assert_like(
            &schedule.open_decisions,
            json!([{ "key": "store", "blocks": [api.id] }]),
        );

        put(DecisionStatus::Superseded).await;
        let expected = Reconciled {
            satisfied: Vec::new(),
            failed: vec![dep().await.id],
        };
        assert_eq!(f.plan.reconcile(&p.id, &system()).await.unwrap(), expected);
        assert_like(
            &dep().await,
            json!({ "status": "failed", "resolution": "decision store was superseded" }),
        );
        let schedule = f.schedule(&p).await;
        assert_like(
            &schedule.unschedulable,
            json!([{ "slug": "api", "reason": "decision store was superseded" }]),
        );
        assert_eq!(schedule.open_decisions, []);
        let lines = f.plan.explain(&p.id, "api").await.unwrap();
        assert!(
            lines.contains(&"cannot run: decision store was superseded".to_owned()),
            "{lines:?}"
        );

        // Reopening restores both the persisted dependency and the live schedule.
        f.plan.reopen_decision(&p.id, "store", &human()).await.unwrap();
        assert_eq!(dep().await.status, DependencyStatus::Open);
        let schedule = f.schedule(&p).await;
        assert_eq!(schedule.unschedulable, []);
        assert_eq!(waits_on(&schedule), [["waiting for decision store"]]);
        assert_eq!(f.journal(&p, Some("dependency.resolved")).await.len(), 2);
    });
}

#[test]
fn follows_the_run_log_projection_journals_what_it_wrote_and_never_overwrites_a_projected_status() {
    local(async {
        let f = make();
        let p = f.ensure("proj", None).await;
        let input = json!({
            "requestId": "req_1",
            "items": [
                { "slug": "up", "title": "Up" },
                { "slug": "down", "title": "Down", "dependsOn": ["up"] },
                { "slug": "orphan", "title": "Orphan", "dependsOn": ["external:legal"] },
            ],
        });
        let items = f.register(&p, input).await.items;
        let (up, down, orphan) = (&items[0].id, &items[1].id, &items[2].id);
        let now = orrery_base::Clock::iso_now(&*f.clock);

        // A dispatch step's log: `up` spawned and finished, `down` never started.
        let children = json!([{ "runId": "run_up", "workItemId": up, "status": "completed", "outcome": "success" }]);
        let changes = project_work_items(&f.stores, &dispatch_state("step_1", children), &now)
            .await
            .unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].previous, WorkItemStatus::Pending);
        assert_eq!(changes[0].changes.status, WorkItemStatus::Done);
        assert_eq!(changes[0].changes.run_id, Some(Some("run_up".to_owned())));
        f.plan.on_work_items_projected(&changes, Some("run_program")).await;

        // The journal holds the transition the documents show ...
        let updates = f.journal(&p, Some("work-item.updated")).await;
        assert_eq!(updates.len(), 1);
        assert_eq!(
            updates[0]["origin"],
            json!({ "kind": "system", "runId": "run_program" })
        );
        assert_eq!(
            updates[0]["payload"],
            json!({ "workItemId": up, "changes": { "status": "done", "runId": "run_up", "from": "pending" } })
        );
        // ... and the dependency it cleared was reconciled by the same hook.
        assert_like(
            entry(&f.snapshot(&p).await["dependencies"], "from", down),
            json!({ "status": "satisfied" }),
        );

        // A deferral marks an item the scheduler cannot offer, and is idempotent.
        let defer = async |id: &str, reason: &str| {
            f.plan.defer_work_item(id, reason, true, &system()).await.unwrap();
        };
        let item = async |id: &str| f.stores.work_items.get(id).await.unwrap().unwrap();
        defer(orphan, "waiting on external 'legal'").await;
        defer(orphan, "waiting on external 'legal'").await;
        assert_like(
            &item(orphan).await,
            json!({ "status": "blocked", "deferredReason": "waiting on external 'legal'" }),
        );
        assert_eq!(f.journal(&p, Some("dispatch.deferred")).await.len(), 1);

        // But it refuses to walk back over a status the projection wrote.
        defer(up, "held for risk").await;
        assert_like(
            &item(up).await,
            json!({ "status": "done", "deferredReason": "held for risk" }),
        );

        // Starting a deferred item clears the reason as part of the projection, not as a separate write.
        let children = json!([{ "runId": "run_orphan", "workItemId": orphan }]);
        let changes = project_work_items(&f.stores, &dispatch_state("step_2", children), &now)
            .await
            .unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].changes.status, WorkItemStatus::InProgress);
        assert_eq!(changes[0].changes.run_id, Some(Some("run_orphan".to_owned())));
        assert!(changes[0].changes.clears_deferral);
        let started = item(orphan).await;
        assert_eq!(started.status, WorkItemStatus::InProgress);
        assert_eq!(started.deferred_reason, None);
    });
}

/// Only the soft edges are left out of what a step waits for, so the types matter to it.
#[test]
fn an_evaluation_names_the_type_of_each_dependency() {
    local(async {
        let f = make();
        let p = f.ensure("k", None).await;
        let input = json!({
            "requestId": "req_1",
            "items": [
                { "slug": "a", "title": "A", "dependsOn": ["soft:b#build", "b#build"] },
                { "slug": "b", "title": "B" },
            ],
        });
        let reg = f.register(&p, input).await;
        let standings = f
            .plan
            .evaluate_dependencies_of(&reg.items[0].id, Some("build"))
            .await
            .unwrap();
        let types: Vec<DependencyType> = standings.iter().map(|standing| standing.dependency.r#type).collect();
        assert!(
            types.contains(&DependencyType::Soft) && types.contains(&DependencyType::Blocks),
            "{types:?}"
        );
        assert_eq!(
            f.plan
                .evaluate_dependencies_of(&reg.items[0].id, Some("review"))
                .await
                .unwrap(),
            []
        );
    });
}
