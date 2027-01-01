//! `packages/daemon/test/dashboard-reads-2004.test.ts`: `dashboard.session` and `dashboard.overview` on a
//! running daemon, over HTTP and the socket. The flag decides whether the dashboard's reads exist, each
//! caller's counts are the ones its own direct reads return, and a part the caller lacks is `forbidden`
//! while the others answer.

use http::StatusCode;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::{Permission, PresetName, RunScope};
use orrery_base::{Json, json};
use orrery_model::features::only_features;
use orrery_protocol::{
    AGENT_HEALTH_STATES, DASHBOARD_FILES_METHOD, DASHBOARD_FLEET_METHOD, DASHBOARD_METHODS, DASHBOARD_OVERVIEW_METHOD,
    DASHBOARD_SESSION_METHOD, DISPLAY_STATUSES, OPERATOR_HOST_RESOURCES_METHOD, PROTOCOL_VERSION,
};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use super::flag_on;
use super::reads_fixture::{Boot, Collector, Kept, Live, MISSING, fits, forbidden, live, ok, populated, unchanged};
use crate::harness::rpc;
use crate::support::{Client, run};

const PARTS: [&str; 5] = ["runs", "attention", "sessions", "agents", "host"];

fn lists(hello: &Json, method: &str) -> bool {
    names(&hello["methods"], method)
}

fn names(methods: &Json, method: &str) -> bool {
    methods.as_array().unwrap().contains(&method.into())
}

fn no_source() -> Json {
    json!({ "state": "unavailable", "reason": "no-source" })
}

fn busy() -> Json {
    json!({ "state": "unavailable", "reason": "busy" })
}

/// The params of `operator.hostResources` on this daemon.
fn target(h: &Live) -> Json {
    json!({ "target": h.identity })
}

// ---------------------------------------------------------------- whether the reads exist

/// Only a daemon that reads members answers for them (#2012), and only one with the flag `remote-files` on
/// too for the files of a run (#2547).
pub fn is_offered(method: &str) -> bool {
    ![DASHBOARD_FLEET_METHOD, DASHBOARD_FILES_METHOD].contains(&method)
}

#[test]
fn with_the_flag_off_no_dashboard_read_is_listed_or_answered() {
    run(async {
        let _flag = only_features(&[]);
        let h = live().await;
        let owner = h.issue("owner", PresetName::Owner).await;
        let hello = h.hello(&owner).await;
        let [operations, all_operations] = h.discovered(&owner).await;
        let mut socket = Client::open_as(&h.daemon, &owner).await;
        for method in DASHBOARD_METHODS {
            assert!(!lists(&hello, method), "{method}");
            assert!(
                !names(&operations, method) && !names(&all_operations, method),
                "{method}"
            );
            let params = json!({ "runId": MISSING });
            assert_eq!(h.refused(&owner, method, params).await, "PROTOCOL_METHOD");
            let answer = socket.call(method, json!({})).await;
            assert_includes(&answer, json!({ "ok": false, "error": { "code": "PROTOCOL_METHOD" } }));
        }
        h.close().await;
    });
}

#[test]
fn with_the_flag_on_every_preset_is_offered_them_and_answered_over_http_and_the_socket() {
    run(async {
        let _flag = flag_on();
        let h = live().await;
        use PresetName::{Client as Starter, Operator, Owner, Viewer};
        for preset in [Owner, Operator, Viewer, Starter] {
            let token = h.issue(preset.as_str(), preset).await;
            let hello = h.hello(&token).await;
            for method in DASHBOARD_METHODS {
                let offered = is_offered(method);
                assert_eq!(lists(&hello, method), offered, "{preset:?} {method}");
            }
            let mut socket = Client::open_as(&h.daemon, &token).await;
            for kind in ["session", "overview"] {
                let over_http = h.packet(&token, kind, json!({})).await;
                let answer = socket.call(&format!("dashboard.{kind}"), json!({})).await;
                assert_eq!(answer["ok"], true, "{answer}");
                fits(kind, &answer["result"]);
                let context = json!({
                    "workspaceId": h.identity.workspace_id,
                    "instanceId": h.identity.instance_id,
                    "principalId": preset.as_str(),
                });
                assert_eq!(over_http["context"], context);
                assert_eq!(answer["result"]["context"], context);
            }
        }
        // Discovery lists them in full, and keeps the list an earlier client parses within its cap.
        let owner = h.issue("discoverer", Owner).await;
        let [operations, all_operations] = h.discovered(&owner).await;
        for method in DASHBOARD_METHODS {
            let offered = is_offered(method);
            assert_eq!(names(&all_operations, method), offered, "{method}");
            assert!(!names(&operations, method), "{method}");
        }
        h.close().await;
    });
}

#[test]
fn needs_a_credential_that_is_still_one() {
    run(async {
        let _flag = flag_on();
        let h = live().await;
        for method in DASHBOARD_METHODS {
            for (token, code) in [
                (None, "AUTH_REQUIRED"),
                (Some("orrery_not-a-credential"), "AUTH_INVALID"),
            ] {
                let refused = rpc(&h.daemon, token, method, json!({})).await;
                assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
                assert_eq!(refused.json()["error"]["code"], code, "{method}");
            }
        }
        let gone = IssueOptions {
            principal: "gone".to_owned(),
            preset: Some(PresetName::Viewer),
            ..IssueOptions::default()
        };
        let gone = h.kept.credentials.issue(gone).await.unwrap();
        h.kept.credentials.revoke(&gone.credential.id).await.unwrap();
        let refused = h.refused(&gone.token, DASHBOARD_OVERVIEW_METHOD, json!({})).await;
        assert_eq!(refused, "AUTH_INVALID");
        h.close().await;
    });
}

#[test]
fn takes_no_parameter_it_does_not_name() {
    run(async {
        let _flag = flag_on();
        let h = live().await;
        let viewer = h.issue("viewer", PresetName::Viewer).await;
        for (method, params) in [
            (DASHBOARD_SESSION_METHOD, json!({ "principalId": "owner" })),
            (DASHBOARD_OVERVIEW_METHOD, json!({ "daemon": "member" })),
            (DASHBOARD_OVERVIEW_METHOD, json!({ "since": "" })),
        ] {
            assert_eq!(h.refused(&viewer, method, params).await, "PROTOCOL_MESSAGE");
        }
        h.close().await;
    });
}

#[test]
fn a_daemon_without_credentials_or_without_an_identity_mounts_none() {
    run(async {
        let _flag = flag_on();
        let open = Live::start(Boot {
            by_token: false,
            ..Boot::default()
        })
        .await;
        let params = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
        let hello = rpc(&open.daemon, None, "hello", params).await.json();
        let nameless = Live::start(Boot {
            identity: false,
            ..Boot::default()
        })
        .await;
        let owner = nameless.issue("owner", PresetName::Owner).await;
        let named = nameless.hello(&owner).await;
        for method in DASHBOARD_METHODS {
            assert!(!lists(&hello["result"], method), "{method}");
            let refused = rpc(&open.daemon, None, method, json!({})).await.json();
            assert_eq!(refused["error"]["code"], "PROTOCOL_METHOD");
            assert!(!lists(&named, method), "{method}");
        }
        open.close().await;
        nameless.close().await;
    });
}

// ---------------------------------------------------------------- the overview is the caller's own reads

#[test]
fn each_callers_counts_are_its_own_reads_and_never_a_larger_number() {
    run(async {
        let _flag = flag_on();
        let h = populated().await;
        let mut seen = Vec::new();
        for (name, token) in h.callers() {
            let overview = h.data(token, "overview", json!({})).await;
            let runs = ok(&overview["runs"]);
            for status in DISPLAY_STATUSES {
                let own = h.result(token, "runs.list", json!({ "status": [status] })).await;
                assert_eq!(runs["counts"][*status], own["total"], "{name} {status}");
            }
            assert_eq!(runs["counts"].as_object().unwrap().len(), DISPLAY_STATUSES.len());
            assert_eq!(
                runs["total"],
                h.result(token, "runs.list", json!({})).await["total"],
                "{name}"
            );
            let waiting = h.result(token, "inputs.list", json!({})).await["waiting"].clone();
            assert_eq!(*ok(&overview["attention"]), json!({ "waiting": waiting }), "{name}");
            let of = |status: &str| runs["counts"][status].as_i64().unwrap();
            seen.push((
                name,
                runs["total"].as_i64().unwrap(),
                ["waiting", "succeeded", "failed", "cancelled"].map(of),
            ));
        }
        // The scopes really differ, so equality above is not the same number six times.
        assert_eq!(
            seen,
            [
                ("owner", 10, [6, 1, 2, 1]),
                ("operator", 10, [6, 1, 2, 1]),
                ("viewer", 10, [6, 1, 2, 1]),
                ("client", 3, [1, 1, 1, 0]),
                ("scoped", 1, [1, 0, 0, 0]),
                ("owned", 3, [2, 0, 1, 0]),
            ]
        );
        h.close().await;
    });
}

#[test]
fn counts_agents_by_the_health_and_sessions_by_the_slots_the_caller_is_told_itself() {
    run(async {
        let _flag = flag_on();
        let h = populated().await;
        let listed = h.result(h.token("viewer"), "agents.list", json!({})).await;
        let listed = listed["agents"].as_array().unwrap();
        let health: Json = AGENT_HEALTH_STATES
            .iter()
            .map(|state| {
                let count = listed.iter().filter(|agent| agent["state"] == *state).count();
                ((*state).to_owned(), count.into())
            })
            .collect::<orrery_base::JsonObject>()
            .into();
        assert_eq!(health, json!({ "unknown": 1, "ok": 1, "degraded": 0, "down": 1 }));
        for name in ["owner", "operator", "viewer"] {
            let overview = h.data(h.token(name), "overview", json!({})).await;
            assert_eq!(
                *ok(&overview["agents"]),
                json!({ "health": health, "total": 3 }),
                "{name}"
            );
        }
        let client = h.token("client");
        let slots = &h.hello(client).await["sessionSlots"];
        let overview = h.data(client, "overview", json!({})).await;
        assert_eq!(
            *ok(&overview["sessions"]),
            json!({ "inUse": slots["inUse"], "queued": slots["queued"] })
        );
        h.close().await;
    });
}

#[test]
fn a_part_the_caller_lacks_is_forbidden_the_others_answer_and_no_denial_is_audited() {
    run(async {
        let _flag = flag_on();
        let h = populated().await;
        let probe = h
            .grant("probe", &[Permission::HostTelemetryRead], RunScope::Owned)
            .await;
        let (ok, no) = ("ok", "forbidden");
        for (name, token, expected) in [
            ("owner", h.token("owner"), [ok, ok, ok, ok, ok]),
            ("viewer", h.token("viewer"), [ok, ok, ok, ok, no]),
            ("operator", h.token("operator"), [ok, ok, ok, ok, no]),
            ("scoped", h.token("scoped"), [ok, ok, ok, no, ok]),
            ("probe", &probe, [no, no, ok, no, ok]),
        ] {
            let sections = h.data(token, "session", json!({})).await["sections"].clone();
            assert_eq!(PARTS.map(|part| sections[part].clone()), expected, "{name}");
            let overview = h.data(token, "overview", json!({})).await;
            for (part, state) in PARTS.into_iter().zip(expected) {
                // One collector serves the whole daemon once per interval: a second credential may find it
                // busy.
                if part == "host" && state == ok && overview[part]["state"] != ok {
                    assert_eq!(overview[part], busy(), "{name}");
                } else {
                    assert_eq!(overview[part]["state"], state, "{name} {part}");
                }
            }
        }
        assert_eq!(h.denials(), 0);
        // The same callers are refused, and audited, when they make the read themselves.
        let read = h.refused(h.token("viewer"), OPERATOR_HOST_RESOURCES_METHOD, target(&h));
        assert_eq!(read.await, "AUTH_FORBIDDEN");
        assert_eq!(h.refused(&probe, "runs.list", json!({})).await, "AUTH_FORBIDDEN");
        assert_eq!(h.denials(), 2);
        h.close().await;
    });
}

#[test]
fn carries_the_host_snapshot_for_a_caller_who_holds_the_grant() {
    run(async {
        let _flag = flag_on();
        let h = live().await;
        let owner = h.issue("owner", PresetName::Owner).await;
        // Read again at once: the same collection, held for this credential, not a second sample.
        for _ in 0..2 {
            let overview = h.data(&owner, "overview", json!({})).await;
            let sampled = json!({ "daemonInstanceId": h.identity.instance_id, "sequence": 1 });
            assert_includes(ok(&overview["host"]), sampled);
        }
        assert_eq!(h.readings.as_ref().unwrap().collected(), 1);
        h.close().await;
    });
}

#[test]
fn answers_unavailable_never_zeros_for_what_the_daemon_does_not_have() {
    run(async {
        let _flag = flag_on();
        let h = Live::start(Boot {
            agents: false,
            collector: Collector::Absent,
            ..Boot::default()
        })
        .await;
        let owner = h.issue("owner", PresetName::Owner).await;
        let overview = h.data(&owner, "overview", json!({})).await;
        for part in ["host", "agents", "sessions"] {
            assert_eq!(overview[part], no_source(), "{part}");
        }
        let zeros: orrery_base::JsonObject = DISPLAY_STATUSES
            .iter()
            .map(|status| ((*status).to_owned(), 0.into()))
            .collect();
        assert_eq!(*ok(&overview["runs"]), json!({ "counts": zeros, "total": 0 }));
        assert_eq!(
            h.data(&owner, "session", json!({})).await["sections"],
            json!({
                "runs": "ok",
                "attention": "ok",
                "sessions": "unavailable",
                "agents": "unavailable",
                "host": "unavailable",
            })
        );
        // A viewer lacks the grant: that is what it is told, not that nothing collects.
        let viewer = h.issue("viewer", PresetName::Viewer).await;
        assert_eq!(h.data(&viewer, "overview", json!({})).await["host"], forbidden());
        h.close().await;
    });
}

#[test]
fn says_a_read_only_daemon_is_one() {
    run(async {
        let _flag = flag_on();
        let h = Live::start(Boot {
            read_only: true,
            ..Boot::default()
        })
        .await;
        let viewer = h.issue("viewer", PresetName::Viewer).await;
        let daemon = h.data(&viewer, "overview", json!({})).await["daemon"].clone();
        assert_includes(
            &daemon,
            json!({
                "release": "0.0.0-dashboard",
                "protocol": PROTOCOL_VERSION,
                "readOnly": true,
                "draining": false,
            }),
        );
        assert_eq!(daemon.get("name"), None);
        let session = h.data(&viewer, "session", json!({})).await;
        assert_includes(&session, json!({ "mode": "read-only", "role": "standalone" }));
        h.close().await;
    });
}

// ---------------------------------------------------------------- since and the revision

#[test]
fn the_revision_moves_when_a_count_or_a_health_state_does_and_is_one_principals() {
    run(async {
        let _flag = flag_on();
        let h = live().await;
        let owner = h.issue("owner", PresetName::Owner).await;
        let viewer = h.issue("viewer", PresetName::Viewer).await;
        let run_id = h.launch(&owner, "gated").await;
        let first = h.packet(&viewer, "overview", json!({})).await["revision"].clone();
        // The full packet that answers `since`, whose revision then stands.
        let moved = async |since: &Json| {
            let packet = h.packet(&viewer, "overview", json!({ "since": since })).await;
            assert!(!unchanged(&packet));
            assert_ne!(packet["revision"], *since);
            assert!(h.stands(&viewer, "overview", json!({}), &packet["revision"]).await);
            packet
        };
        assert!(h.stands(&viewer, "overview", json!({}), &first).await);

        // The run leaves `waiting` for `succeeded`: two counts and the waiting count move.
        h.answer(&owner, &run_id, "ship").await;
        let second = moved(&first).await;
        let counts = json!({ "counts": { "waiting": 0, "succeeded": 1 }, "total": 1 });
        assert_includes(ok(&second["data"]["runs"]), counts);

        // An agent's health changes; no run does.
        h.health().record_handshake("builder", 9);
        let third = moved(&second["revision"]).await;
        assert_includes(
            ok(&third["data"]["agents"]),
            json!({ "health": { "ok": 1, "unknown": 2 } }),
        );
        // The owner's own packet never matches the viewer's.
        assert!(!h.stands(&owner, "overview", json!({}), &third["revision"]).await);
        h.close().await;
    });
}

#[test]
fn the_revision_moves_at_a_boot_over_the_same_store_and_credential() {
    run(async {
        let _flag = flag_on();
        let kept = Kept::default();
        let boot = || Boot {
            kept: kept.clone(),
            ..Boot::default()
        };
        let before = Live::start(boot()).await;
        let viewer = before.issue("viewer", PresetName::Viewer).await;
        before.left("gated").await;
        let first = before.packet(&viewer, "overview", json!({})).await;
        before.close().await;

        let after = Live::start(boot()).await;
        let since = json!({ "since": first["revision"] });
        let second = after.packet(&viewer, "overview", since).await;
        assert!(!unchanged(&second));
        assert_eq!(second["data"]["runs"], first["data"]["runs"]);
        assert_ne!(second["revision"], first["revision"]);
        assert_ne!(second["context"]["instanceId"], first["context"]["instanceId"]);
        assert_eq!(second["context"]["workspaceId"], first["context"]["workspaceId"]);
        after.close().await;
    });
}
