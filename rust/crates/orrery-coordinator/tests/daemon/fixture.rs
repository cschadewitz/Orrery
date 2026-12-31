//! A store the daemon's reads can be tested against: events appended straight to an in-memory event
//! store, no interpreter involved. A fixture written this way has exactly what a real store would
//! present, with the shapes an interpreter can only produce by crashing: a retried step, a child whose
//! log is gone.
//!
//! Everything is on a [`FakeClock`], so `asOf`, durations and waiting times are exact values.
//!
//! From packages/daemon/test/fixture.ts.

use std::rc::Rc;

use orrery_base::{Clock, FakeClock, Json, iso_from_ms, json};
use orrery_core::template::TemplateRegistry;
use orrery_core::util::hash::sha256_bytes;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_js::json::to_value;
use orrery_model::Artifact;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::run_lease_resource;
use orrery_store::{LeaseRequest, Stores, memory_stores};

use crate::scripted::{Factory, ScriptedCoordinator};
use crate::support::typed;

/// 2026-03-01T09:00:00Z.
pub const START: i64 = 1_772_355_600_000;
/// Every appended event is a second after the one before it: durations are then exact.
pub const STEP_MS: i64 = 1000;

/// A binary body: the PNG signature, then bytes that are not valid UTF-8. A store that decoded it on
/// the way in or out would make U+FFFD of `ff fe`, and `artifacts.get` quotes its length as the size it
/// is declining.
const PNG_BODY: [u8; 13] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0xff, 0xfe, 0x00, 0x01, 0x7f,
];

pub struct Fixture {
    pub clock: FakeClock,
    pub stores: Stores,
    pub orchestrator: Rc<Orchestrator>,
}

impl Fixture {
    /// A store with nothing in it.
    pub fn empty() -> Self {
        let clock = FakeClock::at(START);
        let ticking: Rc<dyn Clock> = Rc::new(clock.clone());
        let stores = memory_stores(Some(ticking.clone()));
        let options = OrchestratorOptions::new(
            stores.clone(),
            Rc::new(AgentRegistry::new(ticking.clone())),
            Rc::new(WorkflowRegistry::default()),
            Rc::new(TemplateRegistry::default()),
            Rc::new(Factory(ScriptedCoordinator::playing(Vec::new()))),
        );
        let orchestrator = Orchestrator::new(OrchestratorOptions {
            clock: Some(ticking),
            ..options
        });
        Fixture {
            clock,
            stores,
            orchestrator,
        }
    }

    /// The time the fixture leaves the clock at, which is every result's `asOf`.
    pub fn as_of(&self) -> String {
        self.clock.iso_now()
    }

    /// Append an event a second after the last one.
    pub async fn append(&self, kind: &str, run: &str, payload: Json) {
        self.clock.advance(STEP_MS);
        let event = typed(json!({ "type": kind, "runId": run, "payload": payload }));
        self.stores.events.append(event).await.unwrap();
    }

    async fn created(&self, run: &str, workflow: (&str, &str), rest: Json) {
        let (id, version) = workflow;
        let mut payload = json!({
            "workflowId": id,
            "workflowVersion": version,
            "workspace": { "hostId": "local", "cwd": CWD, "repo": "orrery", "branch": "main" },
            "vars": {},
        });
        for (name, value) in rest.as_object().unwrap() {
            payload[name] = value.clone();
        }
        self.append("run.created", run, payload).await;
        self.append("run.started", run, json!({})).await;
    }

    async fn step(&self, run: &str, id: &str, node: (&str, &str), attempt: i64) {
        let (node, kind) = node;
        let scheduled = json!({ "stepRunId": id, "nodeId": node, "nodeType": kind, "attempt": attempt });
        self.append("step.scheduled", run, scheduled).await;
        let started = json!({ "stepRunId": id, "inputArtifactIds": [] });
        self.append("step.started", run, started).await;
    }

    async fn completed(&self, run: &str, id: &str, artifacts: Json) {
        let result = json!({ "artifactIds": artifacts, "data": {} });
        let payload = json!({ "stepRunId": id, "result": result });
        self.append("step.completed", run, payload).await;
    }

    /// Into the artifact index as well as the log, the way the orchestrator records one:
    /// `artifacts.list` and `artifacts.get` read the index, `runs.get` reads the log.
    async fn record(&self, artifact: Artifact, body: &[u8]) {
        let made = to_value(&artifact);
        let by = artifact.produced_by.clone();
        self.stores.artifacts.put(artifact, body.to_vec()).await.unwrap();
        let payload = json!({ "stepRunId": by.step_run_id, "artifact": made });
        self.append("artifact.recorded", &by.run_id, payload).await;
    }

    fn artifact(&self, id: &str, kind: &str, run: &str, step: &str) -> Artifact {
        typed(json!({
            "id": id,
            "kind": kind,
            "name": kind,
            "path": format!("{CWD}/.orrery/artifacts/{id}.md"),
            "mediaType": "text/markdown",
            "contentHash": format!("sha256:{id}"),
            "size": 128,
            "version": 1,
            "producedBy": { "runId": run, "stepRunId": step, "agentId": "claude" },
            "parents": [],
            "data": {},
            "createdAt": self.clock.iso_now(),
        }))
    }

    /// Five runs that between them cover what the reads have to say something about:
    ///
    /// - `run-parent`: live, a retried step, a fan-out with two children and a skipped branch, an
    ///   artifact, and a lease, so it is really running rather than stale;
    /// - `run-child-ok`: a finished child;
    /// - `run-child-gone`: spawned by the parent, with no log, as if the store was rolled back under it;
    /// - `run-gate`: parked on a decision, with the artifact the decision is about;
    /// - `run-lost`: says it is running, and no lease backs that up, so it is stale;
    /// - `run-old`: finished in failure, named after its request because it has no work item.
    pub async fn runs() -> Self {
        let f = Fixture::empty();
        f.plan().await;
        f.parent().await;
        f.child().await;
        f.gate().await;

        // Claims to be running, with nothing heartbeating for it.
        f.created("run-lost", ("sdlc", "1"), json!({})).await;

        // Finished in failure, and has only a request to be named after.
        f.created("run-old", ("nightly", "1"), json!({ "requestId": "req-1" }))
            .await;
        let error = json!({ "code": "STEP_TIMEOUT", "message": "the build never finished" });
        f.append("run.failed", "run-old", json!({ "error": error })).await;

        // The parent is the one run something is actually driving.
        let lease = LeaseRequest {
            resource: run_lease_resource("run-parent"),
            holder: "test-holder".to_owned(),
            ttl_ms: Some(60_000),
            note: None,
        };
        f.stores.leases.acquire(lease).await.unwrap();

        // Two claims: one held by a live run, one by a run whose log is gone.
        let at = f.as_of();
        for claim in [
            json!({ "workItemId": "wi-2", "runId": "run-parent", "branch": "auth-ui", "stepRunId": "s-fan", "at": at }),
            json!({ "workItemId": "wi-3", "runId": "run-vanished", "branch": "auth-docs", "at": at }),
        ] {
            f.stores.claims.claim(typed(claim)).await.unwrap();
        }
        f
    }

    /// The request the runs are for, and its work items.
    async fn plan(&self) {
        let at = iso_from_ms(START);
        let request = json!({
            "id": "req-1",
            "title": "SSO rollout",
            "body": "Single sign-on across the estate.",
            "source": { "kind": "manual" },
            "status": "in-progress",
            "labels": [],
            "createdAt": at,
            "updatedAt": at,
        });
        self.stores.requests.put(typed(request)).await.unwrap();
        for (id, slug, title) in [
            ("wi-1", "auth-api", "Add the SSO callback"),
            ("wi-2", "auth-ui", "Wire the login button"),
            ("wi-3", "auth-docs", "Document the rollout"),
        ] {
            let item = json!({
                "id": id,
                "requestId": "req-1",
                "slug": slug,
                "title": title,
                "description": "",
                "kind": "task",
                "acceptanceCriteria": [],
                "dependsOn": [],
                "status": "in-progress",
                "produced": {},
                "priority": "normal",
                "createdAt": at,
                "updatedAt": at,
            });
            self.stores.work_items.put(typed(item)).await.unwrap();
        }
    }

    /// A retried step, then a fan-out the run is waiting on.
    async fn parent(&self) {
        let run = "run-parent";
        let rest = json!({ "requestId": "req-1", "workItemId": "wi-1", "vars": { "branch": "feat/sso" } });
        self.created(run, ("sdlc", "2"), rest).await;
        let opened = |step: &str, session: &str| json!({ "stepRunId": step, "sessionId": session, "agentId": "claude", "hostId": "local", "cwd": CWD });
        self.step(run, "s-build-1", ("build", "agent"), 1).await;
        let mut first = opened("s-build-1", "sess-1");
        first["model"] = json!("opus");
        self.append("agent.session.opened", run, first).await;
        let error = json!({ "code": "AGENT_TRANSPORT", "message": "agent went away" });
        let failed = json!({ "stepRunId": "s-build-1", "error": error, "willRetry": true });
        self.append("step.failed", run, failed).await;
        self.step(run, "s-build-2", ("build", "agent"), 2).await;
        // A fork of the first attempt's session, as a `fork` step's session records it.
        let mut second = opened("s-build-2", "sess-2");
        second["fork"] = json!({
            "fromStepRunId": "s-build-1", "fromSessionId": "sess-1", "at": "entry-1", "point": "end",
        });
        self.append("agent.session.opened", run, second).await;
        let spec = self.artifact("art-spec", "spec", run, "s-build-2");
        self.record(spec, b"# Spec\n\nThe SSO callback, as designed.\n").await;
        self.completed(run, "s-build-2", json!(["art-spec"])).await;

        self.step(run, "s-fan", ("fanout", "parallel"), 1).await;
        let ui =
            json!({ "stepRunId": "s-fan", "childRunId": "run-child-ok", "branch": "auth-ui", "workItemId": "wi-2" });
        self.append("child.spawned", run, ui).await;
        let docs = json!({ "stepRunId": "s-fan", "childRunId": "run-child-gone", "branch": "auth-docs" });
        self.append("child.spawned", run, docs).await;
        let skipped = json!({ "stepRunId": "s-fan", "branch": "auth-perf", "reason": "dependency" });
        self.append("branch.skipped", run, skipped).await;
        let waiting = json!({ "stepRunId": "s-fan", "on": "child-run", "detail": "run-child-ok,run-child-gone" });
        self.append("step.waiting", run, waiting).await;
    }

    async fn child(&self) {
        let run = "run-child-ok";
        let rest = json!({
            "requestId": "req-1",
            "workItemId": "wi-2",
            "parentRunId": "run-parent",
            "parentStepRunId": "s-fan",
        });
        self.created(run, ("sdlc-item", "2"), rest).await;
        self.step(run, "s-ui", ("implement", "agent"), 1).await;
        self.completed(run, "s-ui", json!([])).await;
        let done = json!({ "outcome": "success", "message": "done" });
        self.append("run.completed", run, done).await;
    }

    async fn gate(&self) {
        let run = "run-gate";
        self.created(run, ("sdlc", "2"), json!({ "workItemId": "wi-3" })).await;
        self.step(run, "s-write", ("write", "agent"), 1).await;
        let review = self.artifact("art-review", "review", run, "s-write");
        let body = b"---\nverdict: approve\n---\n\nLooks right.\n";
        self.record(review, body).await;
        self.completed(run, "s-write", json!(["art-review"])).await;
        self.step(run, "s-gate", ("approve", "gate"), 1).await;
        let inputs = json!({ "stepRunId": "s-gate", "artifactIds": ["art-review"] });
        self.append("step.inputs", run, inputs).await;
        let asked = json!({
            "stepRunId": "s-gate",
            "requestId": "hi-1",
            "kind": "decision",
            "question": "Ship the rollout?",
            // Labels differ from ids on purpose: the wire carries ids, and a view that leaked labels
            // into `options` would answer the gate with words it cannot match.
            "options": [
                { "id": "approve", "label": "Approve and ship" },
                {
                    "id": "hold",
                    "label": "Hold for now",
                    "consequence": "The rollout stays parked until someone answers again.",
                },
            ],
            "context": { "artifact": "art-review" },
        });
        self.append("human.requested", run, asked).await;
        let waiting = json!({ "stepRunId": "s-gate", "on": "human-input", "detail": "hi-1" });
        self.append("step.waiting", run, waiting).await;
        self.append("run.paused", run, json!({ "reason": "human input" })).await;
    }

    /// A store whose artifacts are the point: three versions of one `spec`, made by three attempts at
    /// one node, and a screenshot that is not text.
    pub async fn artifacts() -> Self {
        let f = Fixture::empty();
        let run = "run-art";
        f.created(run, ("sdlc", "2"), json!({})).await;
        for version in 1..=3 {
            let step = format!("s-spec-{version}");
            f.step(run, &step, ("spec", "agent"), version).await;
            let id = format!("art-spec-v{version}");
            let mut spec = f.artifact(&id, "spec", run, &step);
            spec.version = version;
            f.record(spec, format!("# Spec v{version}\n").as_bytes()).await;
            f.completed(run, &step, json!([id])).await;
        }
        let shot = Artifact {
            name: "screenshot".to_owned(),
            media_type: "image/png".to_owned(),
            path: Some(format!("{CWD}/.orrery/artifacts/art-shot.png")),
            content_hash: sha256_bytes(&PNG_BODY),
            size: PNG_BODY.len() as i64,
            ..f.artifact("art-shot", "generic", run, "s-spec-3")
        };
        f.record(shot, &PNG_BODY).await;
        f
    }
}

const CWD: &str = "/work/orrery";
