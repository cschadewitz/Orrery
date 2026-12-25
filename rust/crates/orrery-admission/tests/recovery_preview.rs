//! From packages/engine/test/recovery-preview.test.ts (#357): recovery eligibility and previews are
//! read-only, honest about effects, and fail safely. The cases of the seed of a checkpoint attempt and of
//! Resume's refusals are Rust's own: TypeScript reaches both through the orchestrator.

use std::cell::Cell;

use orrery_admission::checkpoint_attempt::{CheckpointSeedOptions, checkpoint_seed, resume_blocked};
use orrery_admission::recovery_preview::{RecoveryPreviewOptions, preview_recovery};
use orrery_base::{ErrorCode, Json, json};
use orrery_core::{inline_workflow_definition, workflow_revision};
use orrery_js::json::{from_value, to_value};
use orrery_model::{
    Artifact, OrreryEventInput, RecoveryAssessment, RecoveryBlocker, RecoveryCheckpoint, RecoveryEffect, RecoveryKind,
    RecoveryOption, RecoveryReadiness, RecoveryStep, WorkflowDefinition,
};
use orrery_run::orchestrator::run_lease_resource;
use orrery_store::{LeaseRequest, Stores, memory_stores};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

fn workflow(value: Json) -> WorkflowDefinition {
    let mut fields = json!({ "id": "wf", "name": "wf", "version": "1", "start": "start", "edges": [] });
    fields
        .as_object_mut()
        .unwrap()
        .extend(value.as_object().unwrap().clone());
    use orrery_schema::Parse as _;
    WorkflowDefinition::parse(&fields).unwrap()
}

fn definition() -> WorkflowDefinition {
    workflow(json!({ "nodes": { "start": { "type": "start" } } }))
}

async fn append(stores: &Stores, run_id: &str, kind: &str, payload: Json) {
    let input = json!({ "type": kind, "runId": run_id, "payload": payload });
    stores
        .events
        .append(from_value::<OrreryEventInput>(input).unwrap())
        .await
        .unwrap();
}

/// A prompt sent to the agent: durable evidence the step may have acted outside Orrery.
async fn turn(stores: &Stores, run_id: &str, step: &str) {
    let payload =
        json!({ "stepRunId": step, "sessionId": "sess", "promptHash": "h", "promptPreview": "p", "followUp": 0 });
    append(stores, run_id, "agent.turn.started", payload).await;
}

async fn started(stores: &Stores, run_id: &str, step: &str, node: &str, node_type: &str) {
    let scheduled = json!({ "stepRunId": step, "nodeId": node, "nodeType": node_type, "attempt": 1 });
    append(stores, run_id, "step.scheduled", scheduled).await;
    let started = json!({ "stepRunId": step, "inputArtifactIds": [] });
    append(stores, run_id, "step.started", started).await;
}

fn created(workflow_id: &str, more: Json) -> Json {
    let workspace = json!({ "hostId": "local", "cwd": "/tmp/w" });
    let mut payload = json!({ "workflowId": workflow_id, "workflowVersion": "1", "workspace": workspace, "vars": {} });
    payload
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    payload
}

fn artifact(id: &str, step: &str) -> Artifact {
    from_value(json!({
        "id": id, "kind": "spec", "name": id, "mediaType": "text/markdown", "contentHash": "0".repeat(64),
        "size": 1, "version": 1, "producedBy": { "runId": "run_1", "stepRunId": step }, "parents": [], "data": {},
        "createdAt": "2026-11-22T00:00:00.000Z",
    }))
    .unwrap()
}

struct Failed {
    actor: Option<&'static str>,
    stored: bool,
    revision: Option<&'static str>,
    generation: bool,
    reviewed: bool,
}

const FAILED: Failed = Failed {
    actor: None,
    stored: true,
    revision: None,
    generation: true,
    reviewed: true,
};

/// spec (agent, done) -> review (gate, answered) -> build (agent, started then failed) -> run failed.
async fn failed_run(options: Failed) -> Stores {
    let stores = memory_stores(None);
    let revision = options
        .revision
        .map_or_else(|| workflow_revision(&definition()), str::to_owned);
    let mut more = json!({
        "provenance": {
            "configGeneration": "gen_1",
            "workflow": { "id": "wf", "version": "1", "revision": revision },
            "inputs": [],
            "selections": [
                { "nodeId": "spec", "agent": { "value": "writer", "source": "role" }, "host": { "value": "local", "source": "default" } },
                { "nodeId": "build", "agent": { "value": "coder", "source": "role" }, "host": { "value": "local", "source": "default" } },
            ],
        },
    });
    if let Some(actor) = options.actor {
        more["actor"] = json!({ "principalId": actor });
    }
    if options.stored {
        more["workflowStored"] = json!(true);
    }
    let e = async |kind: &str, payload: Json| append(&stores, "run_1", kind, payload).await;
    e("run.created", created("wf", more)).await;
    e("run.started", json!({})).await;
    for (step, node, node_type) in [
        ("s_spec", "spec", "agent"),
        ("s_review", "review", "gate"),
        ("s_build", "build", "agent"),
    ] {
        started(&stores, "run_1", step, node, node_type).await;
        if node_type == "agent" {
            turn(&stores, "run_1", step).await;
        }
    }
    // Completions recorded in order after the starts keep the projection simple and valid.
    let spec = json!({ "artifactIds": ["art_spec"], "data": {} });
    e("step.completed", json!({ "stepRunId": "s_spec", "result": spec })).await;
    let question = json!({ "stepRunId": "s_review", "requestId": "req_1", "kind": "decision", "question": "Ship?", "context": {}, "options": [] });
    e("human.requested", question).await;
    e(
        "human.answered",
        json!({ "stepRunId": "s_review", "requestId": "req_1", "answer": "approve" }),
    )
    .await;
    let review = json!({ "choice": "approve", "artifactIds": [], "data": {} });
    e("step.completed", json!({ "stepRunId": "s_review", "result": review })).await;
    let error = json!({ "code": "AGENT_FAILED", "message": "lost connection" });
    e(
        "step.failed",
        json!({ "stepRunId": "s_build", "error": error, "willRetry": false }),
    )
    .await;
    e("run.failed", json!({ "error": error })).await;
    // An operator checked what the failed build did and marked it to run again, unless a test is about
    // the review itself.
    if options.reviewed {
        reviewed(&stores, "run_1", "s_build").await;
    }
    stores
        .artifacts
        .put(artifact("art_spec", "s_spec"), b"x".to_vec())
        .await
        .unwrap();
    if options.stored {
        stores.workflows.put(&definition()).await.unwrap();
    }
    if options.generation {
        generation(&stores).await;
    }
    stores
}

async fn reviewed(stores: &Stores, run_id: &str, step: &str) {
    let payload = json!({ "stepRunId": step, "decision": "run-again" });
    append(stores, run_id, "step.effect.reviewed", payload).await;
}

async fn generation(stores: &Stores) {
    let execution = &stores.execution;
    execution
        .put_generation("gen_1", json!({ "id": "gen_1" }))
        .await
        .unwrap();
}

async fn preview(stores: &Stores, run_id: &str) -> RecoveryAssessment {
    let options = RecoveryPreviewOptions::default();
    preview_recovery(stores, run_id, options).await.unwrap()
}

fn option(assessment: &RecoveryAssessment, kind: RecoveryKind) -> &RecoveryOption {
    let mut options = assessment.options.iter();
    options.find(|option| option.kind == kind).unwrap()
}

fn attempt(assessment: &RecoveryAssessment) -> &RecoveryOption {
    option(assessment, RecoveryKind::CheckpointAttempt)
}

fn at<'a>(assessment: &'a RecoveryAssessment, node: &str) -> &'a RecoveryCheckpoint {
    let mut checkpoints = assessment.checkpoints.iter();
    checkpoints.find(|checkpoint| checkpoint.node_id == node).unwrap()
}

fn step<'a>(steps: &'a [RecoveryStep], node: &str) -> &'a RecoveryStep {
    steps.iter().find(|step| step.node_id == node).unwrap()
}

fn nodes(steps: &[RecoveryStep]) -> Vec<&str> {
    steps.iter().map(|step| step.node_id.as_str()).collect()
}

fn lease(run_id: &str, holder: &str, ttl_ms: i64) -> LeaseRequest {
    LeaseRequest {
        resource: run_lease_resource(run_id),
        holder: holder.to_owned(),
        ttl_ms: Some(ttl_ms),
        note: None,
    }
}

#[test]
fn offers_a_checkpoint_attempt_for_a_failed_run_and_flags_the_interrupted_agent_as_uncertain() {
    local(async {
        let stores = failed_run(Failed {
            reviewed: false,
            ..FAILED
        })
        .await;
        // Until the interrupted build is reviewed, no checkpoint may run it again.
        let unreviewed = preview(&stores, "run_1").await;
        assert_eq!(attempt(&unreviewed).readiness, RecoveryReadiness::Blocked);
        assert_eq!(attempt(&unreviewed).blockers, [RecoveryBlocker::EffectUnreviewed]);
        assert_includes(
            &unreviewed.uncertain,
            json!([{ "nodeId": "build", "effect": "uncertain", "agent": "coder", "status": "failed" }]),
        );
        reviewed(&stores, "run_1", "s_build").await;
        let before = stores.events.read("run_1").await.unwrap().len();
        let options = RecoveryPreviewOptions {
            current_workflow_version: Some("2".to_owned()),
            current_config_generation: Some("gen_2".to_owned()),
            ..RecoveryPreviewOptions::default()
        };
        let a = preview_recovery(&stores, "run_1", options).await.unwrap();
        // Read-only: nothing appended.
        assert_eq!(stores.events.read("run_1").await.unwrap().len(), before);

        let resume = option(&a, RecoveryKind::Resume);
        assert_eq!(resume.readiness, RecoveryReadiness::Blocked);
        assert_eq!(resume.blockers, [RecoveryBlocker::Terminal]);
        assert_eq!(option(&a, RecoveryKind::NewRun).readiness, RecoveryReadiness::Available);
        // The generation is on file, but only a writer can show it restores: unverified, not available.
        assert_includes(
            attempt(&a),
            json!({ "readiness": "unverified", "blockers": [], "unverified": ["generation-restore"] }),
        );

        // Reviewed: no longer waiting on a decision, and shown as reviewed where it runs again.
        assert_eq!(a.uncertain, []);
        let after_review = at(&a, "review");
        assert_eq!(after_review.readiness, RecoveryReadiness::Unverified);
        assert_includes(
            &after_review.reused,
            json!([
                { "nodeId": "spec", "effect": "reused", "asksAgain": false },
                { "nodeId": "review", "effect": "reused", "asksAgain": false },
            ]),
        );
        assert_includes(
            &after_review.ran_after,
            json!([{ "nodeId": "build", "effect": "reviewed", "review": "run-again" }]),
        );
        // The best checkpoint is the latest eligible one; what it would run again is listed.
        assert_eq!(nodes(&attempt(&a).runs_again), ["build"]);
        // A checkpoint after spec would ask the person again rather than reuse their approval.
        let asked = step(&at(&a, "spec").ran_after, "review");
        assert!(asked.asks_again);
        assert_eq!(asked.effect, RecoveryEffect::Repeats);
        assert_eq!(
            to_value(&a.drift),
            json!({
                "currentWorkflowVersion": "2",
                "currentConfigGeneration": "gen_2",
                "recordedConfigGeneration": "gen_1",
            })
        );
    });
}

#[test]
fn a_checkpoint_is_a_point_in_history_and_later_attempts_of_a_node_are_not_reused_by_it() {
    local(async {
        let stores = failed_run(FAILED).await;
        // A loop back that ran spec again (attempt 2) after review, and never completed.
        let again = json!({ "stepRunId": "s_spec2", "nodeId": "spec", "nodeType": "agent", "attempt": 2 });
        append(&stores, "run_1", "step.scheduled", again).await;
        let a = preview(&stores, "run_1").await;
        let after_review = at(&a, "review");
        let attempts = |steps: &[RecoveryStep]| -> Vec<(String, i64)> {
            steps.iter().map(|step| (step.node_id.clone(), step.attempt)).collect()
        };
        assert_eq!(
            attempts(&after_review.reused),
            [("spec".to_owned(), 1), ("review".to_owned(), 1)]
        );
        assert_includes(
            &after_review.ran_after,
            json!([
                { "nodeId": "build", "attempt": 1, "effect": "reviewed" },
                { "nodeId": "spec", "attempt": 2, "effect": "not-started" },
            ]),
        );
    });
}

#[test]
fn reports_a_missing_artifact_as_a_blocker_never_as_an_error() {
    local(async {
        let stores = failed_run(FAILED).await;
        let fresh = memory_stores(None);
        // Copy the log without the artifact store contents.
        for event in stores.events.read("run_1").await.unwrap() {
            let input = OrreryEventInput::new(event.run_id, event.payload);
            fresh.events.append(input).await.unwrap();
        }
        fresh.workflows.put(&definition()).await.unwrap();
        generation(&fresh).await;
        let a = preview(&fresh, "run_1").await;
        for checkpoint in &a.checkpoints {
            assert_eq!(checkpoint.readiness, RecoveryReadiness::Blocked);
            assert!(checkpoint.blockers.contains(&RecoveryBlocker::MissingArtifact));
        }
        assert_eq!(a.checkpoints[0].reused[0].missing_artifact_ids, ["art_spec"]);
        assert_eq!(attempt(&a).readiness, RecoveryReadiness::Blocked);
        assert_eq!(attempt(&a).blockers, [RecoveryBlocker::MissingArtifact]);
    });
}

#[test]
fn an_asker_who_may_not_read_artifacts_is_told_that_they_were_not_checked() {
    local(async {
        let stores = failed_run(FAILED).await;
        let options = RecoveryPreviewOptions {
            artifacts: false,
            ..RecoveryPreviewOptions::default()
        };
        let a = preview_recovery(&stores, "run_1", options).await.unwrap();
        assert_includes(
            attempt(&a),
            json!({ "readiness": "unverified", "blockers": [], "unverified": ["generation-restore", "artifacts-unchecked"] }),
        );
        assert!(at(&a, "spec").reused[0].artifact_ids.is_empty());
    });
}

#[test]
fn refuses_cross_principal_unpinned_and_leased_recovery_with_actionable_reasons() {
    local(async {
        let stores = failed_run(Failed {
            actor: Some("alice"),
            stored: false,
            ..FAILED
        })
        .await;
        stores.leases.acquire(lease("run_1", "other", 60_000)).await.unwrap();
        let asked_by = async |principal: &str| {
            let options = RecoveryPreviewOptions {
                principal_id: Some(principal.to_owned()),
                ..RecoveryPreviewOptions::default()
            };
            attempt(&preview_recovery(&stores, "run_1", options).await.unwrap()).clone()
        };
        let bob = asked_by("bob").await;
        assert_eq!(bob.readiness, RecoveryReadiness::Blocked);
        for blocker in [
            RecoveryBlocker::CrossPrincipal,
            RecoveryBlocker::WorkflowUnpinned,
            RecoveryBlocker::Leased,
        ] {
            assert!(bob.blockers.contains(&blocker), "{blocker:?}");
        }
        // The owner is not refused for being who they are.
        let owner = asked_by("alice").await;
        assert!(!owner.blockers.contains(&RecoveryBlocker::CrossPrincipal));
    });
}

#[test]
fn previews_resume_of_an_interrupted_run_as_a_new_attempt_of_the_step_that_did_not_finish() {
    local(async {
        let stores = memory_stores(None);
        append(&stores, "run_2", "run.created", created("wf", json!({}))).await;
        append(&stores, "run_2", "run.started", json!({})).await;
        started(&stores, "run_2", "s_a", "a", "agent").await;
        turn(&stores, "run_2", "s_a").await;
        // The process died here: no completion, no run end, and its lease lapsed long ago.
        stores.leases.acquire(lease("run_2", "gone", 1)).await.unwrap();
        let later = RecoveryPreviewOptions {
            now: Some(orrery_js::date::now() + 60_000),
            ..RecoveryPreviewOptions::default()
        };
        let a = preview_recovery(&stores, "run_2", later.clone()).await.unwrap();
        // It may have acted and nobody has looked: resume would run it again, so it waits for review.
        assert_includes(
            option(&a, RecoveryKind::Resume),
            json!({
                "readiness": "blocked",
                "blockers": ["effect-unreviewed"],
                "runsAgain": [{ "nodeId": "a", "attempt": 1, "effect": "uncertain" }],
            }),
        );
        assert!(attempt(&a).blockers.contains(&RecoveryBlocker::NotTerminal));
        assert_eq!(nodes(&a.uncertain), ["a"]);
        reviewed(&stores, "run_2", "s_a").await;
        let a = preview_recovery(&stores, "run_2", later).await.unwrap();
        assert_includes(
            option(&a, RecoveryKind::Resume),
            json!({
                "readiness": "available",
                "blockers": [],
                "runsAgain": [{ "nodeId": "a", "effect": "reviewed" }],
            }),
        );
    });
}

#[test]
fn resume_of_a_child_checks_the_paused_ancestor_it_would_actually_re_drive() {
    local(async {
        let stores = memory_stores(None);
        // parent (paused, its fan-out step waiting on the child) -> child (paused at an agent step).
        let stored = created("wf", json!({ "workflowStored": true }));
        append(&stores, "run_p", "run.created", stored).await;
        append(&stores, "run_p", "run.started", json!({})).await;
        started(&stores, "run_p", "p_fan", "fan", "parallel").await;
        append(&stores, "run_p", "run.paused", json!({})).await;
        let child = created("wf::fan", json!({ "parentRunId": "run_p", "parentStepRunId": "p_fan" }));
        append(&stores, "run_c", "run.created", child).await;
        append(&stores, "run_c", "run.started", json!({})).await;
        started(&stores, "run_c", "c_a", "a", "agent").await;
        turn(&stores, "run_c", "c_a").await;
        append(&stores, "run_c", "run.paused", json!({})).await;

        // The parent's pinned definition is unreadable, and another process holds its lease.
        let held = stores.leases.acquire(lease("run_p", "other", 60_000)).await.unwrap();
        let a = preview(&stores, "run_c").await;
        let resume = option(&a, RecoveryKind::Resume);
        assert_includes(
            resume,
            json!({
                "readiness": "blocked",
                "targetRunId": "run_p",
                "runsAgain": [
                    { "runId": "run_p", "nodeId": "fan", "effect": "restarts" },
                    // It paused on purpose (the run is paused on it), so it is attempted again by design.
                    { "runId": "run_c", "nodeId": "a", "effect": "repeats" },
                ],
            }),
        );
        assert!(resume.blockers.contains(&RecoveryBlocker::Leased));
        assert!(resume.blockers.contains(&RecoveryBlocker::WorkflowMissing));
        let refused = resume_blocked(&stores, "run_c").await.unwrap_err();
        assert!(refused.is(ErrorCode::WorkflowVersionNotFound));
        assert_eq!(refused.detail("blockers"), Some(&json!(["workflow-missing"])));
        assert_eq!(
            refused.message(),
            format!(
                "run run_c cannot be resumed: {}",
                RecoveryBlocker::WorkflowMissing.text()
            )
        );

        // Readable and free: available, and still targeting the parent.
        stores.leases.release(&held).await.unwrap();
        stores.workflows.put(&definition()).await.unwrap();
        assert_includes(
            option(&preview(&stores, "run_c").await, RecoveryKind::Resume),
            json!({ "readiness": "available", "blockers": [], "targetRunId": "run_p" }),
        );
        resume_blocked(&stores, "run_c").await.unwrap();
    });
}

#[test]
fn resume_checks_the_unfinished_children_of_every_paused_run_it_drives_not_only_the_top_one() {
    local(async {
        let stores = memory_stores(None);
        // run_g (paused) -> run_p (paused, two children) -> run_c (asked about) and run_s (a sibling whose
        // agent sent a prompt and never finished).
        let run = async |run_id: &str, parent: Option<(&str, &str)>| {
            let payload = match parent {
                Some((id, step)) => created("wf::fan", json!({ "parentRunId": id, "parentStepRunId": step })),
                None => created("wf", json!({})),
            };
            append(&stores, run_id, "run.created", payload).await;
            append(&stores, run_id, "run.started", json!({})).await;
            if let Some((id, step)) = parent {
                let spawned = json!({ "stepRunId": step, "childRunId": run_id });
                append(&stores, id, "child.spawned", spawned).await;
            }
        };
        let pause = async |run_id: &str| append(&stores, run_id, "run.paused", json!({})).await;
        run("run_g", None).await;
        started(&stores, "run_g", "g_fan", "g_fan", "parallel").await;
        pause("run_g").await;
        run("run_p", Some(("run_g", "g_fan"))).await;
        started(&stores, "run_p", "p_fan", "p_fan", "parallel").await;
        pause("run_p").await;
        run("run_c", Some(("run_p", "p_fan"))).await;
        started(&stores, "run_c", "c_gate", "c_gate", "gate").await;
        pause("run_c").await;
        run("run_s", Some(("run_p", "p_fan"))).await;
        started(&stores, "run_s", "s_a", "s_a", "agent").await;
        turn(&stores, "run_s", "s_a").await;
        stores.workflows.put(&definition()).await.unwrap();

        let a = preview(&stores, "run_c").await;
        let resume = option(&a, RecoveryKind::Resume);
        assert_includes(
            resume,
            json!({ "readiness": "blocked", "blockers": ["effect-unreviewed"], "targetRunId": "run_g" }),
        );
        let sibling = step(&resume.runs_again, "s_a");
        assert_eq!(sibling.run_id, "run_s");
        assert_eq!(sibling.effect, RecoveryEffect::Uncertain);
    });
}

#[test]
fn an_inline_childs_pin_is_checked_against_the_definition_built_from_its_root() {
    local(async {
        let body = json!({ "start": "a", "nodes": { "a": { "type": "agent", "prompt": "Go", "agent": "coder" } }, "edges": [] });
        let root = workflow(json!({
            "id": "wf2",
            "nodes": {
                "start": { "type": "start" },
                "each": { "type": "loop", "mode": "while", "condition": "true", "body": { "graph": body } },
            },
        }));
        let inline = inline_workflow_definition(&root, "wf2::each").unwrap();
        // The child recorded the inline definition's revision, which is not the root's.
        assert_ne!(workflow_revision(&inline), workflow_revision(&root));
        let setup = async |stored: &WorkflowDefinition| {
            let stores = memory_stores(None);
            let parent = created("wf2", json!({ "workflowStored": true }));
            append(&stores, "run_p", "run.created", parent).await;
            append(&stores, "run_p", "run.started", json!({})).await;
            started(&stores, "run_p", "p_each", "each", "loop").await;
            append(&stores, "run_p", "run.paused", json!({})).await;
            let recorded = json!({
                "workflowStored": true,
                "parentRunId": "run_p",
                "parentStepRunId": "p_each",
                "provenance": {
                    "configGeneration": "gen_1",
                    "workflow": { "id": "wf2::each", "version": "1", "revision": workflow_revision(&inline) },
                    "inputs": [],
                    "selections": [],
                },
            });
            append(&stores, "run_c", "run.created", created("wf2::each", recorded)).await;
            append(&stores, "run_c", "run.started", json!({})).await;
            started(&stores, "run_c", "c_a", "a", "agent").await;
            append(&stores, "run_c", "run.paused", json!({})).await;
            stores.workflows.put(stored).await.unwrap();
            generation(&stores).await;
            option(&preview(&stores, "run_c").await, RecoveryKind::Resume).clone()
        };

        // A healthy, generation-backed inline child: not blocked, only the restore is unconfirmed.
        assert_includes(
            &setup(&root).await,
            json!({
                "readiness": "unverified",
                "blockers": [],
                "unverified": ["generation-restore"],
                "targetRunId": "run_p",
            }),
        );
        // A stored root that no longer holds the inline graph cannot be continued.
        let without = workflow(json!({ "id": "wf2", "nodes": { "start": { "type": "start" } } }));
        let blockers = setup(&without).await.blockers;
        assert!(blockers.contains(&RecoveryBlocker::WorkflowMissing));
    });
}

#[test]
fn a_changed_definition_revision_or_a_missing_generation_blocks_continuing_history() {
    local(async {
        let changed = failed_run(Failed {
            revision: Some("an-older-revision"),
            ..FAILED
        })
        .await;
        let blockers = attempt(&preview(&changed, "run_1").await).blockers.clone();
        assert!(blockers.contains(&RecoveryBlocker::WorkflowRevisionMismatch));
        // The run has ended, which the interpreter's own refusal of Resume says.
        resume_blocked(&changed, "run_1").await.unwrap();

        let lost = failed_run(Failed {
            generation: false,
            ..FAILED
        })
        .await;
        let blockers = attempt(&preview(&lost, "run_1").await).blockers.clone();
        assert!(blockers.contains(&RecoveryBlocker::GenerationMissing));
    });
}

#[test]
fn a_checkpoint_names_one_step_attempt_and_the_option_describes_exactly_that_one() {
    local(async {
        let stores = failed_run(FAILED).await;
        let named = async |checkpoint: &str| {
            let options = RecoveryPreviewOptions {
                checkpoint: Some(checkpoint.to_owned()),
                ..RecoveryPreviewOptions::default()
            };
            preview_recovery(&stores, "run_1", options).await
        };
        let a = named("s_spec").await.unwrap();
        assert_eq!(attempt(&a).checkpoint_step_run_id.as_deref(), Some("s_spec"));
        assert_eq!(nodes(&attempt(&a).runs_again), ["review", "build"]);
        let review = named("review").await.unwrap();
        assert_eq!(review.options[2].checkpoint_step_run_id.as_deref(), Some("s_review"));
        assert!(named("nope").await.unwrap_err().is(ErrorCode::ConfigInvalid));
    });
}

#[test]
fn an_unknown_run_is_run_not_found() {
    local(async {
        let refused = preview_recovery(&memory_stores(None), "run_nope", RecoveryPreviewOptions::default()).await;
        assert!(refused.unwrap_err().is(ErrorCode::RunNotFound));
    });
}

#[test]
fn a_seed_holds_the_reused_steps_their_artifacts_and_the_vars_at_the_checkpoint() {
    local(async {
        let stores = failed_run(FAILED).await;
        let made = Cell::new(0);
        let new_step_id = || {
            made.set(made.get() + 1);
            format!("new_{}", made.get())
        };
        let options = |checkpoint: Option<&str>| CheckpointSeedOptions {
            checkpoint: checkpoint.map(str::to_owned),
            principal_id: None,
            lease_holder: None,
            new_step_id: &new_step_id,
        };
        let seeded = checkpoint_seed(&stores, "run_1", options(None)).await.unwrap();
        assert_eq!(seeded.source.run.id, "run_1");
        assert_includes(
            &seeded.seed,
            json!({
                "runId": "run_1",
                "stepRunId": "s_review",
                "steps": [
                    { "stepRunId": "new_1", "from": { "runId": "run_1", "stepRunId": "s_spec" }, "nodeId": "spec", "children": [] },
                    { "stepRunId": "new_2", "from": { "runId": "run_1", "stepRunId": "s_review" }, "nodeId": "review",
                      "result": { "choice": "approve" } },
                ],
                "artifacts": [{ "id": "art_spec" }],
                "vars": {},
            }),
        );

        let unreviewed = failed_run(Failed {
            reviewed: false,
            ..FAILED
        })
        .await;
        let refused = checkpoint_seed(&unreviewed, "run_1", options(None)).await.unwrap_err();
        assert!(refused.is(ErrorCode::RecoveryBlocked));
        assert_eq!(refused.detail("blockers"), Some(&json!(["effect-unreviewed"])));
        assert_eq!(
            refused.message(),
            format!(
                "run run_1 cannot be recovered from a checkpoint: {}",
                RecoveryBlocker::EffectUnreviewed.text()
            )
        );
    });
}
