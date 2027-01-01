//! A one-off workflow the coordinator proposes (#2445), on a daemon that starts what is approved with its
//! own admission, as `orrery serve` wires it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use orrery_auth::bootstrap::open_auth_directory;
use orrery_base::{Json, json};
use orrery_contracts::agents::AgentRegistry;
use orrery_coordinator::gateway::{ActionApproval, CoordinatorApprovals, CoordinatorMandateLimits, ReadApproval};
use orrery_coordinator::host::{CoordinatorHostConfig, CoordinatorHostOptions};
use orrery_coordinator::one_off::CoordinatorOneOffSource;
use orrery_coordinator::service::CoordinatorServiceConfig;
use orrery_coordinator::transport::in_process_tool_transport;
use orrery_core::workflow::one_off_workflow_id;
use orrery_engine::session_slots::SessionSlots;
use orrery_hosts::LocalHost;
use orrery_js::json::to_value;
use orrery_model::{AgentSpec, LocalHost as LocalSpec, MutationActor, RunCoordinatorAttribution, RunStatus};
use orrery_protocol::generated::coordinator::{CoordinatorActionDetailView, CoordinatorActionsListResult};
use orrery_protocol::{CoordinatorOneOffActionArgs, ProtocolError};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_schema::Parse;
use orrery_server::{CoordinatorSection, CoordinatorServiceSource, CoordinatorSource, DaemonOptions, OneOffLaunch};
use orrery_store::{CoordinatorJournalOptions, InMemoryCoordinatorJournal};
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::enabled;
use crate::scripted::{Factory, ScriptedCoordinator, call, say};
use crate::start::{files, graph, listed};
use crate::world::{Served, World, configuration, quick};

const COORDINATOR: &str = "coord";

/// The coordinator, whose agent plays `script`, on this machine.
fn coordinator(world: &World, script: &Rc<ScriptedCoordinator>) -> CoordinatorServiceSource {
    let section = CoordinatorSection {
        service: CoordinatorServiceConfig {
            host: CoordinatorHostConfig {
                agent: Some(COORDINATOR.to_owned()),
                max_live_sessions: 1,
                idle_close_minutes: 10,
            },
            summary_after_chars: None,
            retention_days: None,
            action_expiry_minutes: None,
            mandates: Some(CoordinatorMandateLimits {
                max_actions: 20,
                max_hours: 24,
            }),
            one_off_max_turns: None,
        },
        approvals: Some(CoordinatorApprovals {
            read: ReadApproval::Allow,
            message: Some(ActionApproval::Ask),
            mutate: Some(ActionApproval::Ask),
            run: Some(ActionApproval::Ask),
        }),
    };
    let agents = || {
        let agents = AgentRegistry::default();
        let host = LocalHost::new(LocalSpec::new("local".to_owned()));
        agents.add_host(Rc::new(host)).unwrap();
        let agent = json!({ "id": COORDINATOR, "command": "scripted-coordinator" });
        agents.add_agent(AgentSpec::parse(&agent).unwrap()).unwrap();
        Rc::new(agents)
    };
    let journal = InMemoryCoordinatorJournal::in_memory(CoordinatorJournalOptions::default());
    let generations = &world.app.generations;
    let (material, context) = (generations.clone(), generations.clone());
    CoordinatorServiceSource {
        host: Some(CoordinatorHostOptions {
            session_factory: Rc::new(Factory(script.clone())),
            agents: Rc::new(agents),
            slots: SessionSlots::default(),
            scratch_root: world.dir.join(".orrery-test-scratch").to_str().unwrap().to_owned(),
            transport: in_process_tool_transport(),
            logger: None,
        }),
        one_off: Some(CoordinatorOneOffSource {
            material: Rc::new(move || material.current()),
            context: Rc::new(move |material| context.one_off_context(material)),
            permission_files: Vec::new(),
            start: None,
        }),
        one_off_launch: Some(OneOffLaunch {
            generations: generations.clone(),
            workflows: world.app.orchestrator.stores().workflows.clone(),
        }),
        ..CoordinatorServiceSource::new(Rc::new(journal), Rc::new(move || Some(section.clone())))
    }
}

/// A daemon whose coordinator was told to tidy up, and proposed a graph for it.
struct Proposed {
    served: Served,
    token: String,
    approver: MutationActor,
    script: Rc<ScriptedCoordinator>,
    thread_id: String,
    actions: Vec<CoordinatorActionDetailView>,
}

impl Proposed {
    async fn new(world: &World, graph: Json) -> Self {
        Self::with(world, graph, |_| {}).await
    }

    async fn with(world: &World, graph: Json, more: impl FnOnce(&mut DaemonOptions)) -> Self {
        let args = json!({ "task": "Tidy up", "graph": graph, "inputs": { "area": "app" }, "maxTurns": 3 });
        let script = ScriptedCoordinator::playing(vec![
            vec![call("run_one_off_workflow", args), say("Approve it.")],
            vec![say("Seen.")],
        ]);
        let (token, approver) = world.owner().await;
        let service = coordinator(world, &script);
        let served = world.serve_with(|options| {
            options.coordinator = Some(CoordinatorSource::Service(Box::new(service)));
            more(options);
        });
        let mut proposed = Proposed {
            served: served.await,
            token,
            approver,
            script,
            thread_id: String::new(),
            actions: Vec::new(),
        };
        let opened = proposed.ok("coordinator.threads.open", json!({})).await;
        opened["thread"]["id"]
            .as_str()
            .unwrap()
            .clone_into(&mut proposed.thread_id);
        proposed.turn("tidy up").await;
        let listed = proposed.ok("coordinator.actions.list", proposed.thread()).await;
        proposed.actions = CoordinatorActionsListResult::parse(&listed).unwrap().actions;
        proposed
    }

    fn thread(&self) -> Json {
        json!({ "threadId": self.thread_id })
    }

    async fn ok(&self, method: &str, params: Json) -> Json {
        let answer = self.served.call(&self.token, method, params).await;
        answer.unwrap_or_else(|error| panic!("{method}: {error:?}"))
    }

    /// Say `text`, and wait for the turn it starts to end.
    async fn turn(&self, text: &str) {
        let said = json!({ "threadId": self.thread_id, "text": text });
        self.ok("coordinator.send", said).await;
        let ended = async {
            loop {
                let now = self.ok("coordinator.threads.get", self.thread()).await;
                if now["thread"].get("runningTurn").is_none() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(10), ended).await;
        waited.expect("the turn has not ended after ten seconds");
    }

    /// The card, as its approval left it.
    async fn approve(&self) -> Result<Json, ProtocolError> {
        let action = &self.actions[0];
        let mut approval = self.thread();
        approval["actionId"] = json!(action.id);
        approval["decision"] = json!("approve");
        approval["argsDigest"] = json!(action.args_digest);
        let decided = self
            .served
            .call(&self.token, "coordinator.actions.decide", approval)
            .await;
        decided.map(|mut decided| decided["action"].take())
    }
}

#[test]
fn runs_once_one_card_is_approved_as_the_approver_and_nothing_is_published() {
    let _on = enabled();
    local(async {
        let world = World::new(&configuration()).await;
        let before = (files(&world.dir), listed(&world));
        let coordinated = Proposed::new(&world, graph()).await;
        assert_eq!(coordinated.actions.len(), 1);
        assert_eq!(world.runs().await, [""; 0]);

        let action = coordinated.approve().await.unwrap();
        let roots = world.roots().await;
        let [run_id] = &*roots else {
            panic!("one run: {roots:?}")
        };
        assert_includes(
            &action,
            json!({ "status": "executed", "outcome": "ok", "receipt": run_id }),
        );
        world.drives(1).await;
        let summary = world.app.orchestrator.get_summary(run_id).await.unwrap();
        assert_eq!(summary.status, RunStatus::Paused);
        let created = world.created(run_id).await.unwrap();
        assert_eq!(created.actor.unwrap().principal_id, "owner");
        let asked = created.coordinator.unwrap();
        assert_eq!(
            (&asked.thread_id, &asked.action_id),
            (&coordinated.thread_id, &coordinated.actions[0].id)
        );
        assert_eq!(asked.attribution, RunCoordinatorAttribution::Verified);
        assert_eq!(created.one_off.unwrap().task, "Tidy up");
        assert_eq!(created.turn_limit.unwrap().max, 3);
        assert_eq!(world.auth.ownership.owner(run_id).unwrap().as_deref(), Some("owner"));

        coordinated.turn("how is it going?").await;
        let records = coordinated.script.records.borrow().clone();
        let prompts = records.iter().flat_map(|record| record.prompts.borrow().clone());
        let last = prompts.last().unwrap();
        assert!(last.contains(&format!("run {run_id}")), "{last}");
        assert_eq!((files(&world.dir), listed(&world)), before);
        coordinated.served.close().await;
    });
}

#[test]
fn starts_nothing_while_the_daemon_admits_no_new_work() {
    let _on = enabled();
    local(async {
        let world = World::new(&configuration()).await;
        let open = Rc::new(Cell::new(true));
        let now = open.clone();
        let coordinated = Proposed::with(&world, quick(), |options| {
            options.maintenance.new_admission_open = Some(Rc::new(move || Ok(now.get())));
        });
        let coordinated = coordinated.await;
        open.set(false);
        let action = coordinated.approve().await.unwrap();
        assert_includes(&action, json!({ "outcome": "failed", "attempted": false }));
        assert_eq!(world.runs().await, [""; 0]);
        coordinated.served.close().await;
    });
}

/// Neither a run nor a recorded workflow came of the card.
async fn nothing_came_of_it(world: &World, action: &CoordinatorActionDetailView) {
    assert_eq!(world.runs().await, [""; 0]);
    let args = CoordinatorOneOffActionArgs::parse(&to_value(&action.args)).unwrap();
    let id = one_off_workflow_id(&action.id, &args.checked.graph_revision);
    let recorded = world.app.orchestrator.stores().workflows.versions(&id).await;
    assert_eq!(recorded.unwrap(), [""; 0]);
}

/// Revokes a credential from outside the daemon, as `orrery auth revoke` does, while the daemon stands still.
fn revoke_meanwhile(dir: &TempWorkspace, credential_id: String) {
    let auth = dir.join(".auth");
    let elsewhere = std::thread::spawn(move || {
        local(async {
            let auth = open_auth_directory(&auth).unwrap();
            assert!(auth.credentials.revoke(&credential_id).await.unwrap());
        });
    });
    elsewhere.join().unwrap();
}

#[test]
fn starts_nothing_when_the_approvers_credential_is_revoked_before_the_approval() {
    let _on = enabled();
    local(async {
        let world = World::new(&configuration()).await;
        let coordinated = Proposed::new(&world, quick()).await;
        let credential_id = coordinated.approver.credential_id.as_deref().unwrap();
        assert!(world.auth.credentials.revoke(credential_id).await.unwrap());
        let refused = coordinated.approve().await.unwrap_err();
        assert_eq!(refused.code.as_str(), "AUTH_INVALID");
        nothing_came_of_it(&world, &coordinated.actions[0]).await;
        coordinated.served.close().await;
    });
}

#[test]
fn starts_nothing_when_the_approvers_credential_is_revoked_during_the_start() {
    let _on = enabled();
    local(async {
        let world = World::new(&configuration()).await;
        // The start asks this after its first look at the credential, and before it captures the graph.
        let revokes: Rc<Cell<Option<String>>> = Rc::default();
        let (armed, dir) = (revokes.clone(), world.dir.clone());
        let coordinated = Proposed::with(&world, quick(), |options| {
            options.maintenance.new_admission_open = Some(Rc::new(move || {
                if let Some(credential_id) = armed.take() {
                    revoke_meanwhile(&dir, credential_id);
                }
                Ok(true)
            }));
        });
        let coordinated = coordinated.await;
        revokes.set(coordinated.approver.credential_id.clone());
        let action = coordinated.approve().await.unwrap();
        assert_includes(
            &action,
            json!({ "outcome": "failed", "attempted": false, "code": "AUTH_INVALID" }),
        );
        assert_eq!(revokes.take(), None);
        nothing_came_of_it(&world, &coordinated.actions[0]).await;
        coordinated.served.close().await;
    });
}

#[test]
fn is_not_offered_by_a_daemon_without_retry_safe_admission() {
    let _on = enabled();
    local(async {
        let world = World::new(&configuration()).await;
        let coordinated = Proposed::with(&world, quick(), |options| {
            options.sources.submission_workspace_id = None;
        });
        let coordinated = coordinated.await;
        assert_eq!(coordinated.actions, []);
        let listed = coordinated.ok("coordinator.tools.list", coordinated.thread()).await;
        let names = listed["tools"].as_array().unwrap().iter().map(|tool| &tool["name"]);
        let one_off: Vec<_> = names
            .filter(|name| name.as_str().unwrap().contains("one_off"))
            .collect();
        assert_eq!(one_off, [&json!("check_one_off_workflow")]);
        coordinated.served.close().await;
    });
}
