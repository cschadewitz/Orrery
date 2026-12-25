//! Agent health comes from the sessions runs already open: there is no poller. Every session the
//! interpreter opens is a completed ACP handshake, every one that fails a failed one, and the node's
//! retry budget is what turns a failure followed by a success into `degraded`. From
//! packages/engine/test/agent-health.e2e.test.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, FakeClock, Json, OrreryError, Result, json};
use orrery_contracts::agents::{AgentRegistry, AgentSession, OpenSessionOptions};
use orrery_core::config::parse_orrery_config;
use orrery_hosts::LocalHost;
use orrery_js::json::to_value;
use orrery_model::RunStatus;
use orrery_run::orchestrator::{SessionFactory, SessionOrigin, session_cancelled_before_open};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::sessions::{Sessions, assert_completed, session};
use crate::support::{Engine, workflow};

const HANDSHAKE_MS: i64 = 250;

struct Lab {
    engine: Engine,
    agents: Rc<AgentRegistry>,
    clock: FakeClock,
}

/// The agent `fake`. Its registry runs on the interpreter's clock, so last contact and round trip are
/// the interpreter's times, not the wall clock's. `sessions` makes the factory out of that clock.
fn make(max_attempts: usize, sessions: impl FnOnce(FakeClock) -> Rc<dyn SessionFactory>) -> Lab {
    let source = format!(
        r#"
id: health
name: health
start: s
nodes:
  s: {{ type: start }}
  work: {{ type: agent, agent: fake, prompt: "do it", maxAttempts: {max_attempts} }}
  e: {{ type: end }}
edges: [{{ from: s, to: work }}, {{ from: work, to: e }}]
"#
    );
    let clock = FakeClock::new();
    let shared: Rc<dyn Clock> = Rc::new(clock.clone());
    let agents = Rc::new(AgentRegistry::new(shared.clone()));
    let here = LocalHost::new(orrery_model::LocalHost::new("local".to_owned()));
    agents.add_host(Rc::new(here)).unwrap();
    let config = json!({ "agents": [{ "id": "fake", "command": "x", "hostId": "local" }] });
    for agent in parse_orrery_config(&config).unwrap().agents {
        agents.add_agent(agent).unwrap();
    }
    let engine = Engine::with([workflow(&source)], |options| {
        options.agents = agents.clone();
        options.clock = Some(shared);
        options.session_factory = sessions(clock.clone());
    });
    Lab { engine, agents, clock }
}

/// Every handshake takes `HANDSHAKE_MS`, and the first `failures` of them fail, as with an agent that is
/// slow to come up.
fn slow_to_start(failures: usize) -> impl FnOnce(FakeClock) -> Rc<dyn SessionFactory> {
    move |clock| {
        Sessions::new(move |options, n| {
            clock.advance(HANDSHAKE_MS);
            if n <= failures {
                return Err(
                    OrreryError::new(ErrorCode::AgentTransport, "initialize timed out after 30000ms")
                        .with_details(json!({ "stderr": "" })),
                );
            }
            Ok(session(options, n))
        })
    }
}

impl Lab {
    async fn run(&self) -> orrery_model::RunState {
        self.engine.start_and_run("health", json!({})).await
    }

    fn health(&self) -> Json {
        to_value(&self.agents.health.get("fake"))
    }

    fn list(&self) -> Json {
        to_value(&self.agents.list_health())
    }
}

fn unknown() -> Json {
    json!([{ "agentId": "fake", "state": "unknown", "consecutiveFailures": 0 }])
}

#[test]
fn an_agent_that_nothing_has_contacted_is_unknown() {
    assert_eq!(make(1, slow_to_start(0)).list(), unknown());
}

#[test]
fn a_session_the_interpreter_opened_is_ok_with_last_contact_and_round_trip() {
    local(async {
        let lab = make(1, slow_to_start(0));
        assert_completed(&lab.run().await);
        assert_eq!(
            lab.list(),
            json!([{
                "agentId": "fake",
                "state": "ok",
                "lastContact": lab.clock.iso_now(),
                "lastSeenAt": lab.clock.iso_now(),
                "roundTripMs": HANDSHAKE_MS,
                "consecutiveFailures": 0,
            }])
        );
        // Health is in this process only and nothing in the store holds it: a restart is a reset.
        assert_eq!(make(1, slow_to_start(0)).list(), unknown());
    });
}

#[test]
fn a_handshake_that_succeeds_only_on_the_retry_is_degraded() {
    local(async {
        let lab = make(2, slow_to_start(1));
        assert_completed(&lab.run().await);
        let health = lab.health();
        assert_includes(
            &health,
            json!({ "state": "degraded", "roundTripMs": HANDSHAKE_MS, "consecutiveFailures": 0 }),
        );
        assert_eq!(health.get("lastError"), None);
    });
}

#[test]
fn a_handshake_that_never_came_up_is_down_with_why_and_later_successes_bring_it_back() {
    local(async {
        let lab = make(1, slow_to_start(1));
        assert_eq!(lab.run().await.run.status, RunStatus::Failed);
        let health = lab.health();
        assert_includes(
            &health,
            json!({ "state": "down", "consecutiveFailures": 1, "lastError": { "code": "AGENT_TRANSPORT" } }),
        );
        // It has never answered, so there is no round trip to claim.
        assert_eq!(health.get("roundTripMs"), None);

        // The handshake of a second run works, but only after a failure.
        assert_completed(&lab.run().await);
        assert_eq!(lab.health()["state"], "degraded");

        // Nothing went wrong before the third.
        assert_completed(&lab.run().await);
        assert_includes(&lab.health(), json!({ "state": "ok", "consecutiveFailures": 0 }));
    });
}

struct Refusing(OrreryError);

#[async_trait(?Send)]
impl SessionFactory for Refusing {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(self.0.clone())
    }
}

#[test]
fn a_run_cancelled_before_its_agent_was_opened_is_not_a_failed_handshake() {
    local(async {
        let quiet = session_cancelled_before_open("cancelled while the judge was prepared");
        let lab = make(1, |_| Rc::new(Refusing(quiet)));
        assert_ne!(lab.run().await.run.status, RunStatus::Completed);
        assert_includes(&lab.health(), json!({ "state": "unknown", "consecutiveFailures": 0 }));

        // The same code without the marker is a real failed open, and counts (#701).
        let loud = OrreryError::new(ErrorCode::Cancelled, "cancelled mid-handshake");
        let lab = make(1, |_| Rc::new(Refusing(loud)));
        lab.run().await;
        assert_includes(&lab.health(), json!({ "state": "down", "consecutiveFailures": 1 }));
    });
}
