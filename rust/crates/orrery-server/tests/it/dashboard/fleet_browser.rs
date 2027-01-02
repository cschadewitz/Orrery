//! `packages/daemon/test/dashboard-browser-fleet-2013.test.ts`: a hub's members as a browser session reads
//! them, and as its event stream names them. What the browser may call is tested in orrery-dashboard.

use std::time::Duration;

use http::Method;
use orrery_auth::principal::Permission;
use orrery_base::{Json, json};
use orrery_core::util::hash::sha256;
use orrery_dashboard::dashboard::files::file_token;
use orrery_dashboard::dashboard::hub::HUB_WATCHED_POLL_MS;
use orrery_js::json::{from_value, stringify};
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_protocol::{ArtifactFileRef, DASHBOARD_FILES_PATH, DashboardListenerName, DashboardPacketKind};
use orrery_run::orchestrator::{Orchestrator as _, OrchestratorControl as _};
use orrery_testkit::until;
use pretty_assertions::assert_eq;

use super::fleet_fixture::{
    AGENT_NAME, EventStream, Fleet, HOST_ID, HUB_WORKSPACE, OTHER_WORKSPACE, PROMPT, READS, RELEASE, Started,
    daemon_for, ids, method_of, packet,
};
use crate::dashboard::{Browser, dashboard_on, flag_on};
use crate::support::run;

async fn read(browser: &Browser, kind: DashboardPacketKind, params: Json) -> Json {
    packet(kind, &browser.rpc(method_of(kind), params).await)
}

async fn refusal(browser: &Browser, method: &str, params: Json) -> Json {
    browser.rpc(method, params).await["error"]["code"].clone()
}

async fn stream(on: &Started, browser: &Browser) -> EventStream {
    EventStream::open(&on.daemon, browser.cookie.as_deref().unwrap()).await
}

#[track_caller]
fn holds_none_of(packet: &Json, planted: &[&str]) {
    let text = stringify(packet);
    for (at, canary) in planted.iter().enumerate() {
        assert!(!text.contains(canary), "the packet holds planted value {at}");
    }
}

/// Lets what the daemon would send arrive.
async fn pause() {
    tokio::time::sleep(Duration::from_millis(200)).await;
}

/// A daemon with the dashboard and one run, and no members.
async fn alone() -> (std::rc::Rc<Started>, Browser) {
    let alone = daemon_for(OTHER_WORKSPACE, 1, |options| {
        options.dashboard = Some(dashboard_on(&[DashboardListenerName::Main]));
    });
    let alone = alone.await;
    let browser = Browser::signed_in(&alone.daemon, &alone.caller(READS).await).await;
    (alone, browser)
}

// ---------------------------------------------------------------- dashboard.fleet

#[test]
fn answers_an_unrestricted_session_with_each_member_as_its_principal_sees_it() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 2), ("gpu-box", 1)]).await;
        let browser = Browser::signed_in(&f.hub.daemon, &f.token).await;
        f.tick(0, "build-box", "current").await;
        f.tick(0, "gpu-box", "current").await;
        let fleet = read(&browser, DashboardPacketKind::Fleet, json!({})).await;
        assert_eq!(fleet["context"]["principalId"], json!("fleet-viewer"));
        assert_eq!(fleet["context"]["workspaceId"], json!(HUB_WORKSPACE));
        let members = fleet["data"]["members"].as_array().unwrap();
        let waiting = |member: &Json| {
            let parts = &member["overview"]["data"];
            assert_eq!(parts["runs"]["state"], json!("ok"));
            json!([member["id"], parts["attention"]["value"]["waiting"]])
        };
        let waiting: Vec<_> = members.iter().map(waiting).collect();
        assert_eq!(waiting, [json!(["build-box", 2]), json!(["gpu-box", 1])]);
        for secret in f.secrets("build-box") {
            holds_none_of(&fleet, &[&secret]);
        }
        f.close().await;
    });
}

#[test]
fn gives_a_restricted_session_forbidden_for_every_member_while_others_read_it() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 2), ("gpu-box", 1)]).await;
        let scoped = Browser::signed_in(&f.hub.daemon, &f.hub.restricted().await).await;
        f.tick(0, "build-box", "current").await;
        f.tick(0, "gpu-box", "current").await;
        let fleet = read(&scoped, DashboardPacketKind::Fleet, json!({})).await;
        let forbidden = json!([
            { "id": "build-box", "link": "ssh", "state": "forbidden", "reason": "scope-restricted" },
            { "id": "gpu-box", "link": "ssh", "state": "forbidden", "reason": "scope-restricted" },
        ]);
        assert_eq!(fleet["data"]["members"], forbidden);
        holds_none_of(&fleet, &[PROMPT, AGENT_NAME, HOST_ID, RELEASE, "lastHeardAt"]);
        f.close().await;
    });
}

#[test]
fn shows_a_session_each_part_of_a_members_overview_only_under_its_grant_on_the_hub() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 1)]).await;
        let runs_only = f.hub.caller(&[Permission::RunsRead]).await;
        let runs_only = Browser::signed_in(&f.hub.daemon, &runs_only).await;
        let full = f.tick(0, "build-box", "current").await;
        for part in ["agents", "host"] {
            assert_eq!(full["overview"]["data"][part]["state"], json!("ok"));
        }
        let fleet = read(&runs_only, DashboardPacketKind::Fleet, json!({})).await;
        let member = &fleet["data"]["members"][0];
        assert_eq!(member["state"], json!("current"));
        assert_eq!(member["overview"]["data"]["runs"]["state"], json!("ok"));
        for part in ["agents", "host"] {
            assert_eq!(member["overview"]["data"][part], json!({ "state": "forbidden" }));
        }
        holds_none_of(&fleet, &[HOST_ID]);
        f.close().await;
    });
}

#[test]
fn a_daemon_that_reads_no_members_refuses_a_session_the_fleet_and_never_names_it() {
    run(async {
        let _flag = flag_on();
        let (alone, browser) = alone().await;
        // Not as a method the browser may not call.
        let fleet = refusal(&browser, method_of(DashboardPacketKind::Fleet), json!({})).await;
        assert_eq!(fleet, json!("PROTOCOL_METHOD"));
        for kind in [
            DashboardPacketKind::Runs,
            DashboardPacketKind::Attention,
            DashboardPacketKind::Agents,
        ] {
            let refused = refusal(&browser, method_of(kind), json!({ "daemon": "build-box" }));
            assert_eq!(refused.await, json!("NOT_SUPPORTED"));
        }
        let stream = stream(&alone, &browser).await;
        alone.run().await;
        until(|| stream.events().iter().any(|event| event["collection"] == json!("runs"))).await;
        assert!(!stream.text().contains("fleet"));
        alone.daemon.close().await.unwrap();
    });
}

// ---------------------------------------------------------------- a member's rows

#[test]
fn relays_runs_run_attention_and_agents_to_the_member_named_as_the_sessions_principal() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 2), ("gpu-box", 1)]).await;
        let browser = Browser::signed_in(&f.hub.daemon, &f.token).await;
        let build = json!({ "daemon": "build-box" });
        let mut runs = read(&browser, DashboardPacketKind::Runs, build.clone()).await;
        assert_eq!(runs["context"]["principalId"], json!("fleet-viewer"));
        assert_eq!(runs["context"]["workspaceId"], json!(HUB_WORKSPACE));
        assert!(runs["member"].as_object_mut().unwrap().remove("asOf").is_some());
        assert_eq!(runs["member"], json!({ "id": "build-box", "state": "current" }));
        let shown = ids(&runs["data"]["runs"]["value"], "runId");
        let mut own = f.member("build-box").orchestrator.list_runs().await.unwrap();
        own.sort();
        assert_eq!(shown, own);
        let gpu = read(&browser, DashboardPacketKind::Runs, json!({ "daemon": "gpu-box" })).await;
        assert_eq!(ids(&gpu["data"]["runs"]["value"], "runId").len(), 1);

        let one = json!({ "daemon": "build-box", "runId": own[0] });
        let one = read(&browser, DashboardPacketKind::Run, one).await;
        assert_eq!(one["data"]["run"]["value"]["runId"], json!(own[0]));
        let attention = read(&browser, DashboardPacketKind::Attention, build.clone()).await;
        assert_eq!(attention["data"]["attention"]["value"]["waiting"], json!(2));
        let agents = read(&browser, DashboardPacketKind::Agents, build).await;
        assert_eq!(ids(&agents["data"]["agents"]["value"], "agentId"), ["builder"]);
        for secret in f.secrets("build-box") {
            for packet in [&runs, &one, &attention, &agents] {
                holds_none_of(packet, &[&secret]);
            }
        }

        let missing = json!({ "daemon": "build-box", "runId": "no-such-run" });
        let missing = refusal(&browser, method_of(DashboardPacketKind::Run), missing).await;
        assert_eq!(missing, json!("RUN_NOT_FOUND"));
        let unknown = json!({ "daemon": "no-such-member" });
        let unknown = refusal(&browser, method_of(DashboardPacketKind::Runs), unknown).await;
        assert_eq!(unknown, json!("NOT_SUPPORTED"));
        f.close().await;
    });
}

#[test]
fn gives_a_restricted_session_every_part_forbidden_for_any_id_and_asks_no_member_anything() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 2)]).await;
        let scoped = Browser::signed_in(&f.hub.daemon, &f.hub.restricted().await).await;
        let run_id = &f.member("build-box").orchestrator.list_runs().await.unwrap()[0];
        for id in ["build-box", "no-such-member"] {
            for kind in [
                DashboardPacketKind::Runs,
                DashboardPacketKind::Run,
                DashboardPacketKind::Attention,
                DashboardPacketKind::Agents,
            ] {
                let mut params = json!({ "daemon": id });
                if kind == DashboardPacketKind::Run {
                    params["runId"] = json!(run_id);
                }
                let packet = read(&scoped, kind, params).await;
                let member = json!({ "id": id, "state": "forbidden", "reason": "scope-restricted" });
                assert_eq!(packet["member"], member);
                for part in packet["data"].as_object().unwrap().values() {
                    assert_eq!(*part, json!({ "state": "forbidden" }));
                }
                holds_none_of(&packet, &[run_id, PROMPT, AGENT_NAME, HOST_ID]);
            }
        }
        assert_eq!(f.wires.opened("build-box"), 0);
        f.close().await;
    });
}

#[test]
fn shows_a_members_agents_and_hosts_to_a_session_only_under_agents_read_on_the_hub() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 1)]).await;
        let build = json!({ "daemon": "build-box" });
        // The full session is shown them.
        let full = Browser::signed_in(&f.hub.daemon, &f.token).await;
        let agents = stringify(&read(&full, DashboardPacketKind::Agents, build.clone()).await);
        assert!(agents.contains(AGENT_NAME) && agents.contains(HOST_ID), "{agents}");

        let runs_only = f.hub.caller(&[Permission::RunsRead]).await;
        let runs_only = Browser::signed_in(&f.hub.daemon, &runs_only).await;
        let agents = read(&runs_only, DashboardPacketKind::Agents, build.clone()).await;
        assert_eq!(agents["member"]["state"], json!("current"));
        assert_eq!(agents["data"]["agents"], json!({ "state": "forbidden" }));
        let runs = read(&runs_only, DashboardPacketKind::Runs, build).await;
        assert_eq!(runs["data"]["runs"]["state"], json!("ok"));
        for packet in [&agents, &runs] {
            holds_none_of(packet, &[AGENT_NAME, HOST_ID]);
        }
        f.close().await;
    });
}

#[test]
fn refuses_a_session_any_param_the_read_does_not_take_before_a_member_is_reached() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 1)]).await;
        let browser = Browser::signed_in(&f.hub.daemon, &f.token).await;
        for (name, value) in [
            ("method", json!("runs.cancel")),
            ("relay", json!("runs.cancel")),
            ("params", json!({})),
        ] {
            let mut params = json!({ "daemon": "build-box" });
            params[name] = value;
            let refused = refusal(&browser, method_of(DashboardPacketKind::Runs), params).await;
            assert_eq!(refused, json!("PROTOCOL_MESSAGE"));
        }
        for method in ["dashboard.watch", "runs.list", "runs.cancel"] {
            let refused = refusal(&browser, method, json!({ "daemon": "build-box" })).await;
            assert_eq!(refused, json!("AUTH_FORBIDDEN"), "{method}");
        }
        assert_eq!(f.wires.opened("build-box"), 0);
        f.close().await;
    });
}

// ---------------------------------------------------------------- a member's files (#2547)

const FILE: &str = "SYNTHETIC-CANARY-FILE-b3Tn7Qw";

/// A hub with the flag `remote-files`, and its member, whose run made one file.
struct MemberFiles {
    f: Fleet,
    run_id: String,
    _flags: OnlyFeatures,
}

impl MemberFiles {
    async fn new(member_has_the_flag: bool) -> Self {
        let members = {
            let both = &["daemon-dashboard", "remote-files"][..];
            let _flags = only_features(if member_has_the_flag { both } else { &both[..1] });
            Fleet::started(&[("build-box", 1)]).await
        };
        let flags = only_features(&["daemon-dashboard", "remote-files"]);
        let f = Fleet::of_started(members).await;
        let orchestrator = &f.member("build-box").orchestrator;
        let run_id = orchestrator.list_runs().await.unwrap().remove(0);
        let artifact = json!({
            "id": "art-member",
            "kind": "generic",
            "name": "notes",
            "mediaType": "text/plain",
            "contentHash": sha256(FILE),
            "size": FILE.len(),
            "version": 1,
            "producedBy": { "runId": run_id },
            "parents": [],
            "data": {},
            "createdAt": "2026-12-11T12:00:00.000Z",
        });
        let artifacts = &orchestrator.stores().artifacts;
        let put = artifacts.put(from_value(artifact).unwrap(), FILE.as_bytes().to_vec());
        put.await.unwrap();
        MemberFiles {
            f,
            run_id,
            _flags: flags,
        }
    }

    async fn browser(&self, token: &str) -> Browser {
        Browser::signed_in(&self.f.hub.daemon, token).await
    }

    /// A session that may read every file there is.
    async fn reader(&self) -> Browser {
        let token = self.f.hub.caller(&[Permission::RunsRead, Permission::ArtifactsRead]);
        self.browser(&token.await).await
    }

    fn params(&self) -> Json {
        json!({ "daemon": "build-box", "runId": self.run_id })
    }
}

#[test]
fn lists_a_members_files_by_name_without_an_address_and_relays_no_bytes() {
    run(async {
        let h = MemberFiles::new(true).await;
        let browser = h.reader().await;
        let packet = read(&browser, DashboardPacketKind::Files, h.params()).await;
        assert_eq!(packet["member"]["id"], json!("build-box"));
        assert_eq!(packet["member"]["state"], json!("current"));
        // The member says it is text and gives it an address; neither is passed on.
        let listed = json!({
            "state": "ok",
            "value": {
                "items": [{
                    "name": "notes.txt",
                    "mediaType": "text/plain",
                    "size": FILE.len(),
                    "version": 1,
                    "createdAt": "2026-12-11T12:00:00.000Z",
                }],
                "completeness": "complete",
            },
        });
        assert_eq!(packet["data"]["files"], listed);
        holds_none_of(&packet, &[FILE]);
        // The member's own address, used here, is no file of the hub's.
        let opened = h.f.wires.opened("build-box");
        let artifact_id = "art-member".to_owned();
        let token = file_token(&ArtifactFileRef { artifact_id }.into()).unwrap();
        let address = format!("{DASHBOARD_FILES_PATH}{token}");
        let bytes = browser.send(Method::GET, &address, "").await;
        assert_eq!(bytes.status, 404);
        assert_eq!(bytes.json()["error"]["code"], json!("ARTIFACT_MISSING"));
        assert_eq!(h.f.wires.opened("build-box"), opened);
        let missing = json!({ "daemon": "build-box", "runId": "no-such-run" });
        let missing = refusal(&browser, method_of(DashboardPacketKind::Files), missing).await;
        assert_eq!(missing, json!("RUN_NOT_FOUND"));
        h.f.close().await;
    });
}

#[test]
fn forbids_a_members_files_without_asking_it_the_same_for_a_run_it_has_and_one_it_has_not() {
    run(async {
        let h = MemberFiles::new(true).await;
        let hub = &h.f.hub;
        let both = [Permission::RunsRead, Permission::ArtifactsRead];
        // The link is up, so a member that is asked would answer.
        read(&h.reader().await, DashboardPacketKind::Files, h.params()).await;
        let opened = h.f.wires.opened("build-box");
        for (who, token) in [
            ("runs only", hub.caller(&[Permission::RunsRead]).await),
            ("artifacts only", hub.caller(&[Permission::ArtifactsRead]).await),
            ("neither", hub.caller(&[Permission::AgentsRead]).await),
            ("scoped", hub.restricted_to(&both).await),
        ] {
            let browser = h.browser(&token).await;
            for (daemon, run_id) in [
                ("build-box", &*h.run_id),
                ("build-box", "no-such-run"),
                ("no-such-box", &*h.run_id),
            ] {
                let params = json!({ "daemon": daemon, "runId": run_id });
                let packet = read(&browser, DashboardPacketKind::Files, params).await;
                let member = json!({ "id": daemon, "state": "forbidden", "reason": "scope-restricted" });
                assert_eq!(packet["member"], member, "{who}");
                assert_eq!(packet["data"], json!({ "files": { "state": "forbidden" } }), "{who}");
                holds_none_of(&packet, &["notes"]);
            }
        }
        assert_eq!(h.f.wires.opened("build-box"), opened);
        h.f.close().await;
    });
}

#[test]
fn a_members_files_have_no_source_when_its_own_flag_is_off() {
    run(async {
        let h = MemberFiles::new(false).await;
        let packet = read(&h.reader().await, DashboardPacketKind::Files, h.params()).await;
        let member = json!({ "id": "build-box", "state": "unavailable", "reason": "no-dashboard" });
        assert_eq!(packet["member"], member);
        let none = json!({ "files": { "state": "unavailable", "reason": "no-source" } });
        assert_eq!(packet["data"], none);
        h.f.close().await;
    });
}

// ---------------------------------------------------------------- the event stream

/// How often the stream has named the member.
fn named(stream: &EventStream) -> usize {
    let member = json!({ "collection": "fleet", "daemon": "build-box", "reason": "changed" });
    let events = stream.events();
    events.iter().filter(|event| **event == member).count()
}

#[test]
fn names_a_member_to_a_session_when_what_it_sees_moves_and_never_to_a_restricted_one() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 1)]).await;
        let full = Browser::signed_in(&f.hub.daemon, &f.token).await;
        let scoped = Browser::signed_in(&f.hub.daemon, &f.hub.restricted().await).await;
        f.tick(0, "build-box", "current").await;
        let full = stream(&f.hub, &full).await;
        let scoped = stream(&f.hub, &scoped).await;
        // An open stream watches the fleet, so the member is read at the shorter interval.
        for waiting in [2, 3] {
            let heard = named(&full);
            f.member("build-box").run().await;
            f.clock.advance(HUB_WATCHED_POLL_MS);
            until(|| named(&full) > heard).await;
            let moved = |member: &Json| {
                let attention = &member["overview"]["data"]["attention"];
                attention["value"]["waiting"] == json!(waiting)
            };
            f.until("build-box", moved).await;
        }
        pause().await;
        // Still open, with nothing on it but comments.
        assert!(!scoped.over());
        let text = scoped.text();
        let comment = |frame: &str| {
            let word = frame.strip_prefix(": ").unwrap_or_default();
            !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_lowercase())
        };
        assert!(
            text.ends_with("\n\n") && text.trim_end().split("\n\n").all(comment),
            "{text}"
        );
        f.close().await;
    });
}

/// A packet without the times in it.
fn timeless(value: &Json) -> Json {
    match value {
        Json::Object(members) => {
            let kept = members
                .iter()
                .filter(|(name, _)| !["asOf", "lastHeardAt"].contains(&name.as_str()));
            Json::Object(kept.map(|(name, value)| (name.clone(), timeless(value))).collect())
        }
        Json::Array(items) => Json::Array(items.iter().map(timeless).collect()),
        other => other.clone(),
    }
}

#[test]
fn does_not_name_a_member_to_a_session_for_a_change_in_a_part_it_cannot_read() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 1)]).await;
        let full = Browser::signed_in(&f.hub.daemon, &f.token).await;
        let agents_only = f.hub.caller(&[Permission::AgentsRead]).await;
        let agents_only = Browser::signed_in(&f.hub.daemon, &agents_only).await;
        let first = f.tick(0, "build-box", "current").await;
        let full = stream(&f.hub, &full).await;
        let of_agents = stream(&f.hub, &agents_only).await;
        let before = read(&agents_only, DashboardPacketKind::Fleet, json!({})).await;

        // A read that moves nothing tells nobody.
        f.clock.advance(HUB_WATCHED_POLL_MS);
        f.until("build-box", |member| member["lastHeardAt"] != first["lastHeardAt"])
            .await;
        pause().await;
        assert_eq!(full.events(), Vec::<Json>::new());

        f.member("build-box").run().await;
        f.clock.advance(HUB_WATCHED_POLL_MS);
        until(|| named(&full) > 0).await;
        pause().await;
        assert_eq!(of_agents.events(), Vec::<Json>::new());
        assert!(!of_agents.over());
        let after = read(&agents_only, DashboardPacketKind::Fleet, json!({})).await;
        // The same with its revisions, but for the times.
        assert_ne!(after, before);
        assert_eq!(timeless(&after), timeless(&before));
        f.close().await;
    });
}
