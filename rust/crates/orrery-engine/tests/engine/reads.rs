//! What the orchestrator reads of runs that nobody here drives.

use orrery_base::ErrorCode;
use orrery_model::{
    ChildSpawned, HumanRequested, HumanRequestedKind, RunCompleted, RunOutcome, RunResumed, StepWaiting,
};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _, run_lease_resource};
use orrery_store::{LeaseRequest, WorkItemClaim};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::{Engine, plain};

/// A parent whose loop spawned two children, one of which has no log.
async fn family(engine: &Engine) {
    engine.created("run_parent", "w").await;
    engine.step("run_parent", "step_loop", "loop", "loop").await;
    for child in ["run_lost", "run_child"] {
        let spawned = ChildSpawned::new("step_loop".to_owned(), child.to_owned());
        engine.record("run_parent", spawned).await;
    }
    engine.created("run_child", "w::loop").await;
    engine.step("run_child", "step_gate", "gate", "gate").await;
    let (step, request) = ("step_gate".to_owned(), "hi_child".to_owned());
    let asked = HumanRequested::new(step, request, HumanRequestedKind::Decision, "go on?".to_owned());
    engine.record("run_child", asked).await;
    engine
        .record(
            "run_child",
            StepWaiting::new("step_gate".to_owned(), "human input".to_owned()),
        )
        .await;
}

#[test]
fn a_run_is_read_from_its_log_until_it_grows() {
    local(async {
        let engine = Engine::new([plain("w", "1.0.0")]);
        let orchestrator = &engine.orchestrator;
        let missing = orchestrator.get_state("run_1").await.unwrap_err();
        assert!(missing.is(ErrorCode::RunNotFound));
        assert_eq!(missing.message(), "run run_1 not found");
        assert!(
            orchestrator
                .get_summary("run_1")
                .await
                .unwrap_err()
                .is(ErrorCode::RunNotFound)
        );

        engine.created("run_1", "w").await;
        engine.record("run_1", RunCompleted::new(RunOutcome::Success)).await;
        assert_eq!(
            orchestrator.get_state("run_1").await.unwrap().run.status.as_str(),
            "completed"
        );
        // Kept now, and dropped as soon as the log grows after all.
        engine.record("run_1", RunResumed::default()).await;
        assert_eq!(
            orchestrator.get_state("run_1").await.unwrap().run.status.as_str(),
            "running"
        );
        assert_eq!(
            orchestrator.get_summary("run_1").await.unwrap().status.as_str(),
            "running"
        );

        engine.created("run_2", "w").await;
        assert_eq!(orchestrator.list_runs().await.unwrap(), ["run_1", "run_2"]);
        let summaries = orchestrator.list_run_summaries().await.unwrap();
        assert_eq!(Vec::from_iter(summaries.iter().map(|run| &*run.id)), ["run_1", "run_2"]);
    });
}

#[test]
fn questions_are_found_in_descendants_of_a_named_run_and_in_every_run_a_reader_may_see() {
    local(async {
        let engine = Engine::new([plain("w", "1.0.0")]);
        family(&engine).await;
        let orchestrator = &engine.orchestrator;
        let ids = async |run_id: Option<&str>, hidden: &'static str| {
            let include: orrery_run::orchestrator::IncludeRun =
                std::rc::Rc::new(move |run_id: String| Box::pin(async move { Ok(run_id != hidden) }));
            let found = orchestrator.pending_inputs(run_id, Some(include)).await.unwrap();
            Vec::from_iter(found.into_iter().map(|request| request.id))
        };
        // `include` is about a store-wide listing only.
        assert_eq!(ids(Some("run_parent"), "run_child").await, ["hi_child"]);
        assert_eq!(ids(None, "").await, ["hi_child"]);
        assert!(ids(None, "run_child").await.is_empty());
        assert!(ids(Some("run_lost"), "").await.is_empty());
    });
}

#[test]
fn a_recorded_run_walks_the_stored_definition_and_an_older_one_the_file() {
    local(async {
        let mut edited = plain("w", "1.0.0");
        edited.name = "edited without a new version".to_owned();
        let engine = Engine::new([edited]);
        let orchestrator = &engine.orchestrator;
        let stored = &orchestrator.stores().workflows;
        stored.put(&plain("w", "1.0.0")).await.unwrap();
        stored.put(&plain("w", "0.9.0")).await.unwrap();
        let name = async |version: &str, stored: bool| {
            orchestrator
                .definition_for("w", version, stored)
                .await
                .map(|found| found.name.clone())
        };
        assert_eq!(name("1.0.0", true).await.unwrap(), "w");
        assert_eq!(name("1.0.0", false).await.unwrap(), "edited without a new version");
        assert_eq!(name("0.9.0", false).await.unwrap(), "w");
        assert_eq!(name("0.1.0", false).await.unwrap(), "edited without a new version");
        let gone = name("0.1.0", true).await.unwrap_err();
        assert!(gone.is(ErrorCode::WorkflowVersionNotFound));
        assert_eq!(
            gone.message(),
            "workflow 'w' version 0.1.0 is neither stored nor on disk; available: 0.9.0, 1.0.0"
        );

        // A new run is never started on a file that changed without a new version.
        let changed = orchestrator.select_definition("w", None, None).await.unwrap_err();
        assert!(changed.is(ErrorCode::WorkflowInvalid));
        assert_eq!(
            orchestrator
                .select_definition("w", Some("0.9.0"), None)
                .await
                .unwrap()
                .version,
            "0.9.0"
        );
    });
}

#[test]
fn a_live_lease_is_broken_only_by_force_and_its_descendants_with_it() {
    local(async {
        let engine = Engine::new([plain("w", "1.0.0")]);
        family(&engine).await;
        let orchestrator = &engine.orchestrator;
        let leases = &orchestrator.stores().leases;
        for run_id in ["run_parent", "run_child"] {
            let request = LeaseRequest {
                resource: run_lease_resource(run_id),
                holder: "someone".to_owned(),
                ..LeaseRequest::default()
            };
            leases.acquire(request).await.unwrap();
            engine.clock.advance(20_000);
        }
        let held = |leases: Vec<orrery_run::orchestrator::HeldRunLease>| {
            Vec::from_iter(leases.into_iter().map(|held| (held.run_id, held.lapsed)))
        };
        let (parent, child) = ("run_parent".to_owned(), "run_child".to_owned());
        engine.clock.advance(20_000);
        let listed = held(orchestrator.list_leases().await.unwrap());
        assert_eq!(listed, [(parent.clone(), true), (child.clone(), false)]);

        let refused = orchestrator.break_lease("run_parent", false, true).await.unwrap_err();
        assert!(refused.is(ErrorCode::RunState));
        assert!(
            refused.message().starts_with("run run_child (pid "),
            "{}",
            refused.message()
        );
        // One run, whose holder stopped, needs no force.
        let broken = orchestrator.break_lease("run_parent", false, false).await.unwrap();
        assert_eq!(held(broken), [(parent, true)]);
        assert_eq!(
            held(orchestrator.break_lease("run_parent", true, true).await.unwrap()),
            [(child, false)]
        );
        let none = orchestrator.break_lease("run_parent", true, true).await.unwrap_err();
        assert!(none.is(ErrorCode::LeaseNotFound));
    });
}

#[test]
fn a_claim_is_listed_with_what_became_of_its_run() {
    local(async {
        let engine = Engine::new([plain("w", "1.0.0")]);
        engine.created("run_1", "w").await;
        let orchestrator = &engine.orchestrator;
        for (item, run_id, at) in [
            ("wi_b", "run_1", "2"),
            ("wi_a", "run_1", "2"),
            ("wi_c", "run_gone", "1"),
        ] {
            let claim = WorkItemClaim {
                work_item_id: item.to_owned(),
                run_id: run_id.to_owned(),
                step_run_id: None,
                branch: item.to_owned(),
                at: format!("2026-01-0{at}T00:00:00.000Z"),
            };
            orchestrator.stores().claims.claim(claim).await.unwrap();
        }
        let listed = async |run_id: Option<&str>| {
            let claims = orchestrator.list_claims(run_id).await.unwrap().into_iter();
            Vec::from_iter(claims.map(|held| (held.claim.work_item_id, held.owner)))
        };
        let running = || Some("running".to_owned());
        let all = [
            ("wi_c".to_owned(), None),
            ("wi_a".to_owned(), running()),
            ("wi_b".to_owned(), running()),
        ];
        assert_eq!(listed(None).await, all);
        assert_eq!(listed(Some("run_1")).await, all[1..]);
    });
}
