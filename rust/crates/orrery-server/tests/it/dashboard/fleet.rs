//! `packages/daemon/test/dashboard-fleet-2012.test.ts`: `dashboard.fleet` and the reads a hub relays, over
//! real members. The hub's schedule, the words for a failure, the revisions and who is told of a member are
//! tested without a daemon in orrery-dashboard.

use orrery_auth::principal::Permission;
use orrery_base::{Json, json};
use orrery_dashboard::dashboard::hub::{HUB_CONFIGURED_FOR_MS, HUB_IDLE_POLL_MS, HUB_WATCHED_POLL_MS};
use orrery_js::json::stringify;
use orrery_model::features::only_features;
use orrery_protocol::{
    DASHBOARD_FLEET_METHOD, DASHBOARD_INVALIDATED, DASHBOARD_WATCH_METHOD, DashboardPacketKind, PROTOCOL_VERSION,
};
use pretty_assertions::assert_eq;

use super::fleet_fixture::{
    Fleet, HUB_WORKSPACE, OTHER_WORKSPACE, READS, RELEASE, Started, daemon_for, ids, method_of,
};
use crate::dashboard::flag_on;
use crate::support::{Client, run};

const FORBIDDEN: &str = "forbidden";

/// A member as the fleet shows it with nothing held of it.
fn bare(id: &str, state: &str, reason: &str) -> Json {
    json!({ "id": id, "name": format!("Member {id}"), "link": "ssh", "state": state, "reason": reason })
}

/// What a read of the hub is refused with.
async fn refusal(hub: &Started, token: &str, method: &str, params: Json) -> Json {
    hub.rpc(token, method, params).await["error"]["code"].clone()
}

// ---------------------------------------------------------------- the fleet

#[test]
fn shows_each_members_counts_with_its_own_time_and_a_member_never_read_as_never() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 2), ("gpu-box", 1)]).await;
        for id in ["build-box", "gpu-box"] {
            assert_eq!(f.shown(id).await, bare(id, "never", "not-read-yet"));
        }
        let build = f.tick(0, "build-box", "current").await;
        let gpu = f.tick(0, "gpu-box", "current").await;
        assert_eq!(build["lastHeardAt"], json!("2026-12-11T12:00:00.000Z"));
        assert_eq!(build["release"], json!(RELEASE));
        assert_eq!(build.get("reason"), None);
        assert_eq!(build["overview"]["data"]["runs"]["value"]["total"], json!(2));
        assert_eq!(gpu["overview"]["data"]["runs"]["value"]["total"], json!(1));
        // When the member said it, by its own clock.
        assert_ne!(build["overview"]["asOf"], build["lastHeardAt"]);
        assert_eq!(build["overview"].get("context"), None);
        f.close().await;
    });
}

#[test]
fn keeps_a_member_that_stops_answering_as_stale_with_what_it_last_said() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 2)]).await;
        let mut heard = f.tick(0, "build-box", "current").await;
        f.member("build-box").daemon.close().await.unwrap();
        let stale = f.tick(HUB_IDLE_POLL_MS, "build-box", "stale").await;
        heard["state"] = json!("stale");
        heard["reason"] = json!("unreachable");
        assert_eq!(stale, heard);
        f.close().await;
    });
}

#[test]
fn keeps_the_held_packet_when_the_member_says_that_nothing_changed() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 1)]).await;
        let first = f.tick(0, "build-box", "current").await;
        f.clock.advance(HUB_IDLE_POLL_MS);
        let again = f.until("build-box", |member| member["lastHeardAt"] != first["lastHeardAt"]);
        let again = again.await;
        assert_eq!(again["state"], json!("current"));
        assert_eq!(again["overview"], first["overview"]);
        f.close().await;
    });
}

#[test]
fn drops_the_packet_at_once_when_the_member_revokes_the_credential() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 1)]).await;
        f.tick(0, "build-box", "current").await;
        f.revoke("build-box").await;
        let refused = f.tick(HUB_IDLE_POLL_MS, "build-box", "refused").await;
        assert_eq!(refused, bare("build-box", "refused", "credential-refused"));
        f.close().await;
    });
}

#[test]
fn refuses_a_member_that_is_not_enrolled_before_opening_anything() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 0)]).await;
        f.unenroll("build-box");
        let refused = f.tick(0, "build-box", "refused").await;
        assert_eq!(refused["reason"], json!("not-enrolled"));
        assert_eq!(f.wires.opened("build-box"), 0);
        f.close().await;
    });
}

#[test]
fn never_sends_the_credential_when_the_link_reaches_another_workspace() {
    run(async {
        let _flag = flag_on();
        let other = daemon_for(OTHER_WORKSPACE, 3, |_| {}).await;
        let f = Fleet::of(&[("build-box", 1)]).await;
        f.tick(0, "build-box", "current").await;
        f.wires.lead("build-box", &other);
        let changed = f.tick(HUB_IDLE_POLL_MS, "build-box", "identity-changed").await;
        assert_eq!(changed, bare("build-box", "identity-changed", "workspace-changed"));
        // The hub has the workspace prove itself first, and sent only the proven one its credential.
        assert!(f.member("build-box").credentials_seen.get() > 0);
        assert_eq!(other.credentials_seen.get(), 0);
        other.daemon.close().await.unwrap();
        f.close().await;
    });
}

#[test]
fn says_that_a_member_whose_dashboard_is_off_is_unsupported() {
    run(async {
        let off = only_features(&[]);
        let older = daemon_for(OTHER_WORKSPACE, 1, |_| {}).await;
        drop(off);
        let _flag = flag_on();
        let f = Fleet::of(&[("old-box", 0)]).await;
        f.enroll("old-box", &older, OTHER_WORKSPACE).await;
        f.wires.lead("old-box", &older);
        let member = f.tick(0, "old-box", "unsupported").await;
        assert_eq!(member["reason"], json!("no-dashboard"));
        assert_eq!(member.get("overview"), None);
        older.daemon.close().await.unwrap();
        f.close().await;
    });
}

#[test]
fn names_the_saved_members_only_while_a_restart_would_change_the_list() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 0), ("gpu-box", 0)]).await;
        let fleet = async |token: &str| f.hub.read(token, DashboardPacketKind::Fleet, json!({})).await;
        let matching = fleet(&f.token).await;
        assert_eq!(matching["data"].get("configuredMembers"), None);
        // Held for a while, so an open page does not read the file each time it asks.
        let save = |list| *f.saved.list.borrow_mut() = list;
        save(Some(vec!["build-box", "new-box", "new-box"]));
        assert_eq!(fleet(&f.token).await["data"].get("configuredMembers"), None);
        assert_eq!(f.saved.reads.get(), 1);
        f.clock.advance(HUB_CONFIGURED_FOR_MS);
        let changed = fleet(&f.token).await;
        assert_eq!(changed["data"]["configuredMembers"], json!(["build-box", "new-box"]));
        assert_ne!(changed["revision"], matching["revision"]);
        // What is read is still the list it started with.
        assert_eq!(
            changed["data"]["members"]
                .as_array()
                .unwrap()
                .iter()
                .map(|member| &member["id"])
                .collect::<Vec<_>>(),
            ["build-box", "gpu-box"]
        );
        // A caller that sees no member is not told what a restart would add.
        let scoped = fleet(&f.hub.restricted().await).await;
        assert_eq!(scoped["data"].get("configuredMembers"), None);
        // A file that cannot be read now says nothing, and does not fail the fleet.
        save(None);
        f.clock.advance(HUB_CONFIGURED_FOR_MS);
        assert_eq!(fleet(&f.token).await["data"].get("configuredMembers"), None);
        assert_eq!(f.saved.reads.get(), 3);
        // The same members in another order are another list, and so is none.
        for list in [vec!["gpu-box", "build-box"], vec![]] {
            save(Some(list.clone()));
            f.clock.advance(HUB_CONFIGURED_FOR_MS);
            assert_eq!(fleet(&f.token).await["data"]["configuredMembers"], json!(list));
        }
        f.close().await;
    });
}

#[test]
fn a_caller_restricted_by_scope_has_its_own_data_and_forbidden_for_every_member() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 2), ("gpu-box", 0)]).await;
        f.tick(0, "build-box", "current").await;
        f.tick(0, "gpu-box", "current").await;
        let scoped = f.hub.restricted().await;
        let fleet = f.hub.read(&scoped, DashboardPacketKind::Fleet, json!({})).await;
        let forbidden = json!([
            { "id": "build-box", "link": "ssh", "state": "forbidden", "reason": "scope-restricted" },
            { "id": "gpu-box", "link": "ssh", "state": "forbidden", "reason": "scope-restricted" },
        ]);
        assert_eq!(fleet["data"]["members"], forbidden);
        f.hub.read(&scoped, DashboardPacketKind::Overview, json!({})).await;
        f.close().await;
    });
}

#[test]
fn shows_a_part_of_a_members_overview_only_under_the_grant_it_needs_on_the_hub() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 2)]).await;
        f.tick(0, "build-box", "current").await;
        let runs_only = f.hub.caller(&[Permission::RunsRead]).await;
        let fleet = f.hub.read(&runs_only, DashboardPacketKind::Fleet, json!({})).await;
        let parts = &fleet["data"]["members"][0]["overview"]["data"];
        assert_eq!(parts["runs"]["state"], json!("ok"));
        assert_eq!(parts["agents"], json!({ "state": FORBIDDEN }));
        assert_eq!(parts["host"], json!({ "state": FORBIDDEN }));
        f.close().await;
    });
}

#[test]
fn never_sends_the_members_credential_workspace_principal_or_address_to_a_caller() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 1)]).await;
        f.tick(0, "build-box", "current").await;
        let mut answers = vec![f.hub.read(&f.token, DashboardPacketKind::Fleet, json!({})).await];
        for kind in [
            DashboardPacketKind::Runs,
            DashboardPacketKind::Attention,
            DashboardPacketKind::Agents,
        ] {
            let of_member = json!({ "daemon": "build-box" });
            answers.push(f.hub.read(&f.token, kind, of_member).await);
        }
        for (packet, answer) in answers.iter().enumerate() {
            for (what, secret) in f.secrets("build-box").iter().enumerate() {
                assert!(
                    !stringify(answer).contains(secret),
                    "secret {what} is in packet {packet}"
                );
            }
        }
        f.close().await;
    });
}

#[test]
fn starts_every_member_at_never_after_a_restart_and_reads_it_again() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 1)]).await;
        f.tick(0, "build-box", "current").await;
        f.hub.daemon.close().await.unwrap();
        let again = f.restarted().await;
        assert_eq!(again.shown("build-box").await["state"], json!("never"));
        let member = again.tick(0, "build-box", "current").await;
        assert_eq!(member["overview"]["data"]["runs"]["value"]["total"], json!(1));
        again.close().await;
    });
}

#[test]
fn only_a_hub_with_the_flag_on_says_so_and_offers_the_fleet() {
    run(async {
        let flag = flag_on();
        let f = Fleet::of(&[("build-box", 0)]).await;
        let alone = daemon_for(OTHER_WORKSPACE, 0, |_| {}).await;
        let of_alone = alone.caller(READS).await;
        drop(flag);
        let off = only_features(&[]);
        let unread = f.restarted().await;
        drop(off);

        let _flag = flag_on();
        let hello = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
        for (daemon, token, role) in [
            (&f.hub, &f.token, Some("hub")),
            (&alone, &of_alone, Some("standalone")),
            (&unread.hub, &unread.token, None),
        ] {
            let hub = role == Some("hub");
            let hello = daemon.rpc(token, "hello", hello.clone()).await;
            let methods = hello["result"]["methods"].as_array().unwrap();
            assert_eq!(methods.contains(&json!(DASHBOARD_FLEET_METHOD)), hub);
            assert_eq!(
                daemon.rpc(token, DASHBOARD_FLEET_METHOD, json!({})).await["ok"],
                json!(hub)
            );
            if let Some(role) = role {
                let session = daemon.read(token, DashboardPacketKind::Session, json!({})).await;
                assert_eq!(session["data"]["role"], json!(role));
            }
        }
        // It read no member either.
        unread.clock.advance(HUB_IDLE_POLL_MS);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(f.wires.opened("build-box"), 0);
        unread.hub.daemon.close().await.unwrap();
        alone.daemon.close().await.unwrap();
        f.close().await;
    });
}

// ---------------------------------------------------------------- a read relayed to one member

#[test]
fn answers_a_members_runs_as_the_hubs_own_packet_with_the_member_beside_it() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 2), ("gpu-box", 1)]).await;
        let read = |id: &'static str| {
            let hub = &f.hub;
            hub.read(&f.token, DashboardPacketKind::Runs, json!({ "daemon": id }))
        };
        let mut build = read("build-box").await;
        assert_eq!(build["context"]["workspaceId"], json!(HUB_WORKSPACE));
        assert!(build["member"].as_object_mut().unwrap().remove("asOf").is_some());
        assert_eq!(build["member"], json!({ "id": "build-box", "state": "current" }));
        // The member's own runs, as the hub's credential reads them there.
        let of_hub = f.credential("build-box");
        let member = f.member("build-box");
        let direct = member.read(&of_hub, DashboardPacketKind::Runs, json!({})).await;
        let runs = ids(&build["data"]["runs"]["value"], "runId");
        assert_eq!(runs.len(), 2);
        assert_eq!(runs, ids(&direct["data"]["runs"]["value"], "runId"));
        assert_ne!(build["revision"], direct["revision"]);
        assert_eq!(ids(&read("gpu-box").await["data"]["runs"]["value"], "runId").len(), 1);
        f.close().await;
    });
}

#[test]
fn pages_a_members_runs_under_a_cursor_of_the_hubs_for_this_caller_and_member() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 2), ("gpu-box", 2)]).await;
        let first = json!({ "daemon": "build-box", "limit": 1 });
        let first = f.hub.read(&f.token, DashboardPacketKind::Runs, first).await;
        let first = &first["data"]["runs"]["value"];
        assert_eq!(first["truncated"], json!(true));
        let cursor = &first["nextCursor"];
        let second = json!({ "daemon": "build-box", "limit": 1, "cursor": cursor });
        let second = f.hub.read(&f.token, DashboardPacketKind::Runs, second).await;
        let second = &second["data"]["runs"]["value"];
        assert_eq!(second["restartRequired"], json!(false));
        assert_eq!([ids(first, "runId").len(), ids(second, "runId").len()], [1, 1]);
        assert_ne!(ids(first, "runId"), ids(second, "runId"));

        let of_hub = f.credential("build-box");
        let member = f.member("build-box");
        let direct = member
            .read(&of_hub, DashboardPacketKind::Runs, json!({ "limit": 1 }))
            .await;
        let members_own = &direct["data"]["runs"]["value"]["nextCursor"];
        let another = f.hub.caller(READS).await;
        for (token, daemon, cursor) in [
            (&f.token, "build-box", members_own),
            (&f.token, "gpu-box", cursor),
            (&another, "build-box", cursor),
        ] {
            assert!(cursor.is_string());
            let params = json!({ "daemon": daemon, "limit": 1, "cursor": cursor });
            let page = f.hub.read(token, DashboardPacketKind::Runs, params).await;
            let restart = json!({ "items": [], "nextCursor": null, "truncated": false, "restartRequired": true });
            assert_eq!(page["data"]["runs"]["value"], restart);
        }
        f.close().await;
    });
}

#[test]
fn answers_a_members_run_attention_and_agents_and_a_run_it_does_not_have_as_not_found() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 2)]).await;
        let of_member = json!({ "daemon": "build-box" });
        let read = |kind, params| f.hub.read(&f.token, kind, params);
        let runs = read(DashboardPacketKind::Runs, of_member.clone()).await;
        let run_id = &ids(&runs["data"]["runs"]["value"], "runId")[0];
        let params = json!({ "daemon": "build-box", "runId": run_id });
        let run = read(DashboardPacketKind::Run, params).await;
        assert_eq!(run["member"]["state"], json!("current"));
        assert_eq!(run["data"]["run"]["value"]["runId"], json!(run_id));
        let attention = read(DashboardPacketKind::Attention, of_member.clone()).await;
        assert_eq!(attention["data"]["attention"]["value"]["waiting"], json!(2));
        let agents = read(DashboardPacketKind::Agents, of_member).await;
        assert_eq!(ids(&agents["data"]["agents"]["value"], "agentId"), ["builder"]);

        let missing = json!({ "daemon": "build-box", "runId": "no-such-run" });
        let method = method_of(DashboardPacketKind::Run);
        assert_eq!(refusal(&f.hub, &f.token, method, missing).await, json!("RUN_NOT_FOUND"));
        f.close().await;
    });
}

#[test]
fn a_caller_restricted_by_scope_is_forbidden_any_member_and_the_member_is_asked_nothing() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 2)]).await;
        let scoped = f.hub.restricted().await;
        for id in ["build-box", "no-such-member"] {
            for (kind, parts) in [
                (DashboardPacketKind::Runs, &["runs"][..]),
                (DashboardPacketKind::Agents, &["agents", "sessions", "liveSessions"]),
            ] {
                let packet = f.hub.read(&scoped, kind, json!({ "daemon": id })).await;
                let member = json!({ "id": id, "state": FORBIDDEN, "reason": "scope-restricted" });
                assert_eq!(packet["member"], member);
                let parts: Vec<_> = parts
                    .iter()
                    .map(|part| (*part, json!({ "state": FORBIDDEN })))
                    .collect();
                assert_eq!(packet["data"], parts.into_iter().collect::<Json>());
            }
        }
        assert_eq!(f.wires.opened("build-box"), 0);
        f.close().await;
    });
}

#[test]
fn shows_each_part_of_a_members_answer_only_under_its_grant_on_the_hub() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 1)]).await;
        let agents_only = f.hub.caller(&[Permission::AgentsRead]).await;
        let read = |kind| f.hub.read(&agents_only, kind, json!({ "daemon": "build-box" }));
        let agents = read(DashboardPacketKind::Agents).await;
        assert_eq!(agents["data"]["agents"]["state"], json!("ok"));
        assert_eq!(agents["data"]["sessions"]["state"], json!("ok"));
        assert_eq!(agents["data"]["liveSessions"], json!({ "state": FORBIDDEN }));
        let runs = read(DashboardPacketKind::Runs).await;
        assert_eq!(runs["data"]["runs"], json!({ "state": FORBIDDEN }));
        f.close().await;
    });
}

#[test]
fn says_that_a_member_it_could_not_read_is_unavailable_with_the_fleets_word() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 1)]).await;
        let read = |kind| f.hub.read(&f.token, kind, json!({ "daemon": "build-box" }));
        let failed = json!({ "state": "unavailable", "reason": "failed" });
        f.revoke("build-box").await;
        let refused = read(DashboardPacketKind::Runs).await;
        let member = json!({ "id": "build-box", "state": "unavailable", "reason": "credential-refused" });
        assert_eq!(refused["member"], member);
        assert_eq!(refused["data"], json!({ "runs": failed }));
        f.member("build-box").daemon.close().await.unwrap();
        let down = read(DashboardPacketKind::Agents).await;
        let member = json!({ "id": "build-box", "state": "unavailable", "reason": "unreachable" });
        assert_eq!(down["member"], member);
        let parts = json!({ "agents": failed, "sessions": failed, "liveSessions": failed });
        assert_eq!(down["data"], parts);
        f.close().await;
    });
}

#[test]
fn refuses_an_unknown_member_a_param_the_read_does_not_take_and_a_standalone_daemon() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 1)]).await;
        let runs = method_of(DashboardPacketKind::Runs);
        let unsupported = json!("NOT_SUPPORTED");
        let unknown = json!({ "daemon": "no-such-member" });
        assert_eq!(refusal(&f.hub, &f.token, runs, unknown).await, unsupported);
        for (name, value) in [
            ("method", json!("runs.cancel")),
            ("relay", json!("runs.cancel")),
            ("params", json!({})),
        ] {
            let mut params = json!({ "daemon": "build-box" });
            params[name] = value;
            assert_eq!(refusal(&f.hub, &f.token, runs, params).await, json!("PROTOCOL_MESSAGE"));
        }
        assert_eq!(f.wires.opened("build-box"), 0);

        let alone = daemon_for(OTHER_WORKSPACE, 1, |_| {}).await;
        let token = alone.caller(READS).await;
        for (kind, params) in [
            (DashboardPacketKind::Runs, json!({ "daemon": "build-box" })),
            (DashboardPacketKind::Attention, json!({ "daemon": "build-box" })),
            (DashboardPacketKind::Agents, json!({ "daemon": "build-box" })),
            (DashboardPacketKind::Run, json!({ "daemon": "x", "runId": "r" })),
        ] {
            assert_eq!(refusal(&alone, &token, method_of(kind), params).await, unsupported);
        }
        alone.daemon.close().await.unwrap();
        f.close().await;
    });
}

// ---------------------------------------------------------------- on the socket

#[test]
fn an_open_watch_is_told_when_a_member_is_read_and_speeds_the_reads_up() {
    run(async {
        let _flag = flag_on();
        let f = Fleet::of(&[("build-box", 1)]).await;
        let mut watch = Client::open_as(&f.hub.daemon, &f.token).await;
        let watched = watch.call(DASHBOARD_WATCH_METHOD, json!({})).await;
        let collections = json!(["overview", "runs", "attention", "agents", "fleet", "session"]);
        assert_eq!(watched["result"]["collections"], collections);
        f.clock.advance(0);
        let told = watch.wait_for(DASHBOARD_INVALIDATED, 1).await.remove(0);
        assert_eq!(
            told,
            json!({ "collection": "fleet", "reason": "changed", "daemon": "build-box" })
        );
        let first = f.tick(0, "build-box", "current").await;
        // Read again at the interval of a watched fleet, not of an idle one.
        f.clock.advance(HUB_WATCHED_POLL_MS);
        f.until("build-box", |member| member["lastHeardAt"] != first["lastHeardAt"])
            .await;
        f.close().await;
    });
}
