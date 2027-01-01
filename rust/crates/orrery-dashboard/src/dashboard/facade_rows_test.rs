//! packages/daemon/test/dashboard-facade-2005.test.ts: the dashboard's row reads over a scripted
//! source. What the facade and the projections themselves decide: each part's grant before its read,
//! the fields kept of a read, the bounds of a reply and where its next page starts, a cursor's
//! binding, the revision, the last check of the caller, and the read limit. (The bucket itself is
//! tested in rate_limit_test.rs, the row budget and titles in orrery-reads.)

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use orrery_auth::MethodContext;
use orrery_auth::errors::{auth_forbidden, auth_invalid, code_of};
use orrery_auth::principal::{Permission, PresetName, Principal, PrincipalKind};
use orrery_base::{Json, OrreryError, Result, iso_from_ms, json};
use orrery_js::json::stringify;
use orrery_js::{buffer, date};
use orrery_protocol::runs::{RunsListPlace, compare_runs_list_order, parse_runs_list_cursor, runs_list_cursor};
use orrery_protocol::{
    DASHBOARD_AGENTS_METHOD, DASHBOARD_ATTENTION_METHOD, DASHBOARD_READS_PER_MINUTE, DASHBOARD_RUN_METHOD,
    DASHBOARD_RUNS_METHOD, DASHBOARD_SESSION_METHOD, PROJECTION_ID_LENGTH, PROJECTION_MAX_PAGE_SIZE,
    PROJECTION_PACKET_BYTES, PROJECTION_SUMMARY_LENGTH, PROTOCOL_VERSION, ProtocolFault,
};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use super::facade::DASHBOARD_FACADE_READS;
use super::facade_testing::{
    Boot, Facade, INSTANCE, WORKSPACE, each, fits, is_unchanged, items, narrowed, ok, state, unavailable,
};
use super::watch_testing::{owned, owner, owner_permissions, who};

const CANARY: &str = "SYNTHETIC-CANARY-ROWS-h4Tn8Wq1Zc6Lp3Xv";
const FOUR: [&str; 4] = [
    DASHBOARD_RUNS_METHOD,
    DASHBOARD_RUN_METHOD,
    DASHBOARD_ATTENTION_METHOD,
    DASHBOARD_AGENTS_METHOD,
];
/// The widest character a title holds in the fewest code units: three bytes each on the wire.
const WIDE: &str = "\u{4e2d}";

fn at(minutes: i64) -> String {
    iso_from_ms(date::parse("2026-10-04T10:00:00.000Z").unwrap() + minutes * 60_000)
}
/// Reads runs and nothing about agents.
fn runs_only() -> Principal {
    who("runs-only", &[Permission::RunsRead])
}
/// Reads agents and no run.
fn agents_only() -> Principal {
    who("agents-only", &[Permission::AgentsRead])
}

/// `{ ...base, ...over }`, where a `null` in `over` takes the field out.
fn with(mut base: Json, over: Json) -> Json {
    let (Json::Object(fields), Json::Object(over)) = (&mut base, over) else {
        panic!("not objects")
    };
    for (name, value) in over {
        if value.is_null() {
            fields.shift_remove(&name);
        } else {
            fields.insert(name, value);
        }
    }
    base
}

/// A run as the store holds it. `steps`, `lastSeq`, `lastActivityAt` and `moving` (the read cannot
/// say what the run's last event is) are the test's.
fn run(index: i64, over: Json) -> Json {
    let base = json!({
        "id": format!("run-{index:04}"),
        "name": format!("Run {index}"),
        "workflowId": "build",
        "status": "running",
        "createdAt": at(index),
        "startedAt": at(index),
        "lastSeq": 7,
        "lastActivityAt": at(index + 1),
        "steps": [],
    });
    with(base, over)
}
fn step(index: i64, over: Json) -> Json {
    let base = json!({
        "id": format!("step-{index:04}"),
        "nodeId": format!("node-{index}"),
        "nodeType": "agent",
        "attempt": 1,
        "status": "succeeded",
        "scheduledAt": at(index),
        "startedAt": at(index),
        "finishedAt": at(index),
        // What a step holds that no row may.
        "prompt": CANARY,
        "outputArtifactIds": [CANARY],
        "agentSessionId": CANARY,
    });
    with(base, over)
}
fn ask(index: i64, over: Json) -> Json {
    let base = json!({
        "id": format!("input-{index:04}"),
        "kind": "decision",
        "runId": format!("run-{index:04}"),
        "runName": format!("Run {index}"),
        "stepRunId": format!("step-{index}"),
        "nodeId": "gate",
        "requestedAt": at(index),
    });
    with(base, over)
}

fn text<'a>(row: &'a Json, field: &str) -> &'a str {
    row[field].as_str().unwrap()
}
fn place(row: &Json) -> RunsListPlace<'_> {
    RunsListPlace {
        created_at: text(row, "createdAt"),
        id: text(row, "id"),
    }
}
fn in_order(mut runs: Vec<Json>) -> Vec<Json> {
    runs.sort_by(|a, b| compare_runs_list_order(place(a), place(b)));
    runs
}

struct Store {
    runs: RefCell<Vec<Json>>,
    asks: RefCell<Vec<Json>>,
    agents: RefCell<Vec<Json>>,
}

/// `row` with what a run holds that no row may.
fn summary(row: &Json, operations: bool) -> Json {
    let mut over = json!({
        "steps": null, "lastSeq": null, "lastActivityAt": null, "moving": null,
        "vars": { "token": CANARY },
        "workspace": { "cwd": format!("/srv/{CANARY}") },
        "startedBy": { "principalId": CANARY },
        "waitingDetail": CANARY,
    });
    if operations && row.get("moving").is_none() {
        over["operations"] =
            json!({ "lastSeq": row["lastSeq"], "lastActivityAt": row["lastActivityAt"], "attempt": 3 });
    }
    with(row.clone(), over)
}

impl Store {
    fn answer(&self, method: &str, params: &Json) -> Result<Json> {
        let operations = params["operations"] == true;
        Ok(match method {
            "hello" => json!({
                "protocol": PROTOCOL_VERSION,
                "orreryVersion": "0.0.0-test",
                "sessionSlots": { "inUse": 1, "queued": 0, "maxAgentSessions": 4 },
                "storeDir": format!("/srv/{CANARY}"),
            }),
            "runs.list" => {
                let cursor = params["cursor"].as_str();
                let from = cursor.map(|cursor| {
                    let bad = || OrreryError::new("RUN_STATE", "bad cursor");
                    parse_runs_list_cursor(cursor).ok_or_else(bad)
                });
                let from = from.transpose()?;
                let wanted = params["status"].as_array();
                let mut rows = in_order(self.runs.borrow().clone());
                rows.retain(|row| {
                    row.get("dryRun").is_none()
                        && wanted.is_none_or(|wanted| wanted.contains(&row["status"]))
                        && from.is_none_or(|from| compare_runs_list_order(from, place(row)).is_lt())
                });
                let limit = params["limit"].as_u64().map_or(50, |limit| limit as usize);
                let page = &rows[..rows.len().min(limit)];
                let mut listed = json!({
                    "runs": page.iter().map(|row| summary(row, operations)).collect::<Vec<_>>(),
                    "total": rows.len(),
                    "asOf": at(0),
                });
                if let Some(last) = page.last().filter(|_| rows.len() > page.len()) {
                    listed["nextCursor"] = runs_list_cursor(place(last)).into();
                }
                listed
            }
            "runs.get" => {
                let runs = self.runs.borrow();
                let run_id = text(params, "runId");
                let Some(row) = runs.iter().find(|row| row["id"] == *run_id) else {
                    let message = format!("run {run_id} not found: {CANARY}");
                    return Err(OrreryError::new("RUN_NOT_FOUND", message).with_details(json!({ "why": CANARY })));
                };
                json!({
                    "run": summary(row, operations),
                    "steps": row["steps"],
                    "lastSeq": row["lastSeq"],
                    "vars": { "token": CANARY },
                    "artifacts": [{ "id": CANARY }],
                    "traversal": [{ "nodeId": CANARY }],
                })
            }
            "inputs.list" => {
                let asks = self.asks.borrow();
                let of = |input: &&Json| params.get("runId").is_none_or(|run_id| input["runId"] == *run_id);
                let carrying = |input: &Json| {
                    let over = json!({
                        "question": CANARY,
                        "options": [{ "id": CANARY, "label": CANARY }],
                        "context": { "files": [CANARY] },
                        "toolCall": { "arguments": CANARY },
                    });
                    with(input.clone(), over)
                };
                let inputs: Vec<Json> = asks.iter().filter(of).map(carrying).collect();
                json!({ "waiting": inputs.len(), "inputs": inputs })
            }
            "agents.list" => {
                let carrying = |agent: &Json| {
                    let over = json!({ "command": format!("/opt/{CANARY}/agent"), "env": { "KEY": CANARY } });
                    let mut agent = with(agent.clone(), over);
                    if agent.get("lastError").is_some() {
                        agent["lastError"]["message"] = CANARY.into();
                    }
                    agent
                };
                json!({
                    "agents": self.agents.borrow().iter().map(carrying).collect::<Vec<_>>(),
                    "sessionSlots": {
                        "limits": { "agents": { "builder": 2 } },
                        "inUse": { "agents": { "builder": 1 }, "total": 1 },
                        "queued": 0,
                    },
                    "claims": [{ "workItemId": CANARY }],
                })
            }
            other => panic!("the row reads take nothing from {other}"),
        })
    }
}

struct Rows {
    facade: Facade,
    store: Rc<Store>,
}

impl std::ops::Deref for Rows {
    type Target = Facade;
    fn deref(&self) -> &Facade {
        &self.facade
    }
}

fn facade() -> Rows {
    facade_as(owner())
}
fn facade_as(principal: Principal) -> Rows {
    let store = Rc::new(Store {
        runs: RefCell::default(),
        asks: RefCell::default(),
        agents: RefCell::new(vec![
            json!({
                "id": "builder", "name": "Builder", "kind": "claude", "hostId": "host-a", "roles": ["build"],
                "state": "ok",
            }),
            json!({
                "id": "reviewer", "hostId": "host-b", "roles": ["review"], "state": "down",
                "lastError": { "code": "AGENT_SPAWN" },
            }),
        ]),
    });
    let held = store.clone();
    let boot = Boot {
        principal,
        at: "2026-10-05T10:00:00.000Z",
        ..Boot::default()
    };
    Rows {
        facade: Facade::new(boot, move |method, params| held.answer(method, params)),
        store,
    }
}

/// A store that exercises every field a row has.
fn stocked() -> Rows {
    stocked_as(owner())
}
fn stocked_as(principal: Principal) -> Rows {
    let f = facade_as(principal);
    *f.store.runs.borrow_mut() = vec![
        run(1, json!({ "status": "succeeded", "finishedAt": at(3) })),
        run(
            2,
            json!({
                "status": "failed",
                "finishedAt": at(4),
                "error": { "code": "STEP_TIMEOUT", "message": CANARY, "details": { "stderr": CANARY } },
            }),
        ),
        run(
            3,
            json!({
                "status": "waiting",
                "waitingOn": "human-input",
                "waitingSince": at(5),
                "agentId": "builder",
                "steps": [
                    step(1, json!({})),
                    step(2, json!({
                        "status": "failed",
                        "error": { "code": format!("failed {CANARY}"), "message": CANARY },
                    })),
                    step(3, json!({
                        "status": "waiting", "waitingOn": "human-input", "finishedAt": null, "agentId": "builder",
                        "attempt": 2,
                    })),
                ],
            }),
        ),
        run(
            4,
            json!({
                "origin": {
                    "workspaceId": "33333333-3333-4333-8333-333333333333",
                    "runId": "run-far",
                    "stepRunId": "step-far",
                },
            }),
        ),
        run(5, json!({ "dryRun": { "definitionRevision": "sha256:0" } })),
    ];
    *f.store.asks.borrow_mut() = vec![ask(
        3,
        json!({
            "stepRunId": "step-0003",
            "agent": { "id": "builder", "hostId": "host-a" },
            "live": { "state": "pending" },
            "kind": "question",
        }),
    )];
    f
}

impl Rows {
    async fn runs(&self, params: Json) -> Json {
        self.packet(DASHBOARD_RUNS_METHOD, params).await
    }
    async fn one(&self, run_id: &str) -> Json {
        self.packet(DASHBOARD_RUN_METHOD, json!({ "runId": run_id })).await
    }
    async fn attention(&self, params: Json) -> Json {
        self.packet(DASHBOARD_ATTENTION_METHOD, params).await
    }
    async fn agents(&self) -> Json {
        self.packet(DASHBOARD_AGENTS_METHOD, json!({})).await
    }
    /// One of the four reads, of the run every one of them shows.
    async fn any(&self, method: &str, since: Option<&Json>) -> Result<Json> {
        let mut params = json!({});
        if method == DASHBOARD_RUN_METHOD {
            params["runId"] = "run-0003".into();
        }
        if let Some(since) = since {
            params["since"] = since.clone();
        }
        self.call(method, params).await
    }
    async fn any_refused(&self, method: &str) -> String {
        code_of(&self.any(method, None).await.expect_err("a refusal"))
    }
    /// Spend the caller's whole read limit.
    async fn spend(&self) {
        for _ in 0..DASHBOARD_READS_PER_MINUTE {
            self.runs(json!({ "limit": 1 })).await;
        }
    }
}

fn bytes(packet: &Json) -> i64 {
    stringify(packet).len() as i64
}
/// `packet.data.runs` and the like.
fn part<'a>(packet: &'a Json, name: &str) -> &'a Json {
    &packet["data"][name]
}

// ---------------------------------------------------------------- the four row reads over the caller's own

#[test]
fn answer_packets_that_fit_the_contract_with_nothing_of_a_read_but_the_fields_a_row_names() {
    local(async {
        let f = stocked();
        for method in FOUR {
            let packet = f.any(method, None).await.unwrap();
            fits(method, &packet);
            assert!(!stringify(&packet).contains(CANARY), "{method}");
            assert_eq!(packet["kind"], method.strip_prefix("dashboard.").unwrap());
            assert_eq!(
                packet["context"],
                json!({ "workspaceId": WORKSPACE, "instanceId": INSTANCE, "principalId": "owner" })
            );
        }
        // Every read was one the seam allows, and none was a write.
        for (method, _) in f.script.calls.borrow().iter() {
            assert!(DASHBOARD_FACADE_READS.contains(&method.as_str()), "{method}");
        }
        assert_eq!(f.script.made("operator.hostResources"), 0);
    });
}

#[test]
fn runs_have_the_callers_filter_limit_and_order_each_row_with_its_last_event() {
    local(async {
        let f = stocked();
        let packet = f
            .runs(json!({ "status": ["waiting", "failed", "failed"], "limit": 10 }))
            .await;
        assert_eq!(
            f.script.asked("runs.list"),
            [json!({ "status": ["failed", "waiting"], "limit": 10, "operations": true })]
        );
        let omitted = json!({ "steps": "omitted", "artifacts": "omitted" });
        assert_eq!(
            *ok(part(&packet, "runs")),
            json!({
                "items": [
                    {
                        "runId": "run-0003",
                        "workflowId": "build",
                        "status": "waiting",
                        "title": "Run 3",
                        "updatedAt": at(4),
                        "observedSeq": 7,
                        "steps": [],
                        "artifacts": [],
                        "detailCompleteness": omitted,
                        "createdAt": at(3),
                        "startedAt": at(3),
                        "currentStep": {
                            "agent": { "agentId": "builder", "hostId": "host-a" },
                            "waitingOn": "human-input",
                            "waitingSince": at(5),
                        },
                    },
                    {
                        "runId": "run-0002",
                        "workflowId": "build",
                        "status": "failed",
                        "title": "Run 2",
                        "updatedAt": at(3),
                        "observedSeq": 7,
                        "steps": [],
                        "artifacts": [],
                        "detailCompleteness": omitted,
                        "createdAt": at(2),
                        "startedAt": at(2),
                        "finishedAt": at(4),
                        "failure": { "code": "STEP_TIMEOUT" },
                    },
                ],
                "nextCursor": null,
                "truncated": false,
                "restartRequired": false,
            })
        );
        // A delegated run names the daemon that delegated it, and nothing else of that daemon.
        let all = f.runs(json!({})).await;
        let delegated = items(part(&all, "runs")).iter().find(|row| row["runId"] == "run-0004");
        assert_eq!(
            delegated.unwrap()["delegatedBy"],
            json!({
                "workspaceId": "33333333-3333-4333-8333-333333333333",
                "runId": "run-far",
                "stepRunId": "step-far",
            })
        );
    });
}

#[test]
fn runs_leave_out_a_row_whose_last_event_the_list_could_not_give() {
    local(async {
        let f = stocked();
        f.store.runs.borrow_mut()[0]["moving"] = true.into();
        let packet = f.runs(json!({})).await;
        assert_eq!(
            each(part(&packet, "runs"), "runId"),
            ["run-0004", "run-0003", "run-0002"]
        );
    });
}

#[test]
fn a_run_has_its_steps_in_scheduling_order_where_it_is_and_what_it_waits_on() {
    local(async {
        let f = stocked();
        let packet = f.one("run-0003").await;
        assert_eq!(
            f.script.asked("runs.get"),
            [json!({ "runId": "run-0003", "operations": true })]
        );
        assert_eq!(f.script.asked("inputs.list"), [json!({ "runId": "run-0003" })]);
        let detail = ok(part(&packet, "run"));
        assert_eq!(
            detail["detailCompleteness"],
            json!({ "steps": "complete", "artifacts": "omitted" })
        );
        let agent = json!({ "agentId": "builder", "hostId": "host-a" });
        assert_eq!(
            detail["steps"],
            json!([
                {
                    "stepRunId": "step-0001",
                    "nodeId": "node-1",
                    "status": "succeeded",
                    "updatedAt": at(1),
                    "nodeType": "agent",
                    "attempt": 1,
                    "scheduledAt": at(1),
                    "startedAt": at(1),
                    "finishedAt": at(1),
                },
                {
                    "stepRunId": "step-0002",
                    "nodeId": "node-2",
                    "status": "failed",
                    "updatedAt": at(2),
                    "nodeType": "agent",
                    "attempt": 1,
                    "scheduledAt": at(2),
                    "startedAt": at(2),
                    "finishedAt": at(2),
                    // A code that is not a machine word is text, and text is not carried.
                    "failure": { "code": "UNKNOWN" },
                },
                {
                    "stepRunId": "step-0003",
                    "nodeId": "node-3",
                    "status": "waiting",
                    "updatedAt": at(3),
                    "nodeType": "agent",
                    "attempt": 2,
                    "agent": agent,
                    "scheduledAt": at(3),
                    "startedAt": at(3),
                    "waitingOn": "human-input",
                },
            ])
        );
        assert_eq!(
            detail["currentStep"],
            json!({
                "stepRunId": "step-0003",
                "nodeId": "node-3",
                "agent": agent,
                "waitingOn": "human-input",
                "waitingSince": at(5),
            })
        );
        assert_eq!(
            *ok(part(&packet, "attention")),
            json!({
                "completeness": "complete",
                "items": [{
                    "source": "gate",
                    "runId": "run-0003",
                    "stepRunId": "step-0003",
                    "requestId": "input-0003",
                    "lifetime": "live",
                    "state": "pending",
                    "summary": "Run 3",
                    "openedAt": at(3),
                    "owner": "available",
                    "evidence": { "completeness": "omitted", "artifactIds": [] },
                    "nodeId": "gate",
                    "agent": agent,
                }],
            })
        );
    });
}

#[test]
fn a_long_run_keeps_its_latest_hundred_attempts_and_says_truncated() {
    local(async {
        let f = stocked();
        f.store.runs.borrow_mut()[2]["steps"] = (1..=150).map(|index| step(index, json!({}))).collect();
        let packet = f.one("run-0003").await;
        let detail = ok(part(&packet, "run"));
        let steps = detail["steps"].as_array().unwrap();
        assert_eq!(steps.len() as i64, PROJECTION_MAX_PAGE_SIZE);
        assert_eq!(steps[0]["stepRunId"], "step-0051");
        assert_eq!(steps.last().unwrap()["stepRunId"], "step-0150");
        assert_eq!(detail["detailCompleteness"]["steps"], "truncated");
    });
}

#[test]
fn a_run_that_is_missing_hidden_or_a_simulation_answers_one_not_found() {
    local(async {
        let f = stocked();
        let refusal = async |run_id: &str| {
            let error = f
                .call(DASHBOARD_RUN_METHOD, json!({ "runId": run_id }))
                .await
                .unwrap_err();
            stringify(&json!([code_of(&error), error.message(), error.details()])).replace(run_id, "<run>")
        };
        let missing = refusal("run-9999").await;
        assert!(missing.contains("RUN_NOT_FOUND"));
        // The source's own not-found carried text of its own. None of it is passed on.
        assert!(!missing.contains(CANARY));
        assert_eq!(refusal("run-0005").await, missing);
        // The guard's refusal for a run outside the caller's scope is the same code from another
        // place.
        let hidden = OrreryError::new("RUN_NOT_FOUND", "run run-0001 not found");
        f.script
            .fail("runs.get", hidden.with_details(json!({ "scope": "owned" })));
        assert_eq!(refusal("run-0001").await, missing);
    });
}

#[test]
fn a_run_is_busy_while_an_event_lands_and_never_a_guess() {
    local(async {
        let f = stocked();
        f.store.runs.borrow_mut()[2]["moving"] = true.into();
        assert_eq!(*part(&f.one("run-0003").await, "run"), unavailable("busy"));
    });
}

#[test]
fn agents_have_the_lists_health_roles_and_slots_and_steps_in_progress_on_an_agent() {
    local(async {
        let f = stocked();
        let packet = f.agents().await;
        assert_eq!(
            *ok(part(&packet, "agents")),
            json!({
                "completeness": "complete",
                "items": [
                    {
                        "agentId": "builder",
                        "name": "Builder",
                        "kind": "claude",
                        "hostId": "host-a",
                        "roles": ["build"],
                        "rolesCompleteness": "complete",
                        "health": "ok",
                        "sessions": { "inUse": 1, "cap": 2 },
                    },
                    {
                        "agentId": "reviewer",
                        "kind": "custom",
                        "hostId": "host-b",
                        "roles": ["review"],
                        "rolesCompleteness": "complete",
                        "health": "down",
                        "failure": { "code": "AGENT_SPAWN" },
                        "sessions": { "inUse": 0 },
                    },
                ],
            })
        );
        assert_eq!(
            *ok(part(&packet, "sessions")),
            json!({ "inUse": 1, "cap": 4, "queued": 0 })
        );
        assert_eq!(
            *ok(part(&packet, "liveSessions")),
            json!({
                "completeness": "complete",
                "items": [{
                    "agent": { "agentId": "builder", "hostId": "host-a" },
                    "runId": "run-0003",
                    "stepRunId": "step-0003",
                    "nodeId": "node-3",
                    "status": "waiting",
                    "since": at(3),
                }],
            })
        );
        // One agents.list served the rows and the hosts; only the run with an agent was read whole.
        assert_eq!(f.script.made("agents.list"), 1);
        assert_eq!(f.script.asked("runs.get"), [json!({ "runId": "run-0003" })]);
        assert_eq!(
            f.script.asked("runs.list"),
            [json!({ "status": ["running", "waiting"], "limit": 100 })]
        );
    });
}

// ---------------------------------------------------------------- each part's grant comes before its read

#[test]
fn without_runs_read_no_run_is_read_and_every_run_id_answers_the_same() {
    local(async {
        let f = stocked_as(agents_only());
        let forbidden = state("forbidden");
        assert_eq!(*part(&f.runs(json!({})).await, "runs"), forbidden);
        assert_eq!(*part(&f.attention(json!({})).await, "attention"), forbidden);
        let known = f.one("run-0003").await["data"].clone();
        assert_eq!(known, json!({ "run": forbidden, "attention": forbidden }));
        assert_eq!(f.one("run-9999").await["data"], known);
        let packet = f.agents().await;
        ok(part(&packet, "agents"));
        ok(part(&packet, "sessions"));
        assert_eq!(*part(&packet, "liveSessions"), forbidden);
        for method in ["runs.list", "runs.get", "inputs.list"] {
            assert_eq!(f.script.made(method), 0, "{method}");
        }
    });
}

#[test]
fn without_agents_read_no_agent_is_read_and_a_row_names_an_agent_without_its_host() {
    local(async {
        let f = stocked_as(runs_only());
        let hostless = json!({ "agentId": "builder" });
        let packet = f.runs(json!({})).await;
        let row = items(part(&packet, "runs"))
            .iter()
            .find(|row| row["runId"] == "run-0003");
        assert_eq!(row.unwrap()["currentStep"]["agent"], hostless);
        let packet = f.one("run-0003").await;
        assert_eq!(ok(part(&packet, "run"))["steps"][2]["agent"], hostless);
        let packet = f.agents().await;
        assert_eq!(*part(&packet, "agents"), state("forbidden"));
        assert_eq!(each(part(&packet, "liveSessions"), "agent"), [&hostless]);
        assert_eq!(f.script.made("agents.list"), 0);
        // The ask's own row names where the agent is: `inputs.list` tells the caller that itself.
        let packet = f.attention(json!({})).await;
        let agent = json!({ "agentId": "builder", "hostId": "host-a" });
        assert_eq!(items(part(&packet, "attention"))[0]["agent"], agent);
    });
}

#[test]
fn a_part_nothing_answers_is_no_source_and_a_part_whose_read_fails_is_a_fixed_word() {
    local(async {
        let f = stocked();
        let no_source = unavailable("no-source");
        f.script.stops("runs.get");
        assert_eq!(*part(&f.one("run-0003").await, "run"), no_source);
        assert_eq!(*part(&f.agents().await, "liveSessions"), no_source);
        f.script.resumes("runs.get");
        f.script.stops("inputs.list");
        assert_eq!(*part(&f.attention(json!({})).await, "attention"), no_source);
        let packet = f.one("run-0003").await;
        ok(part(&packet, "run"));
        assert_eq!(*part(&packet, "attention"), no_source);
        f.script.resumes("inputs.list");

        f.script.fail("runs.list", OrreryError::new("RUN_STATE", CANARY));
        let busy = f.runs(json!({})).await;
        assert_eq!(*part(&busy, "runs"), unavailable("busy"));
        f.script.fail("runs.list", OrreryError::plain(CANARY));
        let runs = f.runs(json!({})).await;
        let attention = f.attention(json!({})).await;
        let agents = f.agents().await;
        assert_eq!(*part(&runs, "runs"), unavailable("failed"));
        assert_eq!(*part(&attention, "attention"), unavailable("failed"));
        assert_eq!(*part(&agents, "liveSessions"), unavailable("failed"));
        ok(part(&agents, "agents"));
        assert!(!stringify(&json!([busy, runs, attention, agents])).contains(CANARY));
        // A grant that went away under the read is the part's state, as it is in the overview.
        f.script.fail("runs.list", auth_forbidden());
        assert_eq!(*part(&f.runs(json!({})).await, "runs"), state("forbidden"));
    });
}

#[test]
fn a_row_that_does_not_fit_its_schema_fails_its_part_and_no_other() {
    local(async {
        let f = stocked();
        let long = "n".repeat(PROJECTION_ID_LENGTH as usize + 1);
        let odd = step(
            4,
            json!({ "nodeId": long, "status": "running", "finishedAt": null, "agentId": "builder" }),
        );
        f.store.runs.borrow_mut()[2]["steps"].as_array_mut().unwrap().push(odd);
        let packet = f.one("run-0003").await;
        assert_eq!(*part(&packet, "run"), unavailable("failed"));
        ok(part(&packet, "attention"));
        let agents = f.agents().await;
        assert_eq!(*part(&agents, "liveSessions"), unavailable("failed"));
        ok(part(&agents, "agents"));
    });
}

#[test]
fn a_credential_that_stopped_being_one_fails_the_whole_call_from_any_read() {
    local(async {
        for (read, method) in [
            ("runs.list", DASHBOARD_RUNS_METHOD),
            ("runs.get", DASHBOARD_RUN_METHOD),
            ("inputs.list", DASHBOARD_ATTENTION_METHOD),
            ("agents.list", DASHBOARD_AGENTS_METHOD),
            ("hello", DASHBOARD_AGENTS_METHOD),
        ] {
            let f = stocked();
            f.script.fail(read, auth_invalid());
            assert_eq!(f.any_refused(method).await, "AUTH_INVALID", "{read}");
        }
        let local = stocked_as(Principal {
            kind: PrincipalKind::Local,
            credential_id: None,
            ..owner()
        });
        for method in FOUR {
            assert_eq!(local.any_refused(method).await, "AUTH_REQUIRED", "{method}");
        }
        assert_eq!(*local.script.calls.borrow(), []);
    });
}

#[test]
fn checks_the_caller_once_more_before_it_answers_authority_that_moved_mid_call_is_refused() {
    local(async {
        for method in FOUR {
            let f = stocked();
            // The same credential, narrowed while its reads were in flight.
            let narrow = || narrowed(owner(), &[Permission::RunsRead]);
            *f.script.during.borrow_mut() = Some(Box::new(move |script| script.becomes(narrow())));
            assert_eq!(f.any_refused(method).await, "AUTH_FORBIDDEN", "{method}");
        }
    });
}

// ---------------------------------------------------------------- bounds

#[test]
fn a_page_past_the_byte_limit_stops_early_says_truncated_and_the_next_starts_where_it_stopped() {
    local(async {
        let f = facade();
        let over = json!({
            "name": WIDE.repeat(PROJECTION_SUMMARY_LENGTH as usize),
            "workflowId": "w".repeat(500),
            "agentId": "a".repeat(500),
        });
        *f.store.runs.borrow_mut() = (0..250).map(|index| run(index, over.clone())).collect();
        let mut seen: Vec<String> = Vec::new();
        let mut params = json!({ "limit": 100 });
        let mut pages = 0;
        loop {
            let packet = f.runs(params.clone()).await;
            assert!(bytes(&packet) <= PROJECTION_PACKET_BYTES);
            let page = part(&packet, "runs");
            seen.extend(
                each(page, "runId")
                    .into_iter()
                    .map(|id| id.as_str().unwrap().to_owned()),
            );
            pages += 1;
            let next = &ok(page)["nextCursor"];
            if next.is_null() {
                break;
            }
            // The byte limit came before the row limit, and the page says so.
            assert_eq!(ok(page)["truncated"], true);
            assert!((1..100).contains(&items(page).len()));
            params["cursor"] = next.clone();
        }
        assert!(pages >= 3);
        // Every run once, in the list's order: no row lost or repeated where a page stopped early.
        let all = in_order(f.store.runs.borrow().clone());
        assert_eq!(seen, all.iter().map(|row| text(row, "id")).collect::<Vec<_>>());
    });
}

#[test]
fn a_runs_steps_and_its_asks_share_one_packets_bytes() {
    local(async {
        let f = facade();
        let long = "n".repeat(500);
        let steps: Json = (0..100)
            .map(|index| {
                step(
                    index,
                    json!({ "id": format!("{long}-{index}"), "nodeId": long, "agentId": long }),
                )
            })
            .collect();
        *f.store.runs.borrow_mut() = vec![run(1, json!({ "status": "waiting", "steps": steps }))];
        let one = |index| {
            let over = json!({
                "id": format!("{long}-{index}"),
                "runId": "run-0001",
                "runName": WIDE.repeat(600),
                "stepRunId": long,
                "nodeId": long,
            });
            ask(index, over)
        };
        *f.store.asks.borrow_mut() = (0..100).map(one).collect();
        let packet = f.one("run-0001").await;
        assert!(bytes(&packet) <= PROJECTION_PACKET_BYTES);
        assert_eq!(ok(part(&packet, "run"))["steps"].as_array().unwrap().len(), 100);
        let waits = part(&packet, "attention");
        assert_eq!(ok(waits)["completeness"], "truncated");
        assert!((1..100).contains(&items(waits).len()));
    });
}

#[test]
fn agents_list_a_hundred_agents_and_steps_at_most_and_read_twenty_five_runs_at_most() {
    local(async {
        let cap = PROJECTION_MAX_PAGE_SIZE as usize;
        let f = facade();
        let roles: Vec<String> = (0..120).map(|role| format!("role-{role}")).collect();
        *f.store.agents.borrow_mut() = (0..130)
            .map(|index| {
                json!({ "id": format!("agent-{index}"), "hostId": "host-a", "roles": roles, "state": "unknown" })
            })
            .collect();
        let running = |id: String| json!({ "id": id, "status": "running", "finishedAt": null, "agentId": "agent-1" });
        *f.store.runs.borrow_mut() = (0..40)
            .map(|index| {
                let steps = (0..6).map(|s| step(s, running(format!("step-{index}-{s}"))));
                run(
                    index,
                    json!({ "agentId": "agent-1", "steps": steps.collect::<Vec<_>>() }),
                )
            })
            .collect();
        let packet = f.agents().await;
        assert!(bytes(&packet) <= PROJECTION_PACKET_BYTES);
        let listed = part(&packet, "agents");
        assert_eq!(items(listed).len(), cap);
        assert_eq!(ok(listed)["completeness"], "truncated");
        assert_eq!(items(listed)[0]["rolesCompleteness"], "truncated");
        assert_eq!(items(listed)[0]["roles"].as_array().unwrap().len(), cap);
        // A hundred steps came before the twenty-fifth run: no further run was read.
        let live = part(&packet, "liveSessions");
        assert_eq!(f.script.made("runs.get"), 17);
        assert_eq!(items(live).len(), cap);
        assert_eq!(ok(live)["completeness"], "truncated");

        // Forty runs of one step each: the first 25 are read whole, and the part says there are
        // more.
        let busy = facade();
        *busy.store.runs.borrow_mut() = (0..40)
            .map(|index| {
                let one = step(
                    index,
                    json!({ "status": "running", "finishedAt": null, "agentId": "builder" }),
                );
                run(index, json!({ "agentId": "builder", "steps": [one] }))
            })
            .collect();
        let packet = busy.agents().await;
        let some = part(&packet, "liveSessions");
        assert_eq!(busy.script.made("runs.get"), 25);
        assert_eq!(items(some).len(), 25);
        assert_eq!(ok(some)["completeness"], "truncated");
        // Runs with no agent session cost no read at all.
        for row in busy.store.runs.borrow_mut().iter_mut() {
            *row = with(row.take(), json!({ "agentId": null }));
        }
        busy.script.calls.borrow_mut().clear();
        let none = json!({ "items": [], "completeness": "complete" });
        assert_eq!(*ok(part(&busy.agents().await, "liveSessions")), none);
        assert_eq!(busy.script.made("runs.get"), 0);

        // A run that went away between the list and its read serves nothing, and costs nothing else.
        let g = stocked();
        g.script.fail("runs.get", OrreryError::new("RUN_NOT_FOUND", "gone"));
        assert_eq!(*ok(part(&g.agents().await, "liveSessions")), none);
    });
}

// ---------------------------------------------------------------- attention pages asks, then failures

fn waiting() -> Rows {
    let f = facade();
    *f.store.asks.borrow_mut() = [5, 3, 1, 4, 2].map(|index| ask(index, json!({}))).to_vec();
    let failed = |index| run(index, json!({ "status": "failed", "finishedAt": at(index + 2) }));
    *f.store.runs.borrow_mut() = [11, 12, 13, 14].map(failed).to_vec();
    f
}

/// What each row of an attention page is about: its ask, or the run that failed.
fn names(packet: &Json) -> Vec<String> {
    let name = |item: &Json| {
        let field = if item["source"] == "failure" {
            "runId"
        } else {
            "requestId"
        };
        text(item, field).to_owned()
    };
    items(part(packet, "attention")).iter().map(name).collect()
}

fn next_of(packet: &Json, name: &str) -> Json {
    ok(part(packet, name))["nextCursor"].clone()
}

#[test]
fn attention_is_longest_waiting_first_then_failed_runs_newest_first_with_the_count_on_every_page() {
    local(async {
        let f = waiting();
        let mut pages = Vec::new();
        let mut params = json!({ "limit": 3 });
        loop {
            let packet = f.attention(params.clone()).await;
            let page = ok(part(&packet, "attention"));
            assert_eq!(page["waiting"], 5);
            assert_eq!(page["truncated"], !page["nextCursor"].is_null());
            pages.push(names(&packet));
            if page["nextCursor"].is_null() {
                break;
            }
            params["cursor"] = page["nextCursor"].clone();
        }
        assert_eq!(
            pages,
            [
                ["input-0001", "input-0002", "input-0003"],
                ["input-0004", "input-0005", "run-0014"],
                ["run-0013", "run-0012", "run-0011"],
            ]
        );
        // The failures were read with the caller's own list, by status, and never with operations.
        for params in f.script.asked("runs.list") {
            assert_eq!(params["status"], json!(["failed"]));
            assert!(params.get("operations").is_none());
        }
    });
}

#[test]
fn an_attention_page_the_asks_fill_exactly_continues_into_the_failures_and_ends_when_there_are_none() {
    local(async {
        let f = waiting();
        let first = f.attention(json!({ "limit": 5 })).await;
        assert_eq!(names(&first).len(), 5);
        assert_eq!(ok(part(&first, "attention"))["truncated"], true);
        let cursor = next_of(&first, "attention");
        let second = f.attention(json!({ "limit": 5, "cursor": cursor })).await;
        assert_eq!(names(&second), ["run-0014", "run-0013", "run-0012", "run-0011"]);
        assert!(next_of(&second, "attention").is_null());

        f.store.runs.borrow_mut().clear();
        let last = f.attention(json!({ "limit": 5 })).await;
        assert!(next_of(&last, "attention").is_null());
        assert_eq!(ok(part(&last, "attention"))["truncated"], false);
    });
}

#[test]
fn an_ask_answered_or_opened_between_two_pages_neither_repeats_nor_hides_another() {
    local(async {
        let f = waiting();
        let first = f.attention(json!({ "limit": 2 })).await;
        assert_eq!(names(&first), ["input-0001", "input-0002"]);
        // The first is answered and an older one appears: a count of rows passed would skip
        // input-0003.
        f.store.asks.borrow_mut().retain(|input| input["id"] != "input-0001");
        f.store.asks.borrow_mut().push(ask(0, json!({})));
        let cursor = next_of(&first, "attention");
        let second = f.attention(json!({ "limit": 2, "cursor": cursor })).await;
        assert_eq!(names(&second), ["input-0003", "input-0004"]);
        assert_eq!(ok(part(&second, "attention"))["waiting"], 5);
    });
}

#[test]
fn attention_says_what_an_ask_is_and_whether_anything_would_take_its_answer_and_never_what_it_asks() {
    local(async {
        let f = facade();
        let agent = json!({ "id": "builder", "hostId": "host-a" });
        *f.store.asks.borrow_mut() = vec![
            ask(1, json!({})),
            ask(
                2,
                json!({ "kind": "permission", "agent": agent, "live": { "state": "accepting" } }),
            ),
            ask(
                3,
                json!({ "kind": "question", "agent": agent, "live": { "state": "expired" } }),
            ),
            ask(
                4,
                json!({
                    "kind": "permission",
                    "live": { "state": "owner-unavailable" },
                    "runName": "Fix\u{7} the  build\n",
                }),
            ),
        ];
        let error = json!({ "code": "AGENT_TIMEOUT", "message": CANARY });
        let failed = json!({ "status": "failed", "finishedAt": at(20), "error": error });
        *f.store.runs.borrow_mut() = vec![run(9, failed)];
        let packet = f.attention(json!({})).await;
        let rows = items(part(&packet, "attention"));
        let shown = |item: &Json| ["source", "lifetime", "state", "owner"].map(|field| text(item, field).to_owned());
        assert_eq!(
            rows.iter().map(shown).collect::<Vec<_>>(),
            [
                ["gate", "durable", "pending", "available"],
                ["permission", "live", "pending", "available"],
                ["gate", "live", "expired", "unavailable"],
                ["permission", "live", "pending", "unavailable"],
                ["failure", "durable", "pending", "available"],
            ]
        );
        assert_eq!(rows[3]["summary"], "Fix the build");
        assert_eq!(
            rows[4],
            json!({
                "source": "failure",
                "runId": "run-0009",
                "lifetime": "durable",
                "state": "pending",
                "summary": "Run 9",
                "openedAt": at(20),
                "owner": "available",
                "evidence": { "completeness": "omitted", "artifactIds": [] },
                "failure": { "code": "AGENT_TIMEOUT" },
            })
        );
        assert!(!stringify(&packet).contains(CANARY));
    });
}

// ---------------------------------------------------------------- cursors

fn listed() -> Rows {
    let f = facade();
    let status = |index: i64| if index % 2 == 0 { "running" } else { "failed" };
    *f.store.runs.borrow_mut() = (0..7)
        .map(|index| run(index, json!({ "status": status(index) })))
        .collect();
    *f.store.asks.borrow_mut() = (1..=3).map(|index| ask(index, json!({}))).collect();
    f
}
fn restart() -> Json {
    json!({ "items": [], "nextCursor": null, "truncated": false, "restartRequired": true })
}

#[test]
fn a_cursor_carries_the_reads_own_place_sealed_the_next_page_is_the_reads_next_page() {
    local(async {
        let f = listed();
        let first = f.runs(json!({ "limit": 3 })).await;
        assert_eq!(
            each(part(&first, "runs"), "runId"),
            ["run-0006", "run-0005", "run-0004"]
        );
        let cursor = next_of(&first, "runs");
        assert!(!cursor.as_str().unwrap().contains("run-0004"));
        let second = f.runs(json!({ "limit": 3, "cursor": cursor })).await;
        assert_eq!(
            each(part(&second, "runs"), "runId"),
            ["run-0003", "run-0002", "run-0001"]
        );
        let asked = f.script.asked("runs.list");
        assert_eq!(asked.last().unwrap()["cursor"], format!("{}|run-0004", at(4)));
    });
}

#[test]
fn any_cursor_that_is_not_this_one_answers_restart_required_with_no_row_and_no_read_of_a_page() {
    local(async {
        let f = listed();
        let page = async |f: &Rows, params: Json| ok(part(&f.runs(params).await, "runs")).clone();
        let attention = async |f: &Rows, params: Json| ok(part(&f.attention(params).await, "attention")).clone();
        let cursor = page(&f, json!({ "limit": 3 })).await["nextCursor"].clone();
        let of_attention = attention(&f, json!({ "limit": 2 })).await["nextCursor"].clone();
        let before = f.script.made("runs.list");

        // Another filter, another kind of page, and text nobody sealed.
        let filtered = json!({ "limit": 3, "cursor": cursor, "status": ["failed"] });
        assert_eq!(page(&f, filtered).await, restart());
        assert_eq!(page(&f, json!({ "limit": 3, "cursor": of_attention })).await, restart());
        let waiting = with(restart(), json!({ "waiting": 3 }));
        assert_eq!(attention(&f, json!({ "limit": 2, "cursor": cursor })).await, waiting);
        let (body, signature) = cursor.as_str().unwrap().split_once('.').unwrap();
        let place = stringify(&json!(["x", format!("{}|run-0006", at(6))]));
        let forged = buffer::to_base64url(place.as_bytes());
        for text in [
            format!("{}|run-0004", at(4)),
            format!("{forged}.{signature}"),
            format!("{body}.{signature}x"),
            body.to_owned(),
            "..".to_owned(),
            "x".to_owned(),
        ] {
            assert_eq!(
                page(&f, json!({ "limit": 3, "cursor": text })).await,
                restart(),
                "{text}"
            );
        }
        assert_eq!(f.script.made("runs.list"), before);

        // Another caller, and the same caller once its authority has changed.
        let again = json!({ "limit": 3, "cursor": cursor });
        f.script.becomes(who("other", &owner_permissions()));
        assert_eq!(page(&f, again.clone()).await, restart());
        f.script.becomes(Principal {
            scope: owned(),
            ..owner()
        });
        assert_eq!(page(&f, again.clone()).await, restart());
        f.script.becomes(owner());
        assert_eq!(page(&f, again.clone()).await["restartRequired"], false);

        // Another boot of the same daemon over the same store.
        let next = listed();
        assert_eq!(page(&next, again).await, restart());
        assert_eq!(
            attention(&next, json!({ "limit": 2, "cursor": of_attention })).await,
            waiting
        );
    });
}

// ---------------------------------------------------------------- the revision

#[test]
fn a_revision_stands_while_the_rows_stand_whatever_the_clocks_do_and_moves_with_any_row() {
    local(async {
        let f = stocked();
        let mut first = Vec::new();
        for method in FOUR {
            first.push(f.any(method, None).await.unwrap()["revision"].clone());
        }
        // A day of wall clock and of monotonic clock: nothing in a row counts either.
        f.script.pass(86_400_000);
        for (method, revision) in FOUR.iter().zip(&first) {
            let again = f.any(method, Some(revision)).await.unwrap();
            assert_eq!(again["revision"], *revision, "{method}");
            assert!(is_unchanged(&again), "{method}");
            fits(method, &again);
        }
        // One kind's revision is no other's, and a wrong one answers the full packet.
        assert_eq!(first.iter().collect::<HashSet<_>>().len(), 4);
        let moved = async |method: &str, since: &Json| {
            let packet = f.any(method, Some(since)).await.unwrap();
            assert!(!is_unchanged(&packet), "{method}");
            assert_ne!(packet["revision"], *since, "{method}");
        };
        let [runs, run, attention, agents] = &first[..] else {
            panic!()
        };
        moved(DASHBOARD_RUNS_METHOD, attention).await;

        // The one waiting run goes stale: a state a row shows, so every packet that shows it moves.
        f.store.runs.borrow_mut()[2]["status"] = "stale".into();
        moved(DASHBOARD_RUNS_METHOD, runs).await;
        moved(DASHBOARD_RUN_METHOD, run).await;
        // Its ask's turn lapsed with it.
        f.store.asks.borrow_mut()[0]["live"] = json!({ "state": "expired" });
        moved(DASHBOARD_ATTENTION_METHOD, attention).await;
        f.store.agents.borrow_mut()[0]["state"] = "degraded".into();
        moved(DASHBOARD_AGENTS_METHOD, agents).await;
    });
}

#[test]
fn a_revision_is_of_what_was_asked_another_page_filter_or_run_never_answers_unchanged() {
    local(async {
        let f = facade();
        *f.store.runs.borrow_mut() = vec![run(1, json!({})), run(2, json!({}))];
        let all = f.runs(json!({})).await["revision"].clone();
        for mut params in [json!({ "status": ["running"] }), json!({ "limit": 100 })] {
            params["since"] = all.clone();
            f.runs(params).await;
        }
        let one = f.one("run-0001").await["revision"].clone();
        f.packet(DASHBOARD_RUN_METHOD, json!({ "runId": "run-0002", "since": one }))
            .await;
        // Another boot signs with another key.
        let next = facade();
        *next.store.runs.borrow_mut() = vec![run(1, json!({})), run(2, json!({}))];
        assert_ne!(next.runs(json!({})).await["revision"], all);
    });
}

// ---------------------------------------------------------------- the read limit

#[test]
fn answers_120_reads_a_minute_for_a_caller_then_the_typed_refusal_and_makes_no_read_for_it() {
    local(async {
        let f = stocked();
        f.spend().await;
        let made = f.script.calls.borrow().len();
        let error = f.any(DASHBOARD_RUNS_METHOD, None).await.unwrap_err();
        let refused = ProtocolFault::of(&error).unwrap();
        assert_eq!(refused.code.as_str(), "RATE_LIMITED");
        assert_eq!(
            json!(refused.details),
            json!({ "retryable": true, "retryAfterMs": 500, "limit": 120, "windowMs": 60_000 })
        );
        assert!(!refused.message.contains("owner"));
        assert_eq!(f.script.calls.borrow().len(), made);
        // Every dashboard read counts against the same limit.
        for method in FOUR {
            assert_eq!(f.any_refused(method).await, "RATE_LIMITED", "{method}");
        }
        assert_eq!(f.refused(DASHBOARD_SESSION_METHOD, json!({})).await, "RATE_LIMITED");
        // A read is earned back every half second, and a refusal costs none.
        f.script.pass(499);
        let error = f.any(DASHBOARD_RUNS_METHOD, None).await.unwrap_err();
        assert_eq!(
            ProtocolFault::of(&error).unwrap().details.as_ref().unwrap()["retryAfterMs"],
            1
        );
        f.script.pass(1);
        f.runs(json!({})).await;
        assert_eq!(f.any_refused(DASHBOARD_RUNS_METHOD).await, "RATE_LIMITED");
        f.script.pass(60_000);
        for _ in 0..DASHBOARD_READS_PER_MINUTE {
            f.attention(json!({})).await;
        }
        assert_eq!(f.any_refused(DASHBOARD_ATTENTION_METHOD).await, "RATE_LIMITED");
    });
}

#[test]
fn the_limit_is_each_callers_own_one_that_is_refused_leaves_every_other_as_it_was() {
    local(async {
        let f = stocked();
        f.spend().await;
        assert_eq!(f.any_refused(DASHBOARD_RUNS_METHOD).await, "RATE_LIMITED");
        let viewing: Vec<Permission> = PresetName::Viewer.permissions().into_iter().collect();
        f.script.becomes(who("other", &viewing));
        f.spend().await;
        assert_eq!(f.any_refused(DASHBOARD_RUNS_METHOD).await, "RATE_LIMITED");
        // The same principal on another credential is another caller.
        f.script.becomes(Principal {
            credential_id: Some("cred-owner-2".to_owned()),
            ..owner()
        });
        f.runs(json!({})).await;
    });
}

#[test]
fn counts_a_browser_session_on_its_own_when_the_transport_names_one() {
    local(async {
        let f = stocked();
        // The scripted caller names the session it finds here.
        let tab = |name: Option<&str>| {
            let mut call = MethodContext::default();
            call.coordinator_thread = name.map(str::to_owned);
            call
        };
        let read = async |name| f.call_as(DASHBOARD_ATTENTION_METHOD, json!({}), tab(name)).await;
        for _ in 0..DASHBOARD_READS_PER_MINUTE {
            read(Some("one")).await.unwrap();
        }
        assert_eq!(code_of(&read(Some("one")).await.unwrap_err()), "RATE_LIMITED");
        // Two sessions of one credential, and the credential used directly, each have their own.
        read(Some("two")).await.unwrap();
        read(None).await.unwrap();
        assert_eq!(code_of(&read(Some("one")).await.unwrap_err()), "RATE_LIMITED");
    });
}
