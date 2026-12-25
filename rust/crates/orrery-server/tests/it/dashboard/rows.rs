//! `packages/daemon/test/dashboard-reads-2005.test.ts`: `dashboard.runs`, `dashboard.run`,
//! `dashboard.attention` and `dashboard.agents` on a running daemon. For six kinds of caller every row is
//! one that caller's own direct read returns, a run outside its scope answers the not-found of a run that
//! does not exist, a cursor does not outlive the daemon that sealed it, and a caller past the read limit
//! is refused without touching another.

use std::collections::HashSet;

use futures_util::future::join_all;
use orrery_auth::principal::{Permission, PresetName, RunScope};
use orrery_base::{Json, json};
use orrery_protocol::{
    DASHBOARD_ATTENTION_METHOD, DASHBOARD_RATE_LIMIT_DETAILS_SCHEMA, DASHBOARD_READS_PER_MINUTE, DASHBOARD_RUN_METHOD,
    DASHBOARD_RUNS_METHOD, DASHBOARD_SESSION_METHOD, DISPLAY_STATUSES,
};
use orrery_store::LeaseRequest;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use super::flag_on;
use super::reads_fixture::{
    Boot, HOST, Kept, Live, MISSING, Populated, column, forbidden, live, ok, origin, populated, rows, text, unchanged,
};
use crate::support::run;

/// The body of a refused `dashboard.run`, with the run's id taken out.
async fn not_found(h: &Live, token: &str, run_id: &str) -> String {
    let answered = h.rpc(token, DASHBOARD_RUN_METHOD, json!({ "runId": run_id })).await;
    assert_eq!(answered.json()["error"]["code"], "RUN_NOT_FOUND");
    String::from_utf8(answered.body.to_vec())
        .unwrap()
        .replace(run_id, "<run>")
}

/// The row of `dashboard.runs` for `run_id`.
async fn row(h: &Live, token: &str, run_id: &str) -> Json {
    let rows = h.every(token, "runs", json!({}), 100).await;
    rows.into_iter().find(|row| row["runId"] == run_id).expect("a row")
}

// ---------------------------------------------------------------- every row is the caller's own read

#[test]
fn runs_are_the_rows_of_each_callers_own_runs_list_in_its_order_for_every_status() {
    run(async {
        let _flag = flag_on();
        let h = populated().await;
        let mut seen = Vec::new();
        for (name, token) in h.callers() {
            let own = h
                .result(token, "runs.list", json!({ "operations": true, "limit": 500 }))
                .await;
            let own = own["runs"].as_array().unwrap();
            let rows = h.every(token, "runs", json!({}), 3).await;
            assert_eq!(column(&rows, "runId"), column(own, "id"), "{name}");
            for (row, run) in rows.iter().zip(own) {
                assert_includes(
                    row,
                    json!({
                        "workflowId": run["workflowId"],
                        "status": run["status"],
                        "title": run["name"],
                        "createdAt": run["createdAt"],
                        "updatedAt": run["operations"]["lastActivityAt"],
                        "observedSeq": run["operations"]["lastSeq"],
                        "steps": [],
                        "artifacts": [],
                        "detailCompleteness": { "steps": "omitted", "artifacts": "omitted" },
                    }),
                );
                assert_eq!(row.get("parentRunId"), run.get("parentRunId"));
                assert_eq!(row["failure"]["code"], run["error"]["code"]);
            }
            for status in DISPLAY_STATUSES {
                let only = json!({ "status": [status] });
                let filtered = h.every(token, "runs", only.clone(), 3).await;
                assert_eq!(
                    column(&filtered, "runId"),
                    h.listed(token, only).await,
                    "{name} {status}"
                );
            }
            let two = h
                .every(token, "runs", json!({ "status": ["failed", "waiting"] }), 100)
                .await;
            let own = h.listed(token, json!({ "status": ["waiting", "failed"] })).await;
            assert_eq!(column(&two, "runId"), own, "{name}");
            seen.push(rows.len());
        }
        // The six callers really see different stores.
        assert_eq!(seen, [10, 10, 10, 3, 1, 3]);
        h.close().await;
    });
}

#[test]
fn a_run_is_each_callers_own_runs_get_or_the_one_not_found() {
    run(async {
        let _flag = flag_on();
        let h = populated().await;
        let everything = h.listed(h.token("owner"), json!({})).await;
        let mut hidden = Vec::new();
        for (name, token) in h.callers() {
            let missing = not_found(&h, token, MISSING).await;
            let mut refused = 0;
            for run_id in &everything {
                let params = json!({ "runId": run_id, "operations": true });
                let own = h.rpc(token, "runs.get", params).await.json();
                if own["ok"] == false {
                    // Not this caller's: byte for byte the answer for a run that does not exist.
                    refused += 1;
                    assert_eq!(not_found(&h, token, text(run_id)).await, missing, "{name}");
                    continue;
                }
                is_the_run_of(&h, token, &own["result"]).await;
            }
            hidden.push(refused);
        }
        assert_eq!(hidden, [0, 0, 0, 7, 9, 7]);
        h.close().await;
    });
}

/// `dashboard.run` says what the caller's own `runs.get` and `inputs.list` say of the run.
async fn is_the_run_of(h: &Live, token: &str, own: &Json) {
    let run_id = &own["run"]["id"];
    let data = h.data(token, "run", json!({ "runId": run_id })).await;
    let run = ok(&data["run"]);
    assert_includes(
        run,
        json!({
            "runId": run_id,
            "workflowId": own["run"]["workflowId"],
            "status": own["run"]["status"],
            "title": own["run"]["name"],
            "observedSeq": own["lastSeq"],
            "detailCompleteness": { "steps": "complete", "artifacts": "omitted" },
        }),
    );
    let (steps, direct) = (run["steps"].as_array().unwrap(), own["steps"].as_array().unwrap());
    assert_eq!(column(steps, "stepRunId"), column(direct, "id"));
    for field in ["nodeId", "nodeType", "status", "attempt"] {
        assert_eq!(column(steps, field), column(direct, field));
    }
    let asks = h.result(token, "inputs.list", json!({ "runId": run_id })).await;
    let attention = ok(&data["attention"]);
    let asked = column(asks["inputs"].as_array().unwrap(), "id");
    assert_eq!(column(rows(attention), "requestId"), asked);
    assert_eq!(attention["completeness"], "complete");
}

#[test]
fn attention_is_each_callers_own_open_inputs_its_waiting_count_and_then_its_failed_runs() {
    run(async {
        let _flag = flag_on();
        let h = populated().await;
        for (name, token) in h.callers() {
            let asks = h.result(token, "inputs.list", json!({})).await;
            let own = asks["inputs"].as_array().unwrap();
            let failed = json!({ "status": ["failed"], "limit": 500 });
            let failed = h.result(token, "runs.list", failed).await;
            let failed = failed["runs"].as_array().unwrap();
            let pages = h.pages(token, "attention", json!({}), 2).await;
            assert!(pages.iter().all(|page| page["waiting"] == asks["waiting"]), "{name}");
            let items: Vec<Json> = pages.iter().flat_map(rows).cloned().collect();

            // Asks first, then failures: never one after the other kind began.
            assert_eq!(items.len(), own.len() + failed.len(), "{name}");
            let (gates, failures) = items.split_at(own.len());
            for (item, ask) in gates.iter().zip(own) {
                assert_includes(
                    item,
                    json!({
                        "requestId": ask["id"],
                        "runId": ask["runId"],
                        "stepRunId": ask["stepRunId"],
                        "nodeId": ask["nodeId"],
                        "source": "gate",
                        "lifetime": "durable",
                        "state": "pending",
                        "owner": "available",
                        "summary": ask["runName"],
                        "openedAt": ask["requestedAt"],
                        "evidence": { "completeness": "omitted", "artifactIds": [] },
                    }),
                );
            }
            for (item, run) in failures.iter().zip(failed) {
                let code = &run["error"]["code"];
                assert_includes(item, json!({ "source": "failure", "runId": run["id"] }));
                assert_eq!(item["failure"]["code"], *code, "{name}");
            }
            // One page at the largest size holds the same rows.
            assert_eq!(h.every(token, "attention", json!({}), 100).await, items, "{name}");
        }
        h.close().await;
    });
}

#[test]
fn agents_are_the_health_and_slots_of_agents_list_or_forbidden() {
    run(async {
        let _flag = flag_on();
        let h = populated().await;
        for (name, token) in h.callers() {
            let own = h.rpc(token, "agents.list", json!({})).await.json();
            let data = h.data(token, "agents", json!({})).await;
            let slots = &h.hello(token).await["sessionSlots"];
            // No cap is configured, so none is stated.
            let sessions = json!({ "inUse": slots["inUse"], "queued": slots["queued"] });
            assert_eq!(*ok(&data["sessions"]), sessions, "{name}");
            let may_read = ["owner", "operator", "viewer"].contains(&name);
            assert_eq!(own["ok"], may_read, "{name}");
            if may_read {
                are_the_agents_of(&own["result"], &data);
            } else {
                assert_eq!(own["error"]["code"], "AUTH_FORBIDDEN");
                assert_eq!(data["agents"], forbidden());
            }
            is_at_work(&h, token, may_read, ok(&data["liveSessions"])).await;
        }
        h.close().await;
    });
}

fn are_the_agents_of(own: &Json, data: &Json) {
    let (page, listed) = (ok(&data["agents"]), own["agents"].as_array().unwrap());
    assert_eq!(page["completeness"], "complete");
    let agents = rows(page);
    assert_eq!(column(agents, "agentId"), column(listed, "id"));
    assert_eq!(column(agents, "health"), column(listed, "state"));
    for field in ["hostId", "roles", "kind", "lastHandshakeAt"] {
        assert_eq!(column(agents, field), column(listed, field));
    }
    assert_eq!(column(agents, "health"), ["ok", "down", "unknown"]);
    // None holds a session, and no cap is configured for one.
    assert_eq!(own["sessionSlots"]["inUse"]["agents"], json!({}));
    assert_eq!(own["sessionSlots"]["limits"]["agents"], json!({}));
    assert!(agents.iter().all(|agent| agent["sessions"] == json!({ "inUse": 0 })));
    assert_includes(
        &agents[0],
        json!({ "name": "Builder", "rolesCompleteness": "complete" }),
    );
    // The failure is the code the list records, and none of the text beside it.
    assert_eq!(listed[1]["lastError"]["code"], "INTERNAL");
    assert_eq!(agents[1]["failure"], json!({ "code": "INTERNAL" }));
    assert_eq!(agents[0].get("failure"), None);
    // The slots part agrees with the list's own summary of them.
    let slots = &own["sessionSlots"];
    let summary = json!({ "inUse": slots["inUse"]["total"], "queued": slots["queued"] });
    assert_eq!(*ok(&data["sessions"]), summary);
}

/// A step in progress on an agent is listed only to a caller whose own runs include its run.
async fn is_at_work(h: &Populated, token: &str, names_hosts: bool, live_sessions: &Json) {
    let mut expected = Vec::new();
    if h.listed(token, json!({}))
        .await
        .contains(&h.working.run_id.as_str().into())
    {
        // The host is named only to a caller whose own agents.list names it.
        let agent = match names_hosts {
            true => json!({ "agentId": "builder", "hostId": HOST }),
            false => json!({ "agentId": "builder" }),
        };
        expected.push(json!({
            "agent": agent,
            "runId": h.working.run_id,
            "stepRunId": h.working.step_run_id,
            "nodeId": "gate",
            "status": "waiting",
            "since": h.working.requested_at,
        }));
    }
    assert_eq!(*live_sessions, json!({ "items": expected, "completeness": "complete" }));
}

#[test]
fn each_part_a_caller_lacks_is_forbidden_and_no_denial_is_audited() {
    run(async {
        let _flag = flag_on();
        let h = populated().await;
        let probe = h
            .grant("probe", &[Permission::HostTelemetryRead], RunScope::Owned)
            .await;
        let agents_only = h.grant("agents-only", &[Permission::AgentsRead], RunScope::All).await;
        for kind in ["runs", "attention"] {
            assert_eq!(h.data(&probe, kind, json!({})).await[kind], forbidden());
        }
        let agents = h.data(&probe, "agents", json!({})).await;
        assert_eq!([&agents["agents"], &agents["liveSessions"]], [&forbidden(); 2]);
        ok(&agents["sessions"]);
        // Without the grant the answer is the same for a run that exists and one that does not.
        for run_id in [h.working.run_id.as_str(), MISSING] {
            let run = h.data(&probe, "run", json!({ "runId": run_id })).await;
            assert_eq!(run, json!({ "run": forbidden(), "attention": forbidden() }));
        }
        let agents = h.data(&agents_only, "agents", json!({})).await;
        ok(&agents["agents"]);
        assert_eq!(agents["liveSessions"], forbidden());
        assert_eq!(h.denials(), 0);
        // The same caller is refused, and audited, when it makes the read itself.
        assert_eq!(h.refused(&probe, "runs.list", json!({})).await, "AUTH_FORBIDDEN");
        assert_eq!(h.denials(), 1);
        h.close().await;
    });
}

#[test]
fn a_run_row_names_the_agents_host_only_to_a_caller_whose_own_agents_list_does() {
    run(async {
        let _flag = flag_on();
        let h = populated().await;
        let step =
            |agent: Json| json!({ "agent": agent, "waitingOn": "human-input", "waitingSince": h.working.requested_at });
        let seen = row(&h, h.token("viewer"), &h.working.run_id).await;
        let with_host = json!({ "agentId": "builder", "hostId": HOST });
        assert_eq!(seen["currentStep"], step(with_host.clone()));
        // The client reads its own run and its agent, and may not read agents: no host.
        let client = h.token("client");
        let without = json!({ "agentId": "builder" });
        assert_eq!(
            row(&h, client, &h.working.run_id).await["currentStep"],
            step(without.clone())
        );
        // The detail names the step, and the ask names the host the ask itself carries.
        let detail = h.data(client, "run", json!({ "runId": h.working.run_id })).await;
        let mut at = step(without);
        at["stepRunId"] = h.working.step_run_id.as_str().into();
        at["nodeId"] = "gate".into();
        assert_eq!(ok(&detail["run"])["currentStep"], at);
        assert_eq!(rows(ok(&detail["attention"]))[0]["agent"], with_host);
        h.close().await;
    });
}

#[test]
fn a_delegated_run_names_the_daemon_that_delegated_it_and_no_parent_run() {
    run(async {
        let _flag = flag_on();
        let h = populated().await;
        let viewer = h.token("viewer");
        let direct = h.result(viewer, "runs.get", json!({ "runId": h.delegated })).await;
        assert_eq!(direct["run"]["origin"], origin());
        for listed in h.every(viewer, "runs", json!({}), 100).await {
            let expected = (listed["runId"] == h.delegated.as_str()).then(origin);
            assert_eq!(listed.get("delegatedBy"), expected.as_ref());
            assert_eq!(listed.get("parentRunId"), None);
        }
        let detail = h.data(viewer, "run", json!({ "runId": h.delegated })).await;
        assert_eq!(ok(&detail["run"])["delegatedBy"], origin());
        // Nobody owns it, so a caller limited to its own runs is not told it exists.
        let own = h.every(h.token("client"), "runs", json!({}), 100).await;
        assert!(own.iter().all(|row| row.get("delegatedBy").is_none()));
        h.close().await;
    });
}

#[test]
fn a_dry_run_which_no_list_here_shows_answers_the_one_not_found() {
    run(async {
        let _flag = flag_on();
        let h = populated().await;
        let owner = h.token("owner");
        let created = json!({
            "workflowId": "gated",
            "workflowVersion": "1",
            "workspace": { "hostId": "local", "cwd": "/tmp" },
            "vars": {},
            "dryRun": { "definitionRevision": "a", "fixtures": "b", "capabilities": "c" },
        });
        h.append("run.created", "run_simulated", created).await;
        // The owner's own read answers it, and the dashboard does not.
        let direct = h.result(owner, "runs.get", json!({ "runId": "run_simulated" })).await;
        assert_eq!(direct["run"]["dryRun"]["definitionRevision"], "a");
        let listed = h.every(owner, "runs", json!({}), 100).await;
        assert!(!column(&listed, "runId").contains(&"run_simulated".into()));
        let missing = not_found(&h, owner, MISSING).await;
        assert_eq!(not_found(&h, owner, "run_simulated").await, missing);
        h.close().await;
    });
}

// ---------------------------------------------------------------- bounds and cursors

#[test]
fn a_page_holds_a_hundred_rows_at_most_fifty_by_default_and_says_truncated() {
    run(async {
        let _flag = flag_on();
        let h = live().await;
        let viewer = h.issue("viewer", PresetName::Viewer).await;
        for _ in 0..104 {
            h.left("gated").await;
        }
        let page = async |kind: &str, params: Json| ok(&h.data(&viewer, kind, params).await[kind]).clone();
        let by_default = page("runs", json!({})).await;
        assert_eq!(rows(&by_default).len(), 50);
        assert_includes(&by_default, json!({ "truncated": true, "restartRequired": false }));
        let largest = page("runs", json!({ "limit": 100 })).await;
        assert_eq!(rows(&largest).len(), 100);
        assert_eq!(largest["truncated"], true);
        let next = json!({ "limit": 100, "cursor": largest["nextCursor"] });
        let rest = page("runs", next).await;
        assert_eq!(rows(&rest).len(), 4);
        assert_includes(&rest, json!({ "truncated": false, "nextCursor": null }));
        let ids: HashSet<&str> = rows(&largest)
            .iter()
            .chain(rows(&rest))
            .map(|row| text(&row["runId"]))
            .collect();
        assert_eq!(ids.len(), 104);
        // 104 open gates: that page is bounded the same way, and the count is not the page's.
        let attention = page("attention", json!({ "limit": 100 })).await;
        assert_eq!(rows(&attention).len(), 100);
        assert_includes(
            &attention,
            json!({ "waiting": 104, "truncated": true, "restartRequired": false }),
        );
        for (method, params) in [
            (DASHBOARD_RUNS_METHOD, json!({ "limit": 101 })),
            (DASHBOARD_RUNS_METHOD, json!({ "limit": 0 })),
            (DASHBOARD_RUNS_METHOD, json!({ "status": [] })),
            (DASHBOARD_RUNS_METHOD, json!({ "status": ["ninth"] })),
            (DASHBOARD_RUNS_METHOD, json!({ "cursor": "" })),
            (DASHBOARD_ATTENTION_METHOD, json!({ "limit": 101 })),
        ] {
            assert_eq!(h.refused(&viewer, method, params).await, "PROTOCOL_MESSAGE");
        }
        h.close().await;
    });
}

/// The page that says to begin again.
fn restart() -> Json {
    json!({ "items": [], "nextCursor": null, "truncated": false, "restartRequired": true })
}

#[test]
fn a_cursor_from_before_a_restart_answers_restart_required_over_the_same_store_and_credential() {
    run(async {
        let _flag = flag_on();
        let kept = Kept::default();
        let boot = || Boot {
            kept: kept.clone(),
            ..Boot::default()
        };
        let page = async |h: &Live, viewer: &str, kind: &str, cursor: Option<&Json>| {
            let mut params = json!({ "limit": 2 });
            if let Some(cursor) = cursor {
                params["cursor"] = cursor.clone();
            }
            ok(&h.data(viewer, kind, params).await[kind]).clone()
        };
        let before = Live::start(boot()).await;
        let viewer = before.issue("viewer", PresetName::Viewer).await;
        for _ in 0..5 {
            before.left("gated").await;
        }
        let runs = page(&before, &viewer, "runs", None).await;
        let attention = page(&before, &viewer, "attention", None).await;
        // The cursor continues its page on the daemon that sealed it.
        let next = page(&before, &viewer, "runs", Some(&runs["nextCursor"])).await;
        assert_eq!((rows(&next).len(), &next["restartRequired"]), (2, &json!(false)));
        before.close().await;

        let after = Live::start(boot()).await;
        let cursor = Some(&runs["nextCursor"]);
        assert_eq!(page(&after, &viewer, "runs", cursor).await, restart());
        let mut waiting = restart();
        waiting["waiting"] = 5.into();
        let cursor = Some(&attention["nextCursor"]);
        assert_eq!(page(&after, &viewer, "attention", cursor).await, waiting);
        // Page one, read again, is the same rows.
        let again = page(&after, &viewer, "runs", None).await;
        assert_eq!(again["items"], runs["items"]);
        after.close().await;
    });
}

#[test]
fn a_cursor_of_another_caller_or_filter_and_one_that_was_altered_answer_restart_required() {
    run(async {
        let _flag = flag_on();
        let h = live().await;
        let viewer = h.issue("viewer", PresetName::Viewer).await;
        let owner = h.issue("owner", PresetName::Owner).await;
        for _ in 0..4 {
            h.left("gated").await;
        }
        let read = async |token: &str, params: Json| ok(&h.data(token, "runs", params).await["runs"]).clone();
        let filter = json!(["waiting"]);
        let first = read(&viewer, json!({ "limit": 2, "status": filter })).await;
        let cursor = text(&first["nextCursor"]);
        let next = json!({ "limit": 2, "status": filter, "cursor": cursor });
        assert_eq!(read(&viewer, next.clone()).await["restartRequired"], false);
        assert_eq!(read(&owner, next).await, restart());
        for params in [
            json!({ "cursor": cursor }),
            json!({ "cursor": cursor, "status": ["waiting", "failed"] }),
            json!({ "cursor": format!("{cursor}x"), "status": filter }),
            json!({ "cursor": format!("x{cursor}"), "status": filter }),
            json!({ "cursor": "not.a.cursor", "status": filter }),
        ] {
            let mut params = params;
            params["limit"] = 2.into();
            assert_eq!(read(&viewer, params.clone()).await, restart(), "{params}");
        }
        // A runs cursor is not an attention cursor.
        let attention = h.data(&viewer, "attention", json!({ "cursor": cursor })).await;
        assert_includes(
            ok(&attention["attention"]),
            json!({ "items": [], "restartRequired": true, "waiting": 4 }),
        );
        h.close().await;
    });
}

// ---------------------------------------------------------------- since, with a clock the test moves

#[test]
fn a_revision_stands_while_only_the_clock_moves_and_not_when_a_lease_lapses_with_no_new_event() {
    run(async {
        let _flag = flag_on();
        let h = live().await;
        let owner = h.issue("owner", PresetName::Owner).await;
        let viewer = h.issue("viewer", PresetName::Viewer).await;
        let run_id = h.launch(&owner, "gated").await;
        // Another process resumed the run and holds its lease: it is running for as long as that lasts.
        h.append("run.resumed", &run_id, json!({})).await;
        let lease = LeaseRequest {
            resource: format!("run:{run_id}"),
            holder: "another-process".to_owned(),
            ttl_ms: Some(60_000),
            note: None,
        };
        h.kept.stores.leases.acquire(lease).await.unwrap();
        let of_run = json!({ "runId": run_id });
        let list = h.packet(&viewer, "runs", json!({})).await;
        let detail = h.packet(&viewer, "run", of_run.clone()).await;
        let listed = rows(ok(&list["data"]["runs"]))[0].clone();
        assert_includes(&listed, json!({ "runId": run_id, "status": "running" }));

        for elapsed in [1, 30_000, 29_998] {
            h.kept.clock.advance(elapsed);
            let again = h.packet(&viewer, "runs", json!({ "since": list["revision"] })).await;
            assert!(unchanged(&again), "after {elapsed} ms");
            assert_eq!(again["revision"], list["revision"]);
            assert!(h.stands(&viewer, "run", of_run.clone(), &detail["revision"]).await);
        }

        // The lease's last millisecond passes. Nothing was appended: the status is a read's.
        h.kept.clock.advance(2);
        let stale = json!({ "runId": run_id, "status": "stale", "observedSeq": listed["observedSeq"] });
        let second = h.packet(&viewer, "runs", json!({ "since": list["revision"] })).await;
        assert_ne!(second["revision"], list["revision"]);
        assert_includes(ok(&second["data"]["runs"]), json!({ "items": [stale] }));
        let since = json!({ "runId": run_id, "since": detail["revision"] });
        let second_detail = h.packet(&viewer, "run", since).await;
        assert_includes(ok(&second_detail["data"]["run"]), stale);
        // And it holds from there, however long the clock runs.
        h.kept.clock.advance(3_600_000);
        assert!(h.stands(&viewer, "runs", json!({}), &second["revision"]).await);
        h.close().await;
    });
}

#[test]
fn a_revision_moves_when_a_row_changes_and_never_matches_another_page_or_caller() {
    run(async {
        let _flag = flag_on();
        let h = live().await;
        let owner = h.issue("owner", PresetName::Owner).await;
        let viewer = h.issue("viewer", PresetName::Viewer).await;
        let run_id = h.launch(&owner, "gated").await;
        h.launch(&owner, "gated").await;
        let revision = async |kind| h.packet(&viewer, kind, json!({})).await["revision"].clone();
        let (runs, attention, agents) = (
            revision("runs").await,
            revision("attention").await,
            revision("agents").await,
        );
        let stands = async |kind, held| h.stands(&viewer, kind, json!({}), held).await;
        assert!(stands("runs", &runs).await);
        assert!(stands("attention", &attention).await);
        assert!(stands("agents", &agents).await);
        // The same rows under other parameters, or for another principal, are another packet.
        assert!(!h.stands(&viewer, "runs", json!({ "limit": 2 }), &runs).await);
        assert!(!h.stands(&viewer, "runs", json!({ "status": ["waiting"] }), &runs).await);
        assert!(!h.stands(&owner, "runs", json!({}), &runs).await);
        assert!(!stands("attention", &runs).await);

        h.answer(&owner, &run_id, "hold").await;
        assert!(!stands("runs", &runs).await);
        assert!(!stands("attention", &attention).await);
        // No agent changed.
        assert!(stands("agents", &agents).await);
        h.health().record_handshake("spare", 4);
        assert!(!stands("agents", &agents).await);
        h.close().await;
    });
}

// ---------------------------------------------------------------- the read limit

#[test]
fn a_caller_past_120_reads_a_minute_gets_the_typed_refusal_and_every_other_is_left_alone() {
    run(async {
        let _flag = flag_on();
        let h = live().await;
        let busy = h.issue("busy", PresetName::Viewer).await;
        let quiet = h.issue("quiet", PresetName::Viewer).await;
        h.left("gated").await;
        // More than a minute's worth at once, across every method: they share one limit.
        let methods = ["session", "runs", "attention", "agents"];
        let limit = usize::try_from(DASHBOARD_READS_PER_MINUTE).unwrap();
        let burst = (0..limit + 30).map(|index| {
            let (h, busy) = (&h, &busy);
            async move {
                let method = format!("dashboard.{}", methods[index % methods.len()]);
                h.rpc(busy, &method, json!({})).await
            }
        });
        let replies = join_all(burst).await;
        let refused: Vec<_> = replies.iter().filter(|reply| reply.json()["ok"] == false).collect();
        // A few are earned back while the burst is served; never thirty.
        let answered = replies.len() - refused.len();
        assert!((limit..limit + 15).contains(&answered), "{answered}");
        for reply in refused {
            assert_eq!(reply.status, 200);
            let error = &reply.json()["error"];
            assert_eq!(
                (&error["code"], &error["details"]["retryable"]),
                (&json!("RATE_LIMITED"), &json!(true))
            );
            assert!(DASHBOARD_RATE_LIMIT_DETAILS_SCHEMA.accepts(&error["details"]));
            let after = error["details"]["retryAfterMs"].as_i64().unwrap();
            assert!((1..=500).contains(&after), "{after}");
        }
        // The refused caller's next read is refused too, whichever method it is: once it is told that it
        // earns one a good while from now, it asks for a run at once.
        let spent = async || {
            let answer = h.rpc(&busy, DASHBOARD_SESSION_METHOD, json!({})).await.json();
            let after = answer["error"]["details"]["retryAfterMs"].as_i64();
            after.is_some_and(|after| after > 250)
        };
        while !spent().await {}
        let next = json!({ "runId": MISSING });
        assert_eq!(h.refused(&busy, DASHBOARD_RUN_METHOD, next).await, "RATE_LIMITED");
        // Another credential of the same preset reads as if nothing had happened.
        for kind in ["session", "overview", "runs", "attention", "agents"] {
            h.packet(&quiet, kind, json!({})).await;
        }
        // The limit is the dashboard's: the busy caller's own direct reads are not counted or refused.
        h.result(&busy, "runs.list", json!({})).await;
        // A refusal is not an authorization event.
        assert_eq!(h.denials(), 0);
        h.close().await;
    });
}
