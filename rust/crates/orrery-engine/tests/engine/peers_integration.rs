//! Peer collaboration wired end to end in the orchestrator (#373, #376, #1854, #1855): a step serves its
//! own `orrery-peers`; a node that opted in to steering gets a session opened for it and a live delivery
//! that an operator's guidance goes through; a delegated step registers no participant and hands its
//! session the group to bridge. From packages/engine/test/peers-integration.test.ts; the seam's own cases
//! ("the seam's default orrery-peers server") are in orrery-peers' `default_server.rs`.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_base::{AbortSignal, ErrorCode, Result, json, system_clock};
use orrery_contracts::acp::SessionUpdate;
use orrery_contracts::agents::{
    AgentRegistry, AgentSession, LocalMcpCallContext, LocalMcpServer, LocalMcpToolResult, OpenSessionOptions,
    PromptOptions, SessionUpdateEvent, SteerFrom, SteerOptions, SteerOutcome, SteerResult, Steering, TurnCollaboration,
    TurnCollaborationLimits, TurnCollaborationScope, TurnResult,
};
use orrery_core::features::only_features;
use orrery_core::peers::{PeerLimits, PeerService as _, peer_run_scope_id};
use orrery_engine::orchestrator::{OperatorSteer, Orchestrator};
use orrery_hosts::LocalHost;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::{AgentSpec, AgentUpdateSummary, PeerCollaborationConfig, RunState, RunStatus};
use orrery_peers::{JournalPeerService, JournalPeerServiceOptions, PeerStepSeam, PeerStepSeamOptions};
use orrery_run::live_delivery::{LiveAuditEntry, LiveOutcome, LiveRefusal, LiveSourceKind};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_schema::Parse as _;
use orrery_store::InMemoryMailboxJournal;
use orrery_testkit::{FakeSession, local};

use crate::sessions::{Sessions, agents, assert_completed, end_turn, session};
use crate::support::{Engine, workflow};

pub const FLAG: &[&str] = &["peer-collaboration"];

/// Two groups for eight participants each.
pub fn config() -> Option<PeerCollaborationConfig> {
    let bound = json!({ "maxParticipants": 8 });
    from_value(json!({ "groups": { "build-team": bound, "review": bound } })).unwrap()
}

/// The names of the local servers a session was offered.
pub fn offered(options: &OpenSessionOptions) -> Vec<String> {
    let servers = options.local_mcp_servers.iter().flatten();
    servers.map(|server| server.name().to_owned()).collect()
}

/// A peer service of its own, and the seam to it in the engine.
fn joined(engine: &Engine) -> JournalPeerService {
    let journal = InMemoryMailboxJournal::new(system_clock());
    let service = JournalPeerService::new(JournalPeerServiceOptions::new(Rc::new(journal)));
    let mut options = PeerStepSeamOptions::new(Rc::new(service.clone()));
    options.collaboration = Some(Rc::new(config));
    let seam = Rc::new(PeerStepSeam::new(options));
    engine.orchestrator.peers.set(Some(seam));
    service
}

/// From packages/engine/test/peers-lifecycle.test.ts, "the orchestrator's peers seam". Its other cases need
/// no orchestrator and are in orrery-peers' `lifecycle.rs`.
mod the_orchestrators_peers_seam {
    use pretty_assertions::assert_eq;

    use super::*;

    /// What the one session of a run was offered, and what `peers_list` answered in its turn.
    #[derive(Default)]
    struct Seen {
        offered: RefCell<Vec<String>>,
        listed: RefCell<Option<LocalMcpToolResult>>,
    }

    fn fixture() -> (Engine, JournalPeerService, Rc<Seen>) {
        let team = workflow(
            r#"
id: team
name: team
start: work
nodes:
  work:
    type: agent
    agent: local-a
    prompt: "Go."
    collaboration: { group: build-team, can: [discover, send, receive] }
  done: { type: end }
edges: [{ from: work, to: done }]
"#,
        );
        let seen: Rc<Seen> = Rc::default();
        let saw = seen.clone();
        let sessions = Sessions::new(move |options, n| {
            saw.offered.replace(offered(options));
            let mut session = session(options, n);
            session.served_local_mcp_servers = Some(offered(options));
            let mut servers = options.local_mcp_servers.iter().flatten();
            let peers = servers.find(|server| server.name() == "orrery-peers").cloned();
            let saw = saw.clone();
            session.on_prompt = Some(Box::new(move |_, _| {
                let (peers, saw) = (peers.clone(), saw.clone());
                Box::pin(async move {
                    if let Some(peers) = peers {
                        let context = LocalMcpCallContext {
                            turn_id: Some("turn".to_owned()),
                            ..LocalMcpCallContext::default()
                        };
                        let listed = peers.call("peers_list", json!({}), AbortSignal::never(), context);
                        saw.listed.replace(Some(listed.await?));
                    }
                    end_turn()
                })
            }));
            Ok(session)
        });
        let engine = Engine::with([team], |options| {
            options.agents = agents(json!([{ "id": "local-a", "command": "unused" }]));
            options.session_factory = sessions;
        });
        let service = joined(&engine);
        (engine, service, seen)
    }

    #[test]
    fn registers_the_steps_participant_at_its_session_and_closes_it_when_the_step_completes() {
        let _on = only_features(FLAG);
        local(async {
            let (engine, service, seen) = fixture();
            let state = engine.start_and_run("team", json!({})).await;
            assert_completed(&state);
            assert_eq!(seen.offered.take(), ["orrery-peers"]);
            let listed = seen.listed.take().unwrap();
            assert_ne!(listed.is_error, Some(true), "{:?}", listed.content);
            let scope = peer_run_scope_id(&state.run.id);
            let [snapshot] = &service.participants(&scope).await.unwrap()[..] else {
                panic!("one participant");
            };
            let participant = to_value(&snapshot.participant);
            let recorded = json!({
                "state": participant["state"],
                "closeReason": participant["closeReason"],
                "deliveryMode": participant["deliveryMode"],
                "groups": participant["groups"],
                "generation": participant["generation"],
                "can": participant["can"],
                "kind": participant["binding"]["kind"],
                "runId": participant["binding"]["runId"],
                "nodeId": participant["binding"]["nodeId"],
            });
            let expected = json!({
                "state": "closed",
                "closeReason": "step-completed",
                "deliveryMode": "tools",
                "groups": ["build-team"],
                "generation": 1,
                "can": ["discover", "send", "receive"],
                "kind": "step",
                "runId": state.run.id,
                "nodeId": "work",
            });
            assert_eq!(recorded, expected);
        });
    }

    #[test]
    fn does_nothing_with_the_flag_off() {
        let _off = only_features(&[]);
        local(async {
            let (engine, service, seen) = fixture();
            let state = engine.start_and_run("team", json!({})).await;
            assert_completed(&state);
            assert_eq!(seen.offered.take(), [""; 0]);
            let scope = peer_run_scope_id(&state.run.id);
            assert!(service.participants(&scope).await.unwrap().is_empty());
        });
    }
}

mod the_orchestrator_with_the_default_server_and_steering {
    use pretty_assertions::assert_eq;

    use super::*;

    /// What happened in the one session of a run.
    #[derive(Default)]
    struct Seen {
        engine: OnceCell<Weak<Orchestrator>>,
        offered: RefCell<Vec<String>>,
        is_live_steer: Cell<Option<bool>>,
        /// The step's own server answered this to `peers_list`, during the turn.
        listed: RefCell<Option<LocalMcpToolResult>>,
        /// What became of an operator's guidance, during the turn.
        guided: RefCell<Option<Result<LiveOutcome>>>,
        steered: RefCell<Vec<(String, SteerOptions)>>,
        audit: RefCell<Vec<LiveAuditEntry>>,
    }

    #[async_trait(?Send)]
    impl Steering for Seen {
        async fn steer(&self, text: &str, options: SteerOptions) -> Result<SteerResult> {
            self.steered.borrow_mut().push((text.to_owned(), options));
            Ok(SteerResult {
                outcome: SteerOutcome::Steered,
                reason: None,
            })
        }
    }

    impl Seen {
        /// The session's only turn.
        async fn turn(
            &self,
            session: Rc<FakeSession>,
            server: Option<Rc<dyn LocalMcpServer>>,
            options: PromptOptions,
        ) -> Result<TurnResult> {
            // The turn is under way: live delivery opens on the session's first update.
            session.updates.emit(&SessionUpdateEvent {
                session_id: "sess_1".to_owned(),
                raw: SessionUpdate::agent_message("working"),
                summary: AgentUpdateSummary {
                    text: Some("working".to_owned()),
                    ..AgentUpdateSummary::new("agent_message".to_owned())
                },
                media: Rc::default(),
                media_omitted: Rc::default(),
                at: 0,
            });
            if let Some(server) = server {
                let context = LocalMcpCallContext {
                    turn_id: Some("turn".to_owned()),
                    ..LocalMcpCallContext::default()
                };
                let listed = server.call("peers_list", json!({}), AbortSignal::never(), context);
                self.listed.replace(Some(listed.await?));
            }
            let engine = self.engine.get().and_then(Weak::upgrade).expect("an engine");
            let turn = options.turn.expect("a step's turn");
            let guided =
                engine.peer_operator_steer(guidance(&turn.run_id, &turn.step_run_id, "look at the tests first"));
            self.guided.replace(Some(guided.await));
            end_turn()
        }
    }

    struct Opens(Rc<Seen>);

    #[async_trait(?Send)]
    impl SessionFactory for Opens {
        async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
            let seen = self.0.clone();
            seen.offered.replace(offered(&options));
            seen.is_live_steer.set(Some(options.live_steer));
            let servers = options.local_mcp_servers.clone().unwrap_or_default();
            let peers = servers.into_iter().find(|server| server.name() == "orrery-peers");
            Ok(Rc::new_cyclic(|own: &Weak<FakeSession>| {
                let own = own.clone();
                let mut session = session(&options, 1);
                session.served_local_mcp_servers = Some(offered(&options));
                session.steering = Some(seen.clone());
                session.on_prompt = Some(Box::new(move |_, options| {
                    let (seen, session, peers) = (seen.clone(), own.upgrade(), peers.clone());
                    Box::pin(async move { seen.turn(session.expect("a session"), peers, options).await })
                }));
                session
            }))
        }
    }

    fn guidance(run_id: &str, step_run_id: &str, text: &str) -> OperatorSteer {
        OperatorSteer {
            run_id: run_id.to_owned(),
            step_run_id: step_run_id.to_owned(),
            principal_id: "op".to_owned(),
            text: text.to_owned(),
            signal: None,
        }
    }

    fn fixture(steer: &str) -> (Engine, Rc<Seen>) {
        let team = workflow(&format!(
            r#"
id: team
name: team
start: work
nodes:
  work:
    type: agent
    agent: local-a
    prompt: "Go."
    collaboration: {{ group: build-team, can: [discover, send, receive]{steer} }}
  done: {{ type: end }}
edges: [{{ from: work, to: done }}]
"#
        ));
        let seen: Rc<Seen> = Rc::default();
        let engine = Engine::with([team], |options| {
            options.agents = agents(json!([{ "id": "local-a", "command": "unused", "sessionMode": "per-run" }]));
            options.session_factory = Rc::new(Opens(seen.clone()));
        });
        joined(&engine);
        let audited = seen.clone();
        let audit = move |entry: &LiveAuditEntry| audited.audit.borrow_mut().push(entry.clone());
        engine.orchestrator.peer_live_audit.set(Some(Rc::new(audit)));
        assert!(seen.engine.set(Rc::downgrade(&engine.orchestrator)).is_ok());
        (engine, seen)
    }

    #[test]
    fn serves_the_steps_own_peers_asks_for_live_steer_and_steers_an_operators_guidance_into_the_turn() {
        let _on = only_features(FLAG);
        local(async {
            let (engine, seen) = fixture(", steer: true");
            assert_completed(&engine.start_and_run("team", json!({})).await);
            assert_eq!(seen.is_live_steer.take(), Some(true));
            assert_eq!(seen.offered.take(), ["orrery-peers"]);
            // The step's own server answered as its registered participant during the turn.
            let listed = seen.listed.take().unwrap();
            assert_ne!(listed.is_error, Some(true), "{:?}", listed.content);
            let steered = LiveOutcome::Steered {
                message_ids: Vec::new(),
                uncertain: None,
            };
            assert_eq!(seen.guided.take().unwrap().unwrap(), steered);
            {
                let steered = seen.steered.borrow();
                let [(text, options)] = steered.as_slice() else {
                    panic!("{steered:?}")
                };
                assert_eq!(text, "look at the tests first");
                assert_eq!((options.from, options.hold_for_next), (SteerFrom::Person, true));
                assert!(options.signal.is_none());
            }
            let audit = seen.audit.take();
            let [entry] = audit.as_slice() else { panic!("{audit:?}") };
            assert_eq!(entry.source, LiveSourceKind::Operator);
            assert_eq!(entry.principal_id.as_deref(), Some("op"));
            assert_eq!((entry.outcome, entry.bytes), ("steered", 23));
        });
    }

    #[test]
    fn gives_a_node_that_did_not_opt_in_no_live_delivery_and_no_live_steer() {
        let _on = only_features(FLAG);
        local(async {
            let (engine, seen) = fixture("");
            engine.start_and_run("team", json!({})).await;
            assert_eq!(seen.is_live_steer.take(), Some(false));
            let guided = seen.guided.take().unwrap().unwrap();
            assert!(
                matches!(
                    &guided,
                    LiveOutcome::Refused(LiveRefusal {
                        code: ErrorCode::NotSupported,
                        ..
                    })
                ),
                "{guided:?}"
            );
            assert!(seen.steered.borrow().is_empty());
        });
    }

    #[test]
    fn answers_run_state_for_a_step_it_does_not_drive_and_fails_an_artifact_reference_closed() {
        let _on = only_features(FLAG);
        local(async {
            let (engine, _) = fixture(", steer: true");
            let orchestrator = &engine.orchestrator;
            let refused = orchestrator
                .peer_operator_steer(guidance("run_X", "step_X", "hi"))
                .await;
            assert_eq!(*refused.unwrap_err().code(), ErrorCode::RunState);
            assert!(!orchestrator.peer_artifact_visible("art_1", None, Some("run_X")).await);
        });
    }

    #[test]
    fn does_nothing_with_the_flag_off() {
        let _off = only_features(&[]);
        local(async {
            let (engine, seen) = fixture(", steer: true");
            engine.start_and_run("team", json!({})).await;
            assert!(seen.offered.borrow().is_empty());
            assert_eq!(seen.is_live_steer.take(), Some(false));
            let guided = seen.guided.take().unwrap();
            assert_eq!(*guided.unwrap_err().code(), ErrorCode::RunState);
        });
    }
}

mod a_delegated_step_in_a_collaboration_group {
    use pretty_assertions::assert_eq;

    use super::*;

    struct Delegating {
        engine: Engine,
        service: JournalPeerService,
        /// What the session was offered, once it opened.
        offered: Rc<RefCell<Option<Vec<String>>>>,
        turns: Rc<RefCell<Vec<PromptOptions>>>,
    }

    fn fixture(group: &str) -> Delegating {
        let team = workflow(&format!(
            r#"
id: team
name: team
start: work
nodes:
  work:
    type: agent
    agent: to-remote
    prompt: "Go."
    collaboration: {{ group: {group}, can: [discover, send, receive] }}
  done: {{ type: end }}
edges: [{{ from: work, to: done }}]
"#
        ));
        let turns: Rc<RefCell<Vec<PromptOptions>>> = Rc::default();
        let opened: Rc<RefCell<Option<Vec<String>>>> = Rc::default();
        let (prompted, told) = (turns.clone(), opened.clone());
        let sessions = Sessions::new(move |options, n| {
            told.replace(Some(offered(options)));
            let prompted = prompted.clone();
            let mut session = session(options, n);
            session.on_prompt = Some(Box::new(move |_, options| {
                prompted.borrow_mut().push(options);
                Box::pin(async { end_turn() })
            }));
            Ok(session)
        });
        // Not from a configuration, which would need the remote that the profile names.
        let agents = AgentRegistry::new(system_clock());
        let here = LocalHost::new(orrery_model::LocalHost::new("local".to_owned()));
        agents.add_host(Rc::new(here)).unwrap();
        let delegate = json!({
            "id": "to-remote", "type": "orrery-daemon", "command": "", "workflow": "remote-task", "profile": "box",
        });
        agents.add_agent(AgentSpec::parse(&delegate).unwrap()).unwrap();
        let engine = Engine::with([team], |options| {
            options.agents = Rc::new(agents);
            options.session_factory = sessions;
        });
        Delegating {
            service: joined(&engine),
            engine,
            offered: opened,
            turns,
        }
    }

    async fn run(t: &Delegating) -> RunState {
        t.engine.start_and_run("team", json!({})).await
    }

    #[test]
    fn registers_no_participant_here_and_hands_its_session_the_group_to_bridge() {
        let _on = only_features(FLAG);
        local(async {
            let t = fixture("build-team");
            let state = run(&t).await;
            assert_completed(&state);
            // No `orrery-peers` server: the remote daemon's own step is the participant.
            assert_eq!(t.offered.take(), Some(vec![]));
            let scope_id = peer_run_scope_id(&state.run.id);
            let turns = t.turns.take();
            let collaboration = turns[0].turn.as_ref().and_then(|turn| turn.collaboration.clone());
            let bridged = TurnCollaboration {
                scope: TurnCollaborationScope {
                    scope_id: scope_id.clone(),
                    root_run_id: state.run.id,
                },
                group: "build-team".to_owned(),
                owner_principal_id: "unattributed".to_owned(),
                limits: TurnCollaborationLimits {
                    max_batch_messages: PeerLimits::DEFAULTS.max_batch_messages,
                    max_batch_bytes: PeerLimits::DEFAULTS.max_batch_bytes,
                },
            };
            assert_eq!(collaboration, Some(bridged));
            assert_eq!(t.service.participants(&scope_id).await.unwrap(), []);
        });
    }

    #[test]
    fn fails_a_delegated_step_that_names_more_than_one_group_one_bridge_carries_one_group() {
        let _on = only_features(FLAG);
        local(async {
            let t = fixture("[build-team, review]");
            let state = run(&t).await;
            assert_eq!(state.run.status, RunStatus::Failed);
            assert!(stringify(&state).contains("PEER_UNSUPPORTED"));
            assert!(t.turns.borrow().is_empty());
        });
    }
}
