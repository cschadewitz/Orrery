//! `hooks-serve-test-roots-1944.test.ts`: a hook test in `orrery serve` is outside any run, so the
//! writable roots its launch check refuses a program inside are a snapshot of the roots the daemon
//! tracks: the active generation's, every generation a live or admitting run was admitted under, and
//! every open session's directories, each generation once.
//!
//! A recorded event's check adds the roots of the generation its run was admitted under, as that run's
//! delivery would, even when the run is finished and its generation is not the daemon's now; a run whose
//! generation cannot be resolved is no event. A fixture keeps the daemon's snapshot.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Result, json};
use orrery_control::hooks_model::HooksTestSource;
use orrery_core::hooks::{DeclaredHook, HookCommandVariables, HookRefusedRoot};
use orrery_daemon::hook_dispatch_serve::{HookTestRuns, hook_test_source, union_writable_roots};
use orrery_hooks::hook_runner::HookProcessSlots;
use orrery_hooks::hooks::{
    HookEnvelopeDaemon, HookEnvelopeRedaction, HookEnvelopeRun, HookEnvelopeStep, HookRunScope, HookSetup,
    HookTestRoots, HookTrustReader,
};
use orrery_hooks::lifecycle::{
    LifecycleCursor, LifecycleDelivery, LifecycleEventIds, LifecycleSourceKind, RawLifecycleEvent, gate_event,
};
use orrery_model::HookEventName;
use orrery_model::config::parse_orrery_config;
use orrery_run::generation::{GenerationMaterial, GenerationSnapshot};
use orrery_store::HookTrustCheck;
use orrery_testkit::local;

const RUN: &str = "run-old";

fn root(source: &str, path: &str) -> HookRefusedRoot {
    HookRefusedRoot {
        source: source.to_owned(),
        path: path.to_owned(),
    }
}

#[test]
fn joins_every_generations_roots_once_and_every_open_sessions_directories() {
    let [current, older, admitting] = ["current", "older", "admitting"].map(Rc::new);
    let generations = [&current, &older, &current, &older, &admitting].map(Rc::clone);
    let roots_of = |name: &&str| vec![root("workspace.root", &format!("/ws/{name}"))];
    let sessions = ["/sessions/a", "/sessions/b"].map(str::to_owned);
    assert_eq!(
        union_writable_roots(generations, roots_of, &sessions),
        [
            root("workspace.root", "/ws/current"),
            root("workspace.root", "/ws/older"),
            root("workspace.root", "/ws/admitting"),
            root("sessions[0]", "/sessions/a"),
            root("sessions[1]", "/sessions/b"),
        ]
    );
}

fn generation(id: &str) -> Rc<GenerationMaterial> {
    let snapshot = GenerationSnapshot {
        id: id.to_owned(),
        saved_revision: String::new(),
        config: parse_orrery_config(&json!({})).unwrap(),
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
    };
    Rc::new(GenerationMaterial {
        snapshot: Rc::new(snapshot),
        agents: Rc::default(),
        workflows: Rc::default(),
        templates: Rc::default(),
        executors: None,
    })
}

/// A daemon with one finished run, whose generation is not the active one.
struct Runs {
    current: Rc<GenerationMaterial>,
    /// The finished run's; `None` when it cannot be resolved.
    previous: Option<Rc<GenerationMaterial>>,
    finished: RawLifecycleEvent,
}

impl Runs {
    fn new(previous: Option<&str>) -> Self {
        let at = "2026-12-10T21:00:00.000Z";
        let payload = json!({ "status": "succeeded" }).as_object().unwrap().clone();
        Runs {
            current: generation("gen-current"),
            previous: previous.map(generation),
            finished: gate_event(HookEventName::RunFinished, at, LifecycleEventIds::run(RUN), payload),
        }
    }
}

#[async_trait(?Send)]
impl HookTestRuns for Runs {
    /// The daemon's snapshot (the active generation only: no run is live) plus an admitted one's.
    async fn roots(&self, admitted: Option<Rc<GenerationMaterial>>) -> Result<Vec<HookRefusedRoot>> {
        let generations = [Some(self.current.clone()), admitted].into_iter().flatten();
        let roots_of = |of: &GenerationMaterial| vec![root("workspace.root", &format!("/ws/{}", of.snapshot.id))];
        Ok(union_writable_roots(generations, roots_of, &[]))
    }

    async fn replay(&self, run_id: &str) -> Result<Vec<LifecycleDelivery>> {
        let cursor = LifecycleCursor {
            source: LifecycleSourceKind::Run,
            key: run_id.to_owned(),
            seq: 7,
            index: 0,
        };
        let event = self.finished.clone();
        Ok(vec![LifecycleDelivery { cursor, event }])
    }

    async fn scope(&self, run_id: &str) -> Option<HookRunScope> {
        Some(HookRunScope {
            hooks: Vec::new(),
            generation: self.previous.clone()?,
            run: HookEnvelopeRun {
                id: run_id.to_owned(),
                root_run_id: run_id.to_owned(),
                workflow_id: "w".to_owned(),
                workflow_version: "1".to_owned(),
            },
            redaction: HookEnvelopeRedaction::new(|value| value),
        })
    }

    async fn step(&self, _: &str, _: &str) -> Option<HookEnvelopeStep> {
        None
    }
}

struct NoTrust;

#[async_trait(?Send)]
impl HookTrustReader for NoTrust {
    async fn check(&self, _: &DeclaredHook, _: &HookCommandVariables) -> Result<HookTrustCheck> {
        unreachable!("no hook is launched")
    }
}

fn source(runs: Runs) -> HooksTestSource {
    let daemon = HookEnvelopeDaemon {
        instance_id: "d".to_owned(),
        workspace_id: "w".to_owned(),
        orrery_version: "0".to_owned(),
        protocol: "2.0".to_owned(),
    };
    let source = HooksTestSource {
        setup: HookSetup::new(Rc::new(NoTrust), daemon, "/ws", HookProcessSlots::new(1).unwrap()),
        roots: None,
        recorded: None,
        containment: None,
        signal: None,
        workspace_root: None,
    };
    hook_test_source(source, Rc::new(runs))
}

async fn paths(roots: &Option<HookTestRoots>) -> Vec<String> {
    let roots = roots.as_ref().unwrap()().await.unwrap();
    roots.into_iter().map(|root| root.path).collect()
}

#[test]
fn a_finished_runs_previous_generation_is_in_its_own_tests_roots_and_never_in_a_fixtures() {
    local(async {
        let runs = Runs::new(Some("gen-previous"));
        let finished = (*runs.finished).clone();
        let source = source(runs);
        let recorded = source.recorded.as_ref().unwrap();
        let input = recorded(RUN.to_owned(), 7, 0).await.unwrap().unwrap();
        assert_eq!(input.event.event, finished);
        assert_eq!(input.event.run.unwrap().run.id, RUN);
        assert_eq!(paths(&input.roots).await, ["/ws/gen-current", "/ws/gen-previous"]);
        // The fixture path: the daemon's snapshot only.
        assert_eq!(paths(&source.roots).await, ["/ws/gen-current"]);
    });
}

#[test]
fn is_no_event_when_the_admitted_generation_cannot_be_resolved_or_the_cursor_has_none() {
    local(async {
        let events = async |source: HooksTestSource, seq, index| {
            let recorded = source.recorded.unwrap();
            recorded(RUN.to_owned(), seq, index).await.unwrap().is_some()
        };
        assert!(!events(source(Runs::new(None)), 7, 0).await);
        let resolved = source(Runs::new(Some("gen-previous")));
        assert!(!events(resolved.clone(), 8, 0).await);
        assert!(!events(resolved.clone(), 7, 1).await);
        assert!(events(resolved, 7, 0).await);
    });
}
