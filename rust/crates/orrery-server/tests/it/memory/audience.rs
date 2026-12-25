//! #1402: a memory consolidation run carries the record of the request it consolidates (people's
//! answers and review notes, in its vars, its log and the consolidator's deliverable), so the
//! daemon shows it only to who may read that request's program run: its audience. Not by its own
//! workflow, and not to an operator who may see ordinary runs but not that one.
//!
//! From packages/daemon/test/memory-consolidation-audience-1402.test.ts, over the parts of
//! security-harness.ts it uses: runs are started through `runs.start` by the principals themselves,
//! so ownership is attributed the way it is in production, and each parks at a gate.

use orrery_auth::principal::{Grant, ResourceScope, RunScope};
use orrery_base::{FakeClock, JsonObject};
use orrery_core::util::hash::sha256;
use orrery_core::workflow::parse_workflow;
use orrery_memory::{MEMORY_CONSOLIDATION_VAR, MEMORY_RECORD_VAR};
use orrery_model::Artifact;
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use pretty_assertions::assert_eq;

use super::*;

const EVIDENCE: &str = "Use pnpm, not npm. (alice's own review note)";

/// A workflow that parks at a gate, so there is a live decision to authorize.
fn gated(id: &str) -> String {
    format!(
        r#"
id: {id}
name: {id}
start: s
nodes:
  s: {{ type: start }}
  gate: {{ type: gate, question: "Ship it?", options: [ship, hold] }}
  shipped: {{ type: end }}
  held: {{ type: end, outcome: failure }}
edges:
  - {{ from: s, to: gate }}
  - {{ from: gate, to: shipped, when: "choice == 'ship'" }}
  - {{ from: gate, to: held }}
"#
    )
}

/// A launch whose vars name the request `run_id` works for, as a consolidation's do.
fn naming(run_id: &str) -> JsonObject {
    let named = json!({ "requestId": "req-alice", "runId": run_id });
    JsonObject::from_iter([(MEMORY_CONSOLIDATION_VAR.to_owned(), named)])
}

struct Harness {
    daemon: DaemonHandle,
    credentials: Rc<CredentialStore>,
    orchestrator: Rc<Orchestrator>,
    owner: String,
    alice: String,
    bob: String,
    /// alice's parked run, the request that is consolidated.
    request: String,
    /// The run a CLI or a daemon from before authentication would have left, which nobody owns.
    legacy: String,
    /// May read every run of the `other` workflow, and so this daemon's ordinary run status; the
    /// request being consolidated (alice's `gated` run) is not one of them.
    operator: String,
    consolidation: String,
}

impl Harness {
    async fn new() -> Self {
        let clock: Rc<dyn Clock> = Rc::new(FakeClock::new());
        let stores = memory_stores(Some(clock.clone()));
        let mut workflows = WorkflowRegistry::default();
        for id in ["gated", "other"] {
            workflows.register(parse_workflow(&gated(id), id).unwrap());
        }
        let orchestrator = engine(&stores, &clock, workflows);
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let daemon = serve(Served {
            orchestrator: orchestrator.clone(),
            credentials: credentials.clone(),
            clock,
            read_only: false,
            memory: None,
        })
        .await;
        let mut harness = Harness {
            owner: issue(&credentials, "owner", PresetName::Owner).await,
            alice: issue(&credentials, "alice", PresetName::Client).await,
            bob: issue(&credentials, "bob", PresetName::Client).await,
            daemon,
            credentials,
            orchestrator,
            request: String::new(),
            legacy: String::new(),
            operator: String::new(),
            consolidation: String::new(),
        };
        harness.request = harness.started(&harness.alice, json!({ "workflowId": "gated" })).await;
        harness.started(&harness.bob, json!({ "workflowId": "gated" })).await;
        harness.legacy = harness.start_and_run(None).await;
        harness.operator = harness
            .scoped("operator", "other", &[Permission::RunsRead, Permission::ArtifactsRead])
            .await;
        // As the daemon starts one: no actor, no parent, the request's program run named in its vars.
        // Parked at its gate, so there is something to answer, resume or cancel.
        harness.consolidation = harness.start_and_run(Some(naming(&harness.request))).await;
        let record = json!({ "requestId": "req-alice", "evidence": EVIDENCE });
        let event = json!({
            "type": "vars.set",
            "runId": harness.consolidation,
            "payload": { "vars": { MEMORY_RECORD_VAR: record } },
        });
        stores.events.append(from_value(event).unwrap()).await.unwrap();
        let body = format!("candidates quoting: {EVIDENCE}\n");
        let artifact: Artifact = from_value(json!({
            "id": "art-candidates",
            "kind": "spec",
            "name": "spec",
            "path": "/tmp/art-candidates.md",
            "mediaType": "text/markdown",
            "contentHash": sha256(&body),
            "size": body.len(),
            "version": 1,
            "producedBy": {
                "runId": harness.consolidation,
                "stepRunId": format!("{}-step", harness.consolidation),
                "agentId": "claude",
            },
            "parents": [],
            "data": {},
            "createdAt": "1970-01-01T00:00:00.000Z",
        }))
        .unwrap();
        stores.artifacts.put(artifact, body.into_bytes()).await.unwrap();
        harness
    }

    async fn rpc(&self, token: &str, method: &str, params: Json) -> Json {
        rpc_as(&self.daemon, token, &request(7, method, params)).await
    }

    async fn allows(&self, token: &str, method: &str, params: Json) -> bool {
        self.rpc(token, method, params).await["ok"] == json!(true)
    }

    /// A run `token` starts.
    async fn started(&self, token: &str, params: Json) -> String {
        let answer = self.rpc(token, "runs.start", params).await;
        assert_eq!(answer["ok"], json!(true), "{answer}");
        answer["result"]["runId"].as_str().unwrap().to_owned()
    }

    /// A run of `other` nobody asked the daemon for, driven until it parks.
    async fn start_and_run(&self, vars: Option<JsonObject>) -> String {
        let run = self.start(vars).await;
        self.orchestrator.run(&run).await.unwrap();
        run
    }

    async fn start(&self, vars: Option<JsonObject>) -> String {
        let options = StartRunOptions {
            workflow_id: Some("other".to_owned()),
            vars,
            ..StartRunOptions::default()
        };
        self.orchestrator.start_run(options, None).await.unwrap()
    }

    /// A credential for every run of one workflow.
    async fn scoped(&self, principal: &str, workflow: &str, permissions: &[Permission]) -> String {
        let options = IssueOptions {
            principal: principal.to_owned(),
            permissions: Some(permissions.to_vec()),
            scope: Some(ResourceScope {
                workflows: Grant::Only(vec![workflow.to_owned()]),
                runs: RunScope::All,
                plans: None,
            }),
            ..IssueOptions::default()
        };
        self.credentials.issue(options).await.unwrap().token
    }

    async fn listed(&self, token: &str) -> Vec<String> {
        let answer = self.rpc(token, "runs.list", json!({ "limit": 500 })).await;
        let runs = answer["result"]["runs"].as_array().unwrap();
        runs.iter().map(|run| run["id"].as_str().unwrap().to_owned()).collect()
    }

    /// The open questions of the consolidation.
    async fn gates(&self) -> Vec<String> {
        let pending = self.orchestrator.pending_inputs(Some(&self.consolidation), None);
        pending.await.unwrap().into_iter().map(|input| input.id).collect()
    }
}

#[test]
fn is_the_requests_own_readers_the_requester_sees_it_and_so_does_the_owner() {
    run(async {
        let h = Harness::new().await;
        for token in [&h.alice, &h.owner] {
            assert!(h.listed(token).await.contains(&h.consolidation));
            let this = json!({ "runId": h.consolidation });
            assert!(h.allows(token, "runs.get", this.clone()).await);
            let events = h.rpc(token, "runs.events", this).await;
            assert!(stringify(&events["result"]).contains(EVIDENCE), "{events}");
            let artifact = h
                .rpc(token, "artifacts.get", json!({ "artifactId": "art-candidates" }))
                .await;
            let text = artifact["result"]["text"].as_str().unwrap();
            assert!(text.contains(EVIDENCE), "{text}");
        }
        h.daemon.close().await.unwrap();
    });
}

#[test]
fn hides_it_from_an_operator_who_sees_ordinary_runs_but_not_the_request_and_from_other_people() {
    run(async {
        let h = Harness::new().await;
        // Ordinary run status is still the operator's to see.
        assert!(h.listed(&h.operator).await.contains(&h.legacy));
        assert!(h.allows(&h.operator, "runs.get", json!({ "runId": h.legacy })).await);
        // The request itself is not, and nor is its consolidation, though its workflow is `other`.
        assert!(!h.allows(&h.operator, "runs.get", json!({ "runId": h.request })).await);
        for token in [&h.operator, &h.bob] {
            assert!(!h.listed(token).await.contains(&h.consolidation));
            for (method, params) in [
                ("runs.get", json!({ "runId": h.consolidation })),
                ("runs.events", json!({ "runId": h.consolidation })),
                ("artifacts.get", json!({ "artifactId": "art-candidates" })),
                ("artifacts.get", json!({ "runId": h.consolidation, "name": "spec" })),
            ] {
                let refused = h.rpc(token, method, params).await;
                assert_eq!(refused["ok"], json!(false), "{method}");
                assert!(!stringify(&refused).contains(EVIDENCE), "{refused}");
            }
            let artifacts = h.rpc(token, "artifacts.list", json!({})).await;
            assert!(!stringify(&artifacts).contains("art-candidates"), "{artifacts}");
        }
        h.daemon.close().await.unwrap();
    });
}

#[test]
fn is_never_borrowed_from_a_run_that_names_an_audience_itself_nor_by_a_run_someone_started() {
    run(async {
        let h = Harness::new().await;
        // A daemon-started run naming the consolidation as its audience grants nobody but the owner.
        let chained = json!({ "runId": h.start(Some(naming(&h.consolidation))).await });
        assert!(!h.allows(&h.alice, "runs.get", chained.clone()).await);
        assert!(!h.allows(&h.operator, "runs.get", chained).await);
        // A run bob starts that names alice's run is bob's, and stays out of alice's sight.
        let start = json!({ "workflowId": "gated", "vars": naming(&h.request) });
        let bobs = json!({ "runId": h.started(&h.bob, start).await });
        assert!(h.allows(&h.bob, "runs.get", bobs.clone()).await);
        assert!(!h.allows(&h.alice, "runs.get", bobs).await);
        h.daemon.close().await.unwrap();
    });
}

#[test]
fn lends_reading_only_the_requests_readers_cannot_cancel_resume_or_answer_it() {
    run(async {
        let h = Harness::new().await;
        // Scoped to the request's own workflow, with control and answering: it may read the
        // consolidation through the request, and that is all.
        let grants = [
            Permission::RunsRead,
            Permission::ArtifactsRead,
            Permission::RunsControl,
            Permission::InputsAnswer,
        ];
        let controller = h.scoped("controller", "gated", &grants).await;
        let gates = h.gates().await;
        let gate = &gates[0];
        let this = json!({ "runId": h.consolidation });
        for token in [&controller, &h.alice] {
            assert!(h.allows(token, "runs.get", this.clone()).await);
            for (method, params) in [
                ("runs.cancel", this.clone()),
                ("runs.resume", this.clone()),
                ("inputs.answer", json!({ "requestId": gate, "choice": "ship" })),
                (
                    "inputs.answer",
                    json!({ "requestId": gate, "runId": h.consolidation, "choice": "ship" }),
                ),
            ] {
                assert!(!h.allows(token, method, params.clone()).await, "{method} {params}");
            }
            assert_eq!(h.gates().await, [gate.as_str()]);
        }
        let state = h.orchestrator.get_state(&h.consolidation).await.unwrap();
        assert_ne!(state.run.status.as_str(), "cancelled");
        // The owner, unrestricted, may act on it as on any run nobody owns.
        assert!(h.allows(&h.owner, "runs.cancel", this).await);
        h.daemon.close().await.unwrap();
    });
}
