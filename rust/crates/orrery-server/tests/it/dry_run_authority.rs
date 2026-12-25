//! Dry runs behind the token guard (#183): `workflowDrafts.dryRun` is a launch of the draft's
//! workflow, checked as one, and the root it creates is owned by its caller the same durable way
//! `runs.start` owns one. So the caller's own-runs credential can list and reopen its dry run, root
//! and child, across a restart, and a principal it is not owned by cannot. From
//! packages/daemon/test/dry-run-authority.test.ts.

use std::path::PathBuf;
use std::rc::Rc;

use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, ResourceScope, RunScope};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource};
use orrery_base::{Clock, FakeClock, Json, json};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_core::template::TemplateRegistry;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_protocol::DaemonCapability;
use orrery_protocol::generated::dry_run::{RUNS_DRY_RUN_REPORT_RESULT_SCHEMA, WORKFLOW_DRAFT_DRY_RUN_RESULT_SCHEMA};
use orrery_protocol::generated::runs::RUNS_LIST_RESULT_SCHEMA;
use orrery_reads::ReadModel;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::OrchestratorControl as _;
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::{Stores, memory_stores};
use orrery_testkit::{TempWorkspace, assert_includes};
use pretty_assertions::assert_eq;

use crate::dry_run_methods::{NoSessions, config_over, gated, workflow};
use crate::support::{request, rpc_as, run};
use crate::triggers_fixture::{each, result};

/// A draftable workflow whose dry run has a child: the registered `gated`.
const PARENT: &str = r#"id: parent
name: parent
version: "1"
start: s
nodes:
  s: { type: start }
  sub: { type: subworkflow, workflow: gated }
  e: { type: end }
edges:
  - { from: s, to: sub }
  - { from: sub, to: e }
"#;

struct Workspace {
    dir: TempWorkspace,
    clock: Rc<dyn Clock>,
    stores: Stores,
    credentials: Rc<CredentialStore>,
    alice: String,
    alice_reader: String,
    alice_narrow: String,
    bob_reader: String,
}

fn scope(workflows: Grant<String>, runs: RunScope) -> ResourceScope {
    ResourceScope {
        workflows,
        runs,
        plans: None,
    }
}

fn only(workflow_id: &str) -> Grant<String> {
    Grant::Only(vec![workflow_id.to_owned()])
}

fn credential(principal: &str, permissions: &[Permission], scope: ResourceScope) -> IssueOptions {
    IssueOptions {
        principal: principal.to_owned(),
        permissions: Some(permissions.to_vec()),
        scope: Some(scope),
        ..IssueOptions::default()
    }
}

impl Workspace {
    async fn new() -> Self {
        let clock: Rc<dyn Clock> = Rc::new(FakeClock::new());
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let issue = async |options: IssueOptions| credentials.issue(options).await.unwrap().token;
        // Drafting is a workspace-wide grant, so whoever starts a dry run is unrestricted; whoever
        // reads one back may be limited to its own runs, or to some workflows.
        let author = [
            Permission::ConfigRead,
            Permission::ConfigWrite,
            Permission::RunsStart,
            Permission::RunsRead,
        ];
        let reader = |principal: &str, workflows: Grant<String>| {
            credential(principal, &[Permission::RunsRead], scope(workflows, RunScope::Owned))
        };
        Workspace {
            dir: TempWorkspace::new(),
            stores: memory_stores(Some(clock.clone())),
            clock,
            alice: issue(credential("alice", &author, scope(Grant::All, RunScope::All))).await,
            alice_reader: issue(reader("alice", Grant::All)).await,
            alice_narrow: issue(reader("alice", only("gated"))).await,
            bob_reader: issue(reader("bob", Grant::All)).await,
            credentials: credentials.clone(),
        }
    }

    fn ownership_file(&self) -> PathBuf {
        self.dir.join("ownership.json")
    }

    /// A token-guarded daemon over the stores; a second call is the daemon after a restart.
    async fn serve(&self) -> Served {
        let mut workflows = WorkflowRegistry::default();
        workflows.register(workflow(&gated("gated"))).register(workflow(PARENT));
        let mut options = OrchestratorOptions::new(
            self.stores.clone(),
            Rc::new(AgentRegistry::new(self.clock.clone())),
            Rc::new(workflows),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoSessions::default()),
        );
        options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new("/tmp")));
        options.human_input = Some(Rc::new(PausingHumanInput));
        options.clock = Some(self.clock.clone());
        options.lease.ttl_ms = Some(120_000);
        let orchestrator = Orchestrator::new(options);
        let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
        let config = config_over(&self.dir, &[("parent", PARENT)]);
        let control = Rc::new(ControlModel::with_dry_runs(
            ControlModelOptions {
                orchestrator: orchestrator.clone(),
                reads: reads.clone(),
                generations: None,
                permissions_file: None,
                config: Some(config.clone()),
                clock: None,
            },
            orchestrator.clone(),
        ));
        let source = EngineSource::new(orchestrator.clone());
        let auth = DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(Rc::new(MemoryAuditSink::default())),
            ..TokenAuthOptions::new(
                self.credentials.clone(),
                OwnershipStore::open(self.ownership_file()).unwrap(),
                source.clone(),
            )
        });
        let capabilities = vec![
            DaemonCapability::RunsRead,
            DaemonCapability::RunsSubscribe,
            DaemonCapability::RunsControl,
        ];
        let sources = MethodSources {
            reads: Some(reads),
            control: Some(control),
            config: Some(config),
            source: Some(source),
            ..MethodSources::new("0.0.0-dry-run", capabilities)
        };
        let mut options = DaemonOptions::new(sources, auth);
        options.workspace_id = Some("11111111-1111-4111-8111-111111111112".to_owned());
        Served {
            daemon: start_daemon(options).await.unwrap(),
            orchestrator,
        }
    }
}

struct Served {
    daemon: DaemonHandle,
    orchestrator: Rc<Orchestrator>,
}

impl Served {
    async fn rpc(&self, token: &str, method: &str, params: Json) -> Json {
        rpc_as(&self.daemon, token, &request(1, method, params)).await
    }

    /// `runs.list { dryRuns: "only" }`: the ids, sorted.
    async fn dry_runs(&self, token: &str) -> Vec<String> {
        let listed = self.rpc(token, "runs.list", json!({ "dryRuns": "only" })).await;
        let listed = &result(&listed, &RUNS_LIST_RESULT_SCHEMA)["runs"];
        let ids = each(listed, "id").into_iter();
        let mut ids = Vec::from_iter(ids.map(|id| id.as_str().unwrap().to_owned()));
        ids.sort_unstable();
        ids
    }

    async fn report(&self, token: &str, run_id: &str) -> Json {
        self.rpc(token, "runs.dryRunReport", json!({ "runId": run_id })).await
    }

    async fn close(&self) {
        self.daemon.close().await.unwrap();
    }
}

#[test]
fn cannot_be_granted_to_a_caller_whose_workflow_or_run_scope_is_restricted() {
    run(async {
        let w = Workspace::new().await;
        // The draft grants are workspace-wide, so a restricted credential cannot carry them, and the
        // call refuses one that somehow does at the guard and again before creating anything.
        let drafting = [Permission::ConfigRead, Permission::ConfigWrite, Permission::RunsStart];
        let restricted = credential("carol", &drafting, scope(only("parent"), RunScope::Owned));
        let refused = w.credentials.issue(restricted).await.expect_err("a refusal");
        assert!(
            refused.message().contains("cannot be granted to a restricted scope"),
            "{refused:?}"
        );
        let s = w.serve().await;
        let params = json!({ "workflowId": "parent", "expectedRevision": 0 });
        let answer = s.rpc(&w.alice_reader, "workflowDrafts.dryRun", params).await;
        assert_includes(&answer, json!({ "ok": false, "error": { "code": "AUTH_FORBIDDEN" } }));
        assert_eq!(s.orchestrator.list_runs().await.unwrap(), Vec::<String>::new());
        s.close().await;
    });
}

#[test]
fn owns_the_root_for_its_creator_whose_own_runs_credential_lists_and_reopens_it_after_a_restart() {
    run(async {
        let w = Workspace::new().await;
        let first = w.serve().await;
        let opened = first
            .rpc(&w.alice, "workflowDrafts.open", json!({ "workflowId": "parent" }))
            .await;
        assert_eq!(opened["ok"], true, "{opened:#}");
        let params = json!({ "workflowId": "parent", "expectedRevision": opened["result"]["revision"] });
        let answer = first.rpc(&w.alice, "workflowDrafts.dryRun", params).await;
        let simulated = result(&answer, &WORKFLOW_DRAFT_DRY_RUN_RESULT_SCHEMA);
        let run_id = simulated["runId"].as_str().unwrap();
        let runs = each(&simulated["report"]["runs"], "runId");
        assert_eq!(runs.len(), 2);
        let child_id = runs[1].as_str().unwrap();
        first.close().await;

        // Durable, not this process's memory: a fresh ownership store reads it from disk.
        let ownership = OwnershipStore::open(w.ownership_file()).unwrap();
        assert_eq!(ownership.owner(run_id).unwrap().as_deref(), Some("alice"));
        let s = w.serve().await;
        let mut both = [run_id, child_id];
        both.sort_unstable();
        assert_eq!(s.dry_runs(&w.alice_reader).await, both);
        for id in both {
            let again = s.report(&w.alice_reader, id).await;
            let again = result(&again, &RUNS_DRY_RUN_REPORT_RESULT_SCHEMA);
            assert_eq!(again["report"]["runId"], id);
        }

        // bob may read his own runs only, and this one is not his. alice limited to another workflow
        // does not see it either: the scope applies to dry runs.
        for token in [&w.bob_reader, &w.alice_narrow] {
            assert_eq!(s.dry_runs(token).await, Vec::<String>::new());
            for id in both {
                let hidden = s.report(token, id).await;
                assert_includes(&hidden, json!({ "ok": false, "error": { "code": "RUN_NOT_FOUND" } }));
            }
        }
        s.close().await;
    });
}
