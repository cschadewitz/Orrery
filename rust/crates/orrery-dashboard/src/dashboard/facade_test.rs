//! packages/daemon/test/dashboard-facade-2004.test.ts: the dashboard's read facade over a scripted
//! source. What the facade itself decides: each part's grant before its read, a fixed word for a read
//! that fails, the fields it keeps of a read, the host snapshot it holds per credential, and the
//! revision.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use orrery_auth::errors::{auth_forbidden, auth_invalid};
use orrery_auth::principal::{Grant, Permission, PresetName, Principal, PrincipalKind, ResourceScope, RunScope};
use orrery_base::{Json, OrreryError, json};
use orrery_js::json::{stringify, to_value};
use orrery_protocol::host_resources::HOST_RESOURCE_LIMITS;
use orrery_protocol::{
    DASHBOARD_OVERVIEW_METHOD, DASHBOARD_SESSION_METHOD, DISPLAY_STATUSES, OPERATOR_HOST_RESOURCES_RESULT_SCHEMA,
    PROJECTION_MAX_PAGE_SIZE, PROTOCOL_VERSION, ProtocolFault, ProtocolOnlyErrorCode,
};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::facade::DASHBOARD_FACADE_READS;
use super::facade_testing::{Boot, Facade, INSTANCE, WORKSPACE, fits, is_unchanged, narrowed, ok, state, unavailable};
use super::watch_testing::{owner, owner_permissions, owner_scope, scoped, who};
use crate::host_resource_fixtures::{host_resource_fixture, workstream_summary_fixture};

const CANARY: &str = "SYNTHETIC-CANARY-FACADE-q7Lm2Xc9Vb4Nz1Kp";
const REFRESH: i64 = HOST_RESOURCE_LIMITS.refresh_ms;
const EXPIRY: i64 = HOST_RESOURCE_LIMITS.expires_after_ms;

fn viewer() -> Principal {
    who(
        "viewer",
        &PresetName::Viewer.permissions().into_iter().collect::<Vec<_>>(),
    )
}
fn client_scope() -> ResourceScope {
    PresetName::Client.scope()
}

/// What the daemon behind the caller's reads holds.
struct Daemon {
    counts: RefCell<Json>,
    waiting: Cell<i64>,
    agents: RefCell<Vec<&'static str>>,
    slots: RefCell<Json>,
    sequence: Cell<i64>,
    workstreams: Cell<bool>,
    /// Applied to the next host sample, to give its metrics observations of different ages.
    sample: Cell<fn(&mut Json)>,
}

struct Overview {
    facade: Facade,
    daemon: Rc<Daemon>,
}

impl std::ops::Deref for Overview {
    type Target = Facade;
    fn deref(&self) -> &Facade {
        &self.facade
    }
}

fn facade() -> Overview {
    facade_as(owner())
}

fn facade_as(principal: Principal) -> Overview {
    let daemon = Rc::new(Daemon {
        counts: RefCell::new(json!({
            "running": 3, "waiting": 2, "succeeded": 21, "failed": 4, "cancelled": 1, "blocked": 1, "held": 0,
            "stale": 1,
        })),
        waiting: Cell::new(2),
        agents: RefCell::new(vec!["ok", "ok", "down", "unknown"]),
        slots: RefCell::new(json!({ "inUse": 3, "queued": 1, "maxAgentSessions": 4 })),
        sequence: Cell::new(0),
        workstreams: Cell::new(false),
        sample: Cell::new(|_| {}),
    });
    let held = daemon.clone();
    let boot = Boot {
        principal,
        ..Boot::default()
    };
    let facade = Facade::new(boot, move |method, params| Ok(held.answer(method, params)));
    Overview { facade, daemon }
}

impl Daemon {
    fn answer(&self, method: &str, params: &Json) -> Json {
        match method {
            "hello" => {
                let mut hello = json!({
                    "protocol": PROTOCOL_VERSION,
                    "orreryVersion": "0.0.0-test",
                    "storeDir": format!("/srv/{CANARY}"),
                    "methods": ["hello", CANARY],
                });
                if !self.slots.borrow().is_null() {
                    hello["sessionSlots"] = self.slots.borrow().clone();
                }
                hello
            }
            "runs.list" => json!({
                "total": self.counts.borrow()[params["status"][0].as_str().unwrap()],
                "runs": [{ "id": "run-1", "name": CANARY, "vars": { "token": CANARY } }],
                "asOf": "2026-10-04T12:00:00.000Z",
            }),
            "inputs.list" => json!({
                "waiting": self.waiting.get(),
                "inputs": [{ "id": "input-1", "question": CANARY, "options": [{ "id": CANARY, "label": CANARY }] }],
            }),
            "agents.list" => {
                let agent = |(index, health): (usize, &&str)| {
                    json!({
                        "id": format!("agent-{index}"),
                        "state": health,
                        "command": format!("/opt/{CANARY}/agent"),
                        "lastError": { "code": "X", "message": CANARY },
                    })
                };
                let agents: Json = self.agents.borrow().iter().enumerate().map(agent).collect();
                json!({ "agents": agents, "claims": [{ "workItemId": CANARY }] })
            }
            "operator.hostResources" => {
                let mut sample = to_value(&host_resource_fixture("healthy"));
                self.sample.get()(&mut sample);
                self.sequence.set(self.sequence.get() + 1);
                sample["daemonInstanceId"] = INSTANCE.into();
                sample["sequence"] = self.sequence.get().into();
                sample["workstreams"] = if self.workstreams.get() {
                    to_value(&workstream_summary_fixture("healthy"))
                } else {
                    json!({ "status": "unavailable", "source": "runtime-ownership", "reason": "scope-unverified" })
                };
                sample
            }
            other => panic!("{other} was read"),
        }
    }
}

impl Overview {
    async fn full(&self) -> Json {
        self.packet(DASHBOARD_OVERVIEW_METHOD, json!({})).await
    }
    async fn since(&self, revision: &Json) -> Json {
        let packet = self.call(DASHBOARD_OVERVIEW_METHOD, json!({ "since": revision })).await;
        let packet = packet.unwrap();
        fits(DASHBOARD_OVERVIEW_METHOD, &packet);
        packet
    }
    async fn session(&self) -> Json {
        self.packet(DASHBOARD_SESSION_METHOD, json!({})).await
    }
    fn count(&self, status: &str, by: i64) {
        let mut counts = self.daemon.counts.borrow_mut();
        counts[status] = (counts[status].as_i64().unwrap() + by).into();
    }
}

fn retry_later() -> OrreryError {
    OrreryError::new("NOT_SUPPORTED", "Resource observation is unavailable; retry later")
}

// ---------------------------------------------------------------- the overview over the caller's own reads

#[test]
fn answers_one_packet_that_fits_the_contract_with_nothing_of_a_read_but_its_counts() {
    local(async {
        let f = facade();
        let packet = f.full().await;
        assert_eq!(
            packet["context"],
            json!({ "workspaceId": WORKSPACE, "instanceId": INSTANCE, "principalId": "owner" })
        );
        assert_eq!(packet["asOf"], "2026-10-04T12:00:05.000Z");
        let data = &packet["data"];
        assert_eq!(
            data["daemon"],
            json!({
                "release": "0.0.0-test",
                "protocol": PROTOCOL_VERSION,
                "startedAt": "2026-10-04T09:00:00.000Z",
                "readOnly": false,
                "draining": false,
            })
        );
        let counts = f.daemon.counts.borrow().clone();
        assert_eq!(*ok(&data["runs"]), json!({ "counts": counts, "total": 33 }));
        assert_eq!(*ok(&data["attention"]), json!({ "waiting": 2 }));
        assert_eq!(*ok(&data["sessions"]), json!({ "inUse": 3, "cap": 4, "queued": 1 }));
        assert_eq!(
            *ok(&data["agents"]),
            json!({ "health": { "unknown": 1, "ok": 2, "degraded": 0, "down": 1 }, "total": 4 })
        );
        ok(&data["host"]);
        assert!(!stringify(&packet).contains(CANARY));
        assert!(!stringify(&f.session().await).contains(CANARY));
    });
}

#[test]
fn asks_runs_list_once_per_status_for_its_total_and_makes_no_read_outside_the_allowlist() {
    local(async {
        let f = facade();
        f.full().await;
        let asked: Vec<Json> = DISPLAY_STATUSES
            .iter()
            .map(|status| json!({ "status": [status], "limit": 1 }))
            .collect();
        assert_eq!(f.script.asked("runs.list"), asked);
        for (name, _) in f.script.calls.borrow().iter() {
            assert!(DASHBOARD_FACADE_READS.contains(&name.as_str()), "{name}");
        }
        assert_eq!(f.script.made("inputs.list"), 1);
        assert_eq!(f.script.made("agents.list"), 1);
    });
}

#[test]
fn leaves_out_a_cap_that_is_not_configured_rather_than_sending_zero() {
    local(async {
        let f = facade();
        *f.daemon.slots.borrow_mut() = json!({ "inUse": 0, "queued": 0 });
        let packet = f.full().await;
        assert_eq!(*ok(&packet["data"]["sessions"]), json!({ "inUse": 0, "queued": 0 }));
    });
}

/// What a caller is shown of the parts, in the order runs, attention, sessions, agents, host.
async fn shows(principal: Principal, expected: [&str; 5]) {
    const PARTS: [&str; 5] = ["runs", "attention", "sessions", "agents", "host"];
    let reads = [
        "runs.list",
        "inputs.list",
        "hello",
        "agents.list",
        "operator.hostResources",
    ];
    let f = facade_as(principal);
    let packet = f.full().await;
    assert_eq!(
        PARTS.map(|part| packet["data"][part]["state"].as_str().unwrap()),
        expected
    );
    let sections = &f.session().await["data"]["sections"];
    assert_eq!(PARTS.map(|part| sections[part].as_str().unwrap()), expected);
    // A part the caller lacks is never read, so no denial is written for it.
    for (read, state) in reads.iter().zip(expected) {
        if state == "forbidden" {
            assert_eq!(f.script.made(read), 0, "{read}");
        }
    }
}

#[test]
fn gives_a_caller_forbidden_for_the_parts_it_lacks_and_the_others_as_they_are() {
    local(async {
        let (ok, no) = ("ok", "forbidden");
        shows(viewer(), [ok, ok, ok, ok, no]).await;
        let client: Vec<Permission> = PresetName::Client.permissions().into_iter().collect();
        shows(scoped("client", &client, client_scope()), [ok, ok, ok, no, ok]).await;
        // `agents.read` is workspace-wide: a restricted scope never holds it, whatever its record
        // says.
        let gated = ResourceScope {
            workflows: Grant::Only(vec!["gated".to_owned()]),
            runs: RunScope::Owned,
            ..owner_scope()
        };
        let on_file = [Permission::RunsRead, Permission::AgentsRead];
        shows(scoped("scoped", &on_file, gated), [ok, ok, ok, no, no]).await;
        let probe = scoped("probe", &[Permission::HostTelemetryRead], client_scope());
        shows(probe, [no, no, ok, no, ok]).await;
        shows(who("nobody", &[Permission::SecretsUse]), [no, no, ok, no, no]).await;
    });
}

#[test]
fn answers_unavailable_never_zeros_for_a_part_nothing_on_the_daemon_supplies() {
    local(async {
        let f = facade();
        f.script.answers(&["hello"]);
        *f.daemon.slots.borrow_mut() = Json::Null;
        let packet = f.full().await;
        let sections = f.session().await["data"]["sections"].clone();
        for part in ["runs", "attention", "sessions", "agents", "host"] {
            assert_eq!(packet["data"][part], unavailable("no-source"), "{part}");
            assert_eq!(sections[part], "unavailable", "{part}");
        }
        assert_eq!(f.script.calls.borrow().len(), 2);
        assert_eq!(f.script.made("hello"), 2);
    });
}

#[test]
fn turns_a_failed_read_into_a_fixed_word_and_keeps_the_other_parts() {
    local(async {
        let f = facade();
        let changed = format!("run visibility changed {CANARY}");
        f.script.fail("runs.list", OrreryError::new("RUN_STATE", changed));
        f.script
            .fail("inputs.list", OrreryError::plain(format!("ENOENT: {CANARY}")));
        f.script.fail("agents.list", auth_forbidden());
        let invalid = ProtocolFault::new(ProtocolOnlyErrorCode::ProtocolMessage, format!("Invalid {CANARY}"));
        f.script.fail("operator.hostResources", invalid.into());
        let packet = f.full().await;
        let data = &packet["data"];
        assert_eq!(data["runs"], unavailable("busy"));
        assert_eq!(data["attention"], unavailable("failed"));
        assert_eq!(data["agents"], state("forbidden"));
        assert_eq!(data["host"], unavailable("failed"));
        ok(&data["sessions"]);
        assert!(!stringify(&packet).contains(CANARY));
    });
}

#[test]
fn fails_the_whole_call_when_the_credential_stopped_being_one() {
    local(async {
        let f = facade();
        f.script.fail("inputs.list", auth_invalid());
        assert_eq!(f.refused(DASHBOARD_OVERVIEW_METHOD, json!({})).await, "AUTH_INVALID");
        let local = facade_as(Principal {
            kind: PrincipalKind::Local,
            credential_id: None,
            ..owner()
        });
        for method in [DASHBOARD_OVERVIEW_METHOD, DASHBOARD_SESSION_METHOD] {
            assert_eq!(local.refused(method, json!({})).await, "AUTH_REQUIRED");
        }
    });
}

#[test]
fn fails_closed_when_the_callers_authority_changes_while_the_packet_is_built() {
    local(async {
        let f = facade();
        let viewing: Vec<Permission> = viewer().permissions.iter().copied().collect();
        *f.script.during.borrow_mut() = Some(Box::new(move |script| script.becomes(narrowed(owner(), &viewing))));
        assert_eq!(f.refused(DASHBOARD_OVERVIEW_METHOD, json!({})).await, "AUTH_FORBIDDEN");
        // The narrowed credential then gets its own packet.
        assert_eq!(f.full().await["data"]["host"], state("forbidden"));
        *f.script.during.borrow_mut() = Some(Box::new(|script| script.becomes(owner())));
        assert_eq!(f.refused(DASHBOARD_SESSION_METHOD, json!({})).await, "AUTH_FORBIDDEN");
    });
}

// ---------------------------------------------------------------- since and the revision

#[test]
fn answers_unchanged_at_the_current_revision_and_the_packet_otherwise() {
    local(async {
        let f = facade_as(viewer());
        let first = f.full().await;
        let again = f.since(&first["revision"]).await;
        assert!(is_unchanged(&again));
        assert_eq!(again["kind"], "overview");
        assert_eq!(again["context"], first["context"]);
        assert_eq!(again["revision"], first["revision"]);
        assert!(!is_unchanged(&f.since(&"not-a-revision".into()).await));
        // The clock alone moves nothing.
        f.script.pass(60_000);
        assert!(is_unchanged(&f.since(&first["revision"]).await));
    });
}

#[test]
fn moves_when_a_counted_value_a_health_state_or_the_daemons_state_changes() {
    local(async {
        let f = facade_as(viewer());
        let mut seen = HashSet::from([f.full().await["revision"].clone()]);
        let mut moved = async |what: &str| {
            // Read again under the revision the last change left behind.
            let packet = f.full().await;
            assert!(seen.insert(packet["revision"].clone()), "{what}");
            assert!(is_unchanged(&f.since(&packet["revision"]).await), "{what}");
        };
        // One run goes from running to failed: the total is the same, two counts are not.
        f.count("running", -1);
        f.count("failed", 1);
        moved("a run count").await;
        f.daemon.waiting.set(3);
        moved("the waiting count").await;
        f.daemon.agents.borrow_mut()[0] = "degraded";
        moved("an agent's health").await;
        f.daemon.slots.borrow_mut()["queued"] = 2.into();
        moved("the session queue").await;
        f.script.draining.set(true);
        moved("draining").await;
        f.script.stops("agents.list");
        moved("a part's state").await;
    });
}

#[test]
fn moves_with_the_host_snapshots_collection_for_a_caller_who_may_read_it() {
    local(async {
        let f = facade();
        let first = f.full().await;
        f.script.pass(REFRESH - 1);
        assert!(is_unchanged(&f.since(&first["revision"]).await));
        f.script.pass(1);
        assert!(!is_unchanged(&f.since(&first["revision"]).await));
    });
}

/// The metric as an observation taken `age_ms` before the sample was collected.
fn observed(metric: &mut Json, age_ms: i64) {
    let at = orrery_js::date::parse(metric["observedAt"].as_str().unwrap()).unwrap();
    metric["observedAt"] = orrery_base::iso_from_ms(at - age_ms).into();
    metric["ageMs"] = age_ms.into();
    if age_ms >= EXPIRY {
        metric["status"] = "stale".into();
        metric["reason"] = "expired".into();
    }
}

fn host(packet: &Json) -> &Json {
    ok(&packet["data"]["host"])
}

#[test]
fn a_held_sample_moves_on_each_metrics_own_transition_within_the_refresh_interval() {
    local(async {
        let f = facade();
        // One sample: swap was observed 1 s before it would expire, memory 3 s before.
        f.daemon.sample.set(|sample| {
            observed(&mut sample["swap"], EXPIRY - 1_000);
            observed(&mut sample["memory"], EXPIRY - 3_000);
        });
        let first = f.full().await;
        assert_eq!(host(&first)["swap"]["status"], "available");
        assert_eq!(host(&first)["memory"]["status"], "available");

        // Up to the boundary a conditional poll says unchanged, however far the ages moved.
        f.script.clock.set(999);
        assert!(is_unchanged(&f.since(&first["revision"]).await));

        // Swap expires. The same sample, another revision, and the packet says stale.
        f.script.clock.set(1_000);
        let second = f.since(&first["revision"]).await;
        let swap = &host(&second)["swap"];
        assert_eq!((&swap["status"], &swap["reason"]), (&"stale".into(), &"expired".into()));
        assert_eq!(swap["ageMs"], EXPIRY);
        assert_eq!(host(&second)["memory"]["status"], "available");
        assert_eq!(host(&second)["sequence"], host(&first)["sequence"]);
        assert_ne!(second["revision"], first["revision"]);

        f.script.clock.set(2_999);
        assert!(is_unchanged(&f.since(&second["revision"]).await));

        // Memory expires too. The warnings are the ones swap already raised; the revision moves
        // anyway.
        f.script.clock.set(3_000);
        let third = f.since(&second["revision"]).await;
        assert_eq!(host(&third)["sequence"], host(&first)["sequence"]);
        assert_eq!(host(&third)["swap"]["status"], "stale");
        assert_eq!(host(&third)["memory"]["status"], "stale");
        assert_eq!(host(&third)["memory"]["ageMs"], EXPIRY);
        assert_eq!(host(&third)["warnings"], host(&second)["warnings"]);
        assert_ne!(third["revision"], second["revision"]);
        assert_ne!(third["revision"], first["revision"]);

        f.script.clock.set(REFRESH - 1);
        assert!(is_unchanged(&f.since(&third["revision"]).await));
        assert_eq!(f.script.made("operator.hostResources"), 1);
    });
}

#[test]
fn a_held_sample_moves_on_a_transition_while_the_read_is_busy_and_it_is_served_past_its_refresh() {
    local(async {
        let f = facade();
        // Stale from the start, so the stale-data warning is already raised when cpu follows.
        f.daemon.sample.set(|sample| {
            observed(&mut sample["swap"], EXPIRY);
            observed(&mut sample["cpu"], EXPIRY - 7_000);
            sample["warnings"] = json!([{
                "code": "stale-data",
                "metric": "snapshot",
                "policy": "advisory-v1",
                "basis": "expired-observation",
                "threshold": null,
            }]);
        });
        let first = f.full().await;
        assert_eq!(host(&first)["cpu"]["status"], "available");
        assert_eq!(host(&first)["swap"]["status"], "stale");
        f.script.fail("operator.hostResources", retry_later());

        for clock in [REFRESH, 6_999] {
            f.script.clock.set(clock);
            assert!(is_unchanged(&f.since(&first["revision"]).await), "at {clock} ms");
        }

        f.script.clock.set(7_000);
        let second = f.since(&first["revision"]).await;
        assert_eq!(host(&second)["sequence"], host(&first)["sequence"]);
        assert_eq!(host(&second)["cpu"]["status"], "stale");
        assert_eq!(host(&second)["cpu"]["ageMs"], EXPIRY);
        assert_eq!(host(&second)["warnings"], host(&first)["warnings"]);
        assert_ne!(second["revision"], first["revision"]);

        f.script.clock.set(EXPIRY - 1);
        assert!(is_unchanged(&f.since(&second["revision"]).await));
        // The held sample's own expiry: the part stops being a value, which is a change as well.
        f.script.clock.set(EXPIRY);
        let gone = f.since(&second["revision"]).await;
        assert_eq!(gone["data"]["host"], unavailable("busy"));
    });
}

#[test]
fn a_held_sample_moves_when_as_a_whole_it_passes_its_own_expiry() {
    local(async {
        let f = facade();
        // Collected 1 s before it was read: the snapshot's age reaches its expiry before any
        // metric's does.
        f.daemon.sample.set(|sample| sample["ageMs"] = 1_000.into());
        let first = f.full().await;
        f.script.fail("operator.hostResources", retry_later());
        f.script.clock.set(EXPIRY - 1_001);
        assert!(is_unchanged(&f.since(&first["revision"]).await));
        f.script.clock.set(EXPIRY - 1_000);
        let second = f.since(&first["revision"]).await;
        assert_eq!(host(&second)["sequence"], host(&first)["sequence"]);
        assert_eq!(host(&second)["ageMs"], EXPIRY);
        assert_eq!(host(&second)["warnings"], host(&first)["warnings"]);
        assert_ne!(second["revision"], first["revision"]);
    });
}

#[test]
fn the_revision_is_opaque_and_belongs_to_one_boot_and_one_principal() {
    local(async {
        let (a, b) = (facade_as(viewer()), facade_as(viewer()));
        let first = a.full().await["revision"].clone();
        let text = first.as_str().unwrap();
        assert_eq!(text.len(), 43);
        assert!(
            text.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        );
        // Another boot signs with another key: the same values, another revision.
        assert_ne!(b.full().await["revision"], first);
        assert!(!is_unchanged(&b.since(&first).await));
        a.script.becomes(Principal {
            id: "someone-else".to_owned(),
            credential_id: Some("cred-someone-else".to_owned()),
            ..viewer()
        });
        assert!(!is_unchanged(&a.since(&first).await));
    });
}

// ---------------------------------------------------------------- the host part

#[test]
fn the_host_part_carries_the_callers_snapshot_as_operator_host_resources_answers_it() {
    local(async {
        let f = facade();
        let packet = f.full().await;
        assert!(OPERATOR_HOST_RESOURCES_RESULT_SCHEMA.accepts(host(&packet)));
        assert_eq!(host(&packet)["daemonInstanceId"], INSTANCE);
        assert_eq!(host(&packet)["sequence"], 1);
        let target = json!({ "workspaceId": WORKSPACE, "instanceId": INSTANCE });
        let asked = json!({ "target": target, "protocol": PROTOCOL_VERSION });
        assert_eq!(f.script.asked("operator.hostResources"), [asked]);
    });
}

#[test]
fn the_host_part_sends_a_windows_machines_cpu_and_memory_to_its_own_page_and_to_a_hub_that_reads_them() {
    local(async {
        let f = facade();
        f.daemon
            .sample
            .set(|sample| *sample = to_value(&host_resource_fixture("windows")));
        let older = f.full().await;
        assert_eq!(
            host(&older)["cpu"],
            json!({ "status": "unsupported", "source": "linux-proc-stat", "reason": "unsupported-platform" })
        );
        assert_eq!(host(&older)["capabilities"], json!(["storage"]));
        let asked = json!({ "protocol": PROTOCOL_VERSION });
        let hub = f.packet(DASHBOARD_OVERVIEW_METHOD, asked).await;
        assert_eq!(host(&hub)["memory"]["status"], "available");
        assert_eq!(host(&hub)["memory"]["value"]["freeBytes"], Json::Null);
        // What each is told differs, so neither may answer the other's `since`.
        assert_ne!(hub["revision"], older["revision"]);
        f.script.page.set(true);
        let page = f.full().await;
        assert_eq!(host(&page)["cpu"]["status"], "available");
        assert_eq!(host(&page)["cpu"]["source"], "node-os-cpus");
        assert_eq!(f.script.made("operator.hostResources"), 1);
    });
}

#[test]
fn the_host_part_never_relays_workstream_counts() {
    local(async {
        let f = facade();
        f.daemon.workstreams.set(true);
        let packet = f.full().await;
        assert_eq!(
            host(&packet)["workstreams"],
            json!({ "status": "unavailable", "source": "runtime-ownership", "reason": "scope-unverified" })
        );
        assert!(!stringify(&packet).contains("activeRoots"));
    });
}

#[test]
fn the_host_part_reads_once_per_refresh_interval_and_ages_what_it_holds_in_between() {
    local(async {
        let f = facade();
        let first = f.full().await;
        f.script.pass(2_000);
        let held = f.full().await;
        assert_eq!(f.script.made("operator.hostResources"), 1);
        assert_eq!(host(&held)["sequence"], host(&first)["sequence"]);
        let age = |packet: &Json| host(packet)["ageMs"].as_f64().unwrap();
        assert_eq!(age(&held), age(&first) + 2_000.0);
        assert_eq!(host(&held)["memory"]["status"], "available");
        assert_eq!(host(&held)["memory"]["ageMs"], 2_000);
        let collected = |packet: &Json| orrery_js::date::parse(host(packet)["collectedAt"].as_str().unwrap()).unwrap();
        assert_eq!(collected(&held) - collected(&first), 2_000);
        f.script.pass(REFRESH - 2_000);
        assert_eq!(host(&f.full().await)["sequence"], 2);
        assert_eq!(f.script.made("operator.hostResources"), 2);
    });
}

#[test]
fn the_host_part_falls_back_to_what_it_holds_while_the_read_is_busy_until_the_snapshot_expires() {
    local(async {
        let f = facade();
        f.full().await;
        f.script.fail("operator.hostResources", retry_later());
        f.script.pass(REFRESH);
        let held = f.full().await;
        assert_eq!(host(&held)["sequence"], 1);
        assert_eq!(host(&held)["ageMs"], REFRESH);
        f.script.clock.set(EXPIRY);
        assert_eq!(f.full().await["data"]["host"], unavailable("busy"));
        // A daemon that never answered has nothing to fall back to.
        let cold = facade();
        cold.script.fail("operator.hostResources", retry_later());
        assert_eq!(cold.full().await["data"]["host"], unavailable("busy"));
    });
}

#[test]
fn a_held_snapshot_goes_only_to_the_credential_that_read_it_with_the_authority_it_had() {
    local(async {
        let f = facade();
        f.full().await;
        f.script.fail("operator.hostResources", retry_later());
        // Another credential with the same grant: nothing of the first one's.
        f.script.becomes(who("second", &owner_permissions()));
        assert_eq!(f.full().await["data"]["host"], unavailable("busy"));
        // The first credential, narrowed: its held snapshot is dropped, not served.
        f.script.becomes(Principal {
            scope: client_scope(),
            ..owner()
        });
        f.script.pass(REFRESH);
        assert_eq!(f.full().await["data"]["host"], unavailable("busy"));
        f.script.becomes(owner());
        assert_eq!(f.full().await["data"]["host"], unavailable("busy"));
    });
}

// ---------------------------------------------------------------- the session

#[test]
fn the_session_says_who_the_caller_is_what_it_reaches_and_that_it_only_reads() {
    local(async {
        let f = facade_as(Principal {
            expires_at: Some("2026-11-03T12:00:00+02:00".to_owned()),
            ..owner()
        });
        let packet = f.session().await;
        assert_eq!(
            packet["context"],
            json!({ "workspaceId": WORKSPACE, "instanceId": INSTANCE, "principalId": "owner" })
        );
        assert_eq!(
            packet["data"],
            json!({
                "protocol": PROTOCOL_VERSION,
                "mode": "read-only",
                "role": "standalone",
                "scope": { "runs": "all", "workflows": "*", "workflowsCompleteness": "complete" },
                "sections": {
                    "runs": "ok", "attention": "ok", "sessions": "ok", "agents": "ok", "host": "ok",
                },
                "limits": { "pageSize": 50, "maxPageSize": 100, "textBytes": 16384, "packetBytes": 262144 },
                "credentialExpiresAt": "2026-11-03T10:00:00.000Z",
            })
        );
        assert_eq!(f.script.calls.borrow().len(), 1);
        assert_eq!(f.script.made("hello"), 1);
        // And leaves out an expiry the credential does not have.
        assert!(facade().session().await["data"].get("credentialExpiresAt").is_none());
    });
}

#[test]
fn the_session_lists_a_scopes_workflows_up_to_the_page_cap_and_says_when_that_is_not_all_of_them() {
    local(async {
        let cap = PROJECTION_MAX_PAGE_SIZE as usize;
        let workflows: Vec<String> = (0..=cap).map(|index| format!("workflow-{index}")).collect();
        let reaches = async |ids: &[String]| {
            let scope = ResourceScope {
                workflows: Grant::Only(ids.to_vec()),
                runs: RunScope::Owned,
                ..owner_scope()
            };
            let permissions: Vec<Permission> = PresetName::Client.permissions().into_iter().collect();
            let f = facade_as(scoped("scoped", &permissions, scope));
            f.session().await["data"]["scope"].clone()
        };
        assert_eq!(
            reaches(&workflows).await,
            json!({ "runs": "owned", "workflows": workflows[..cap], "workflowsCompleteness": "truncated" })
        );
        let whole = reaches(&workflows[1..]).await;
        assert_eq!(whole["workflows"].as_array().unwrap().len(), cap);
        assert_eq!(whole["workflowsCompleteness"], "complete");
    });
}

#[test]
fn the_session_has_a_revision_that_moves_with_what_it_can_read() {
    local(async {
        let f = facade();
        let first = f.session().await["revision"].clone();
        assert_eq!(f.session().await["revision"], first);
        f.script.stops("operator.hostResources");
        assert_ne!(f.session().await["revision"], first);
    });
}
