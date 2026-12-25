//! From packages/agents/test/agent-health.test.ts, and the registry's part of hosts.test.ts.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::FakeClock;
use orrery_js::json::{parse, stringify};
use pretty_assertions::assert_eq;

use super::*;
use crate::agents::{AgentProcessHandle, ExecOptions, ExecResult, HostFileSystem, SpawnAgentOptions};

fn transport_failure() -> OrreryError {
    OrreryError::new(ErrorCode::AgentTransport, "initialize timed out after 30000ms")
}

fn tracker() -> (FakeClock, AgentHealthTracker) {
    let clock = FakeClock::new();
    let tracker = AgentHealthTracker::new(Rc::new(clock.clone()));
    (clock, tracker)
}

fn json_of<T: Serialize>(value: &T) -> String {
    stringify(value)
}

struct NoHost(HostSpec);

#[async_trait(?Send)]
impl AgentHost for NoHost {
    fn id(&self) -> &str {
        &self.0.id
    }
    fn spec(&self) -> &HostSpec {
        &self.0
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        unreachable!()
    }
    async fn spawn_agent(&self, _: &AgentSpec, _: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        unreachable!()
    }
    async fn exec(&self, _: &str, _: ExecOptions) -> Result<ExecResult> {
        unreachable!()
    }
    fn join_path(&self, _: &[&str]) -> String {
        unreachable!()
    }
}

fn local() -> Rc<dyn AgentHost> {
    Rc::new(NoHost(HostSpec {
        id: "local".to_owned(),
        r#type: "local".to_owned(),
        ..HostSpec::default()
    }))
}

fn agent(id: &str, roles: &[&str]) -> AgentSpec {
    AgentSpec {
        id: id.to_owned(),
        command: "x".to_owned(),
        host_id: "local".to_owned(),
        roles: roles.iter().map(|role| (*role).to_owned()).collect(),
        ..AgentSpec::default()
    }
}

fn ids(health: &[AgentHealth]) -> Vec<&str> {
    health.iter().map(|h| h.agent_id.as_str()).collect()
}

#[test]
fn reports_an_agent_it_has_never_contacted_as_unknown_not_as_a_default() {
    let (_, tracker) = tracker();
    assert_eq!(
        json_of(&tracker.get("builder")),
        r#"{"agentId":"builder","state":"unknown","consecutiveFailures":0}"#
    );
    assert_eq!(tracker.list(), []);
}

#[test]
fn records_a_clean_handshake_as_ok_with_its_last_contact_and_round_trip() {
    let (clock, tracker) = tracker();
    let handshake = tracker.begin("builder");
    clock.advance(420);
    let at = clock.iso_now();
    assert_eq!(
        handshake.ok(),
        AgentHealth {
            state: AgentHealthState::Ok,
            last_contact: Some(at.clone()),
            // A handshake is also a sign of life, so both timestamps move. Only `touch` moves one
            // of them on its own (#227).
            last_seen_at: Some(at),
            round_trip_ms: Some(420),
            ..AgentHealth::unknown("builder")
        }
    );
    assert_eq!(tracker.get("builder").state, AgentHealthState::Ok);
    assert_eq!(ids(&tracker.list()), ["builder"]);
}

#[test]
fn moves_last_seen_at_on_a_touch_and_leaves_the_handshake_alone() {
    let (clock, tracker) = tracker();
    let handshake = tracker.begin("builder").ok();
    clock.advance(60_000);
    tracker.touch("builder");
    let health = tracker.get("builder");
    assert_eq!(health.last_contact, handshake.last_contact);
    assert_eq!(health.last_seen_at, Some(clock.iso_now()));
    assert_eq!(health.state, AgentHealthState::Ok);
    assert_eq!(health.round_trip_ms, handshake.round_trip_ms);
}

#[test]
fn does_not_invent_an_agent_from_a_touch_for_one_nothing_has_ever_contacted() {
    let (_, tracker) = tracker();
    tracker.touch("ghost");
    assert_eq!(tracker.list(), []);
}

#[test]
fn tells_a_listener_about_a_handshake_and_a_failure_and_not_about_a_touch() {
    let (_, tracker) = tracker();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let listening = tracker.on_change({
        let seen = seen.clone();
        move |health| seen.borrow_mut().push(health.state)
    });
    tracker.record_handshake("builder", 12);
    tracker.touch("builder");
    tracker.record_failure("builder", &transport_failure());
    assert_eq!(*seen.borrow(), [AgentHealthState::Ok, AgentHealthState::Down]);
    listening.end();
    tracker.record_handshake("builder", 12);
    assert_eq!(seen.borrow().len(), 2);
}

#[test]
fn records_a_failed_spawn_as_down_with_why() {
    let (clock, tracker) = tracker();
    let health = tracker.begin("builder").failed(&transport_failure());
    assert_eq!(health.state, AgentHealthState::Down);
    assert_eq!(health.consecutive_failures, 1);
    assert_eq!(
        health.last_error,
        Some(AgentHealthError {
            code: "AGENT_TRANSPORT".to_owned(),
            message: "initialize timed out after 30000ms".to_owned()
        })
    );
    assert_eq!(health.last_contact, Some(clock.iso_now()));
    // Nothing has ever answered, so there is no round trip to report.
    assert_eq!(health.round_trip_ms, None);
}

#[test]
fn counts_consecutive_failures_and_anything_thrown_not_only_orrery_errors() {
    let (_, tracker) = tracker();
    tracker.record_failure("builder", &transport_failure());
    let second = tracker.record_failure("builder", &OrreryError::plain("spawn ENOENT"));
    assert_eq!(second.consecutive_failures, 2);
    assert_eq!(
        second.last_error,
        Some(AgentHealthError {
            code: "INTERNAL".to_owned(),
            message: "spawn ENOENT".to_owned()
        })
    );
}

#[test]
fn calls_a_handshake_that_succeeded_only_after_a_retry_degraded_and_the_next_clean_one_ok() {
    let (clock, tracker) = tracker();
    tracker.begin("builder").failed(&transport_failure());
    let retried = tracker.begin("builder");
    clock.advance(900);
    // Degraded is *only* this: a handshake that needed a second go. There is no latency rule, so a
    // slow-but-first-time handshake stays ok however long it took.
    let after_retry = retried.ok();
    assert_eq!(after_retry.state, AgentHealthState::Degraded);
    assert_eq!(after_retry.round_trip_ms, Some(900));
    assert_eq!(after_retry.consecutive_failures, 0);
    assert_eq!(after_retry.last_error, None);

    let slow_but_clean = tracker.begin("builder");
    clock.advance(60_000);
    let health = slow_but_clean.ok();
    assert_eq!(health.state, AgentHealthState::Ok);
    assert_eq!(health.round_trip_ms, Some(60_000));
}

#[test]
fn keeps_the_last_good_round_trip_through_a_failure() {
    let (clock, tracker) = tracker();
    let first = tracker.begin("builder");
    clock.advance(120);
    first.ok();
    let down = tracker.begin("builder").failed(&transport_failure());
    assert_eq!(down.state, AgentHealthState::Down);
    assert_eq!(down.round_trip_ms, Some(120));
    assert_eq!(down.consecutive_failures, 1);
}

#[test]
fn forgets_everything_on_reset_the_way_a_restarted_daemon_does() {
    let (_, tracker) = tracker();
    tracker.record_handshake("builder", 10);
    tracker.record_failure("reviewer", &transport_failure());
    tracker.reset();
    assert_eq!(tracker.list(), []);
    assert_eq!(tracker.get("builder"), AgentHealth::unknown("builder"));
    assert_eq!(tracker.get("reviewer").state, AgentHealthState::Unknown);
    // The next handshake is the first one this process has seen, so it is ok, not degraded.
    assert_eq!(tracker.record_handshake("reviewer", 5).state, AgentHealthState::Ok);
}

fn registry() -> AgentRegistry {
    let registry = AgentRegistry::new(Rc::new(FakeClock::new()));
    registry.add_host(local()).unwrap();
    registry.add_agent(agent("builder", &[])).unwrap();
    registry.add_agent(agent("remote", &[])).unwrap();
    registry
}

#[test]
fn lists_every_configured_agent_contacted_or_not_in_configuration_order() {
    let agents = registry();
    let contacted = agents.health.record_handshake("builder", 35);
    assert_eq!(agents.list_health(), [contacted, AgentHealth::unknown("remote")]);
}

#[test]
fn does_not_invent_an_agent_from_a_recording_for_one_it_does_not_have() {
    let agents = registry();
    agents.health.record_failure("ghost", &transport_failure());
    assert_eq!(ids(&agents.list_health()), ["builder", "remote"]);
    assert_eq!(agents.health.get("ghost").state, AgentHealthState::Down);
}

fn window(name: &str, used_percent: f64, resets_at: Option<&str>) -> AgentUsageWindow {
    AgentUsageWindow {
        name: name.to_owned(),
        used_percent,
        window_duration_mins: Some(300.0),
        resets_at: resets_at.map(str::to_owned),
    }
}

fn limits(windows: Vec<AgentUsageWindow>) -> AgentUsageLimits {
    AgentUsageLimits {
        observed_at: "2026-12-03T10:00:00.000Z".to_owned(),
        plan: None,
        windows,
    }
}

#[test]
fn keeps_the_limits_a_session_reports_across_handshakes_and_forgets_them_on_none() {
    let (_, tracker) = tracker();
    let forty = limits(vec![window("5-hour window", 40.0, Some("2026-12-03T12:00:00.000Z"))]);
    let heard = Rc::new(RefCell::new(Vec::new()));
    tracker
        .on_change({
            let heard = heard.clone();
            move |health| heard.borrow_mut().push(health.usage_limits.clone())
        })
        .detach();
    tracker.record_usage_limits("codex", Some(forty.clone()));
    assert_eq!(tracker.get("codex").state, AgentHealthState::Unknown);
    assert_eq!(tracker.get("codex").usage_limits, Some(forty.clone()));
    tracker.record_handshake("codex", 10);
    tracker.record_failure("codex", &OrreryError::plain("down"));
    assert_eq!(tracker.get("codex").usage_limits, Some(forty.clone()));
    tracker.record_usage_limits("codex", None);
    assert!(!json_of(&tracker.get("codex")).contains("usageLimits"));
    let forty = Some(forty);
    assert_eq!(*heard.borrow(), [forty.clone(), forty.clone(), forty, None]);
}

#[test]
fn names_the_windows_below_a_share_left_lowest_first_and_never_one_that_has_reset() {
    let now = date::parse("2026-12-03T11:00:00.000Z").unwrap();
    let four = limits(vec![
        window("a", 85.0, None),
        window("b", 95.0, Some("2026-12-03T12:00:00.000Z")),
        window("c", 99.0, Some("2026-12-03T10:30:00.000Z")),
        window("d", 80.0, None),
    ]);
    let names: Vec<_> = usage_windows_below(Some(&four), 20.0, now)
        .into_iter()
        .map(|window| window.name)
        .collect();
    assert_eq!(names, ["b", "a"]);
    assert_eq!(usage_windows_below(None, 20.0, now), []);
    let half = limits(vec![window("5-hour window", 50.0, Some("2026-12-03T12:00:00.000Z"))]);
    assert_eq!(usage_windows_below(Some(&half), 20.0, now), []);
}

fn by_role(role: &str) -> AgentSelector {
    AgentSelector::Role { role: role.to_owned() }
}

fn with_roles() -> Rc<AgentRegistry> {
    let registry = AgentRegistry::default();
    registry.add_host(local()).unwrap();
    registry.add_agent(agent("a", &["builder"])).unwrap();
    registry.add_agent(agent("b", &["builder", "reviewer"])).unwrap();
    registry.map_role("reviewer".to_owned(), "a".to_owned()).unwrap();
    Rc::new(registry)
}

fn resolved(registry: &AgentRegistry, selector: &AgentSelector) -> String {
    registry
        .resolve(selector)
        .unwrap_or_else(|e| panic!("{e}"))
        .agent
        .id
        .clone()
}

#[test]
fn resolves_agents_by_id_and_role() {
    let registry = with_roles();
    assert_eq!(resolved(&registry, &AgentSelector::Name("b".to_owned())), "b");
    assert_eq!(resolved(&registry, &AgentSelector::Id { id: "b".to_owned() }), "b");
    assert_eq!(resolved(&registry, &by_role("builder")), "a");
    assert_eq!(resolved(&registry, &by_role("reviewer")), "a");
    assert!(!registry.can_resolve(&by_role("nope")));
    let error = registry.resolve(&by_role("nope")).err().unwrap();
    assert_eq!(error.message(), "no agent fills role 'nope'");
    assert_eq!(json_of(&error.details()), r#"{"role":"nope","known":["a","b"]}"#);
    let error = registry.resolve(&AgentSelector::Name("c".to_owned())).err().unwrap();
    assert_eq!(error.message(), "agent 'c' not configured");
}

#[test]
fn a_run_scoped_view_maps_roles_its_own_way_and_cannot_be_changed() {
    let registry = with_roles();
    let overrides: RunOverrides =
        orrery_js::json::from_value(parse(r#"{"roles":{"reviewer":"b"},"model":{"c":"x"}}"#).unwrap()).unwrap();
    let view = registry.with_overrides(Some(&overrides));
    assert_eq!(resolved(&view, &by_role("reviewer")), "b");
    assert_eq!(resolved(&registry, &by_role("reviewer")), "a");
    assert_eq!(json_of(&view.list_roles()), r#"{"reviewer":"b"}"#);
    let error = view.map_role("x".to_owned(), "a".to_owned()).err().unwrap();
    assert!(error.is(ErrorCode::NotSupported));
    assert_eq!(error.message(), "cannot map a role on a run-scoped agent registry view");
    // An agent added later is seen through the view, whose agents are the registry's.
    registry.add_agent(agent("late", &[])).unwrap();
    assert_eq!(resolved(&view, &AgentSelector::Name("late".to_owned())), "late");
    let error = registry.validate_overrides(&overrides).unwrap_err();
    assert_eq!(error.message(), "agent 'c' not configured");
    assert!(Rc::ptr_eq(
        &registry,
        &registry.with_overrides(Some(&RunOverrides::default()))
    ));
}
