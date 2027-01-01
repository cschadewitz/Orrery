//! `usage.summary` (#345) through the real transport and guard: runs are recorded as they end and
//! caught up when asked, a caller sums only the runs it may see, and what is unknown is said. From
//! packages/daemon/test/usage-summary-345.test.ts.

use std::cell::Cell;
use std::rc::Rc;

use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, ResourceScope, RunScope};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, EngineSource};
use orrery_base::{Clock, ErrorCode, FakeClock, Json, json, silent_logger};
use orrery_contracts::agents::registry::AgentRegistry;
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::usage::UsageWindow;
use orrery_model::AGENT_SPEC_SCHEMA;
use orrery_protocol::generated::usage::USAGE_SUMMARY_RESULT_SCHEMA;
use orrery_reads::ReadModel;
use orrery_reads::usage_model::UsageModelOptions;
use orrery_run::orchestrator::OrchestratorControl;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::{Stores, UsageLedger, UsageLedgerOptions, memory_stores};
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;

use crate::security_harness::{empty_engine_with, event};
use crate::support::{request, rpc_as, run};

/// A store with an engine over it that has three agents, and a directory for the ledger.
struct Place {
    dir: TempWorkspace,
    clock: FakeClock,
    stores: Stores,
    orchestrator: Rc<dyn OrchestratorControl>,
    _flags: OnlyFeatures,
}

impl Place {
    fn new() -> Self {
        Self::over(TempWorkspace::new(), only_features(&["usage-ledger"]))
    }

    fn over(dir: TempWorkspace, _flags: OnlyFeatures) -> Self {
        let clock = FakeClock::new();
        let shared: Rc<dyn Clock> = Rc::new(clock.clone());
        let stores = memory_stores(Some(shared.clone()));
        let agents = AgentRegistry::new(shared.clone());
        for (id, driver) in [
            ("claude", "claude-agent-sdk"),
            ("codex", "codex-app-server"),
            ("idle", "acp"),
        ] {
            let agent = json!({ "id": id, "type": "acp", "hostId": "local", "command": "agent", "driver": driver });
            agents.add_agent(AGENT_SPEC_SCHEMA.read(&agent).unwrap()).unwrap();
        }
        let orchestrator = empty_engine_with(stores.clone(), shared, agents);
        Place {
            dir,
            clock,
            stores,
            orchestrator,
            _flags,
        }
    }

    fn files(&self) -> usize {
        std::fs::read_dir(self.dir.path()).unwrap().count()
    }

    async fn append(&self, run_id: &str, kind: &str, payload: Json) {
        self.stores.events.append(event(kind, run_id, payload)).await.unwrap();
    }

    /// A run of `workflow_id` with one turn of `agent_id`, which reports `input` tokens and, for `usd`, a cost.
    async fn start(&self, run_id: &str, workflow_id: &str, agent_id: &str, input: i64, usd: Option<f64>) {
        let workspace = json!({ "hostId": "local", "cwd": "/w" });
        let created = json!({ "workflowId": workflow_id, "workflowVersion": "1", "workspace": workspace, "vars": {} });
        self.append(run_id, "run.created", created).await;
        let scheduled = json!({ "stepRunId": "s", "nodeId": "code", "nodeType": "agent", "attempt": 1 });
        self.append(run_id, "step.scheduled", scheduled).await;
        let opened = json!({ "stepRunId": "s", "sessionId": "a", "agentId": agent_id, "hostId": "local", "cwd": "/w" });
        self.append(run_id, "agent.session.opened", opened).await;
        let turn =
            json!({ "stepRunId": "s", "sessionId": "a", "promptHash": "h", "promptPreview": "p", "followUp": 0 });
        self.append(run_id, "agent.turn.started", turn).await;
        self.report(run_id, input, usd).await;
    }

    async fn report(&self, run_id: &str, input: i64, usd: Option<f64>) {
        let tokens = json!({ "input": input, "cachedInput": 0, "output": 1 });
        let mut update = json!({ "kind": "usage_update", "tokens": tokens });
        if let Some(amount) = usd {
            update["cost"] = json!({ "amount": amount, "currency": "USD" });
        }
        let update = json!({ "stepRunId": "s", "sessionId": "a", "update": update });
        self.append(run_id, "agent.update", update).await;
    }

    async fn finish(&self, run_id: &str) {
        self.append(run_id, "run.completed", json!({ "outcome": "success" }))
            .await;
        self.clock.advance(1000);
    }

    async fn run(&self, run_id: &str, workflow_id: &str, agent_id: &str, input: i64) {
        self.start(run_id, workflow_id, agent_id, input, None).await;
        self.finish(run_id).await;
    }

    fn ledger(&self, clock: Rc<dyn Clock>) -> UsageLedger {
        let options = UsageLedgerOptions {
            clock: Some(clock),
            ..UsageLedgerOptions::default()
        };
        UsageLedger::new(self.dir.path().to_str().unwrap(), options)
    }

    async fn serve(&self, read_only: bool) -> Served {
        self.serve_with(Some(read_only)).await
    }

    /// `ledger`: whether the daemon that has one is read-only.
    async fn serve_with(&self, ledger: Option<bool>) -> Served {
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let token = async |workflows: Grant<String>, permission: Permission| {
            let options = IssueOptions {
                principal: "p".to_owned(),
                permissions: Some(vec![permission]),
                scope: Some(ResourceScope {
                    workflows,
                    runs: RunScope::All,
                    plans: None,
                }),
                ..IssueOptions::default()
            };
            credentials.issue(options).await.unwrap().token
        };
        let reader = token(Grant::All, Permission::RunsRead).await;
        let build = token(Grant::Only(vec!["build".to_owned()]), Permission::RunsRead).await;
        let none = token(Grant::All, Permission::AgentsRead).await;
        let usage = self.ledger(Rc::new(self.clock.clone()));
        let engine = EngineSource::new(self.orchestrator.clone());
        let mut sources = MethodSources::new("test", vec![orrery_protocol::DaemonCapability::RunsRead]);
        sources.reads = Some(Rc::new(ReadModel::new(self.orchestrator.clone(), None)));
        sources.source = Some(engine.clone());
        let auth = TokenAuthOptions::new(credentials, OwnershipStore::in_memory(), engine);
        let daemon = start_daemon(DaemonOptions {
            usage: ledger.map(|read_only| UsageModelOptions {
                orchestrator: self.orchestrator.clone(),
                ledger: usage.clone(),
                logger: silent_logger(),
                read_only,
            }),
            ..DaemonOptions::new(sources, DaemonAuthOptions::Token(auth))
        });
        Served {
            daemon: daemon.await.unwrap(),
            ledger: usage,
            reader,
            build,
            none,
            asked: Cell::new(0),
        }
    }
}

struct Served {
    daemon: DaemonHandle,
    ledger: UsageLedger,
    reader: String,
    build: String,
    none: String,
    asked: Cell<i64>,
}

impl Served {
    async fn call(&self, token: &str, method: &str, params: Json) -> Json {
        self.asked.update(|asked| asked + 1);
        rpc_as(&self.daemon, token, &request(self.asked.get(), method, params)).await
    }

    async fn summary_as(&self, token: &str, params: Json) -> Json {
        let answer = self.call(token, "usage.summary", params).await;
        assert_eq!(answer.get("error"), None, "{answer}");
        let result = answer["result"].clone();
        assert!(USAGE_SUMMARY_RESULT_SCHEMA.accepts(&result), "{result}");
        result
    }

    async fn summary(&self, params: Json) -> Json {
        self.summary_as(&self.reader, params).await
    }
}

/// One field of each of the list's rows.
fn each(list: &Json, field: &str) -> Vec<Json> {
    let rows = list.as_array().unwrap().iter();
    rows.map(|row| row[field].clone()).collect()
}

#[test]
fn catches_up_on_runs_from_before_it_listened_and_on_one_still_going_and_counts_none_twice() {
    run(async {
        let place = Place::new();
        place.start("run-1", "build", "claude", 100, Some(0.5)).await;
        place.finish("run-1").await;
        place.start("run-2", "build", "codex", 10, None).await;
        let served = place.serve(false).await;

        let first = served.summary(json!({ "by": "agent" })).await;
        let total = &first["total"];
        assert_eq!(total["turns"], json!(2));
        assert_eq!(
            total["tokens"],
            json!({ "input": 110, "cachedInput": 0, "output": 2, "reported": 2, "partial": 0, "carried": 0, "unknown": 0 })
        );
        let cost = json!({
            "actual": [],
            "estimated": [{ "currency": "USD", "amount": 0.5 }],
            "actualTurns": 0,
            "estimatedTurns": 1,
            "carried": 0,
            "unknown": 1,
        });
        assert_eq!(total["cost"], cost);
        assert_eq!(each(&first["groups"], "key"), [json!("claude"), json!("codex")]);
        assert_eq!(each(&first["groups"], "turns"), [json!(1), json!(1)]);
        assert_eq!(first["missingRuns"], json!(0));
        // Only the agents that ran, each with what its own route can say.
        let sources = json!([
            {
                "agentId": "claude", "tokens": "reported", "cost": "estimated", "balance": "unavailable",
                "quota": "at-limit", "resetTime": "at-limit",
            },
            {
                "agentId": "codex", "tokens": "reported", "cost": "unavailable", "balance": "unavailable",
                "quota": "reported", "resetTime": "reported",
            },
        ]);
        assert_eq!(first["sources"], sources);

        place.report("run-2", 30, None).await;
        for ended in [false, true] {
            if ended {
                place.finish("run-2").await;
            }
            let total = &served.summary(json!({})).await["total"];
            assert_eq!((&total["turns"], &total["tokens"]["input"]), (&json!(2), &json!(130)));
        }
        let entries = served.ledger.entries(&UsageWindow::default()).await.unwrap();
        let going = entries.iter().find(|entry| entry.run_id == "run-2").unwrap();
        assert_eq!(served.ledger.history(&going.id, &going.at).await.unwrap().len(), 2);
        served.daemon.close().await.unwrap();
    });
}

#[test]
fn records_a_run_as_it_ends_without_being_asked_and_has_done_so_when_the_daemon_closes() {
    run(async {
        let place = Place::new();
        let served = place.serve(false).await;
        place.run("run-1", "build", "claude", 100).await;
        served.daemon.close().await.unwrap();
        let entries = served.ledger.entries(&UsageWindow::default()).await.unwrap();
        assert_eq!(entries.iter().map(|entry| &entry.run_id).collect::<Vec<_>>(), ["run-1"]);
    });
}

#[test]
fn sums_only_the_runs_a_restricted_caller_may_see_and_refuses_one_that_may_read_none() {
    run(async {
        let place = Place::new();
        place.run("run-1", "build", "claude", 100).await;
        place.run("run-2", "secret", "codex", 7).await;
        let served = place.serve(false).await;
        let by = json!({ "by": "workflow" });
        let all = served.summary(by.clone()).await;
        assert_eq!(each(&all["groups"], "key"), [json!("build"), json!("secret")]);
        let seen = served.summary_as(&served.build, by).await;
        assert_eq!(seen["total"]["tokens"]["input"], json!(100));
        assert_eq!(each(&seen["groups"], "key"), [json!("build")]);
        let text = seen.to_string();
        assert!(!text.contains("secret") && !text.contains("codex"), "{text}");
        let refused = served.call(&served.none, "usage.summary", json!({})).await;
        assert_eq!(refused["error"]["code"], json!("AUTH_FORBIDDEN"));
        served.daemon.close().await.unwrap();
    });
}

/// The input tokens of a summary, its turns and the runs it may be missing.
async fn told(served: &Served) -> (Json, Json, Json) {
    let summary = served.summary(json!({})).await;
    let total = &summary["total"];
    (
        total["tokens"]["input"].clone(),
        total["turns"].clone(),
        summary["missingRuns"].clone(),
    )
}

/// What a read-only daemon, one that records and a read-only one after it say.
async fn told_by_three(place: &Place) -> [(Json, Json, Json); 3] {
    let mut all = Vec::new();
    for read_only in [true, false, true] {
        let served = place.serve(read_only).await;
        all.push(told(&served).await);
        served.daemon.close().await.unwrap();
    }
    all.try_into().unwrap()
}

#[test]
fn does_not_take_a_run_for_recorded_whose_prefix_was_written_after_it_had_ended() {
    run(async {
        let place = Place::new();
        place.start("run-1", "build", "claude", 10, None).await;
        // A summary read this much and stalled: it is written at a time when the run had ended long ago. Whoever
        // should record the end failed.
        let later = place.clock.now() + 24 * 3600 * 1000;
        let ledger = place.ledger(Rc::new(FakeClock::at(later)));
        ledger.record_run(place.stores.events.clone(), "run-1").await.unwrap();
        place.report("run-1", 70, Some(0.5)).await;
        place.finish("run-1").await;

        let of = |input: i64, missing: i64| (json!(input), json!(1), json!(missing));
        assert_eq!(told_by_three(&place).await, [of(10, 1), of(70, 0), of(70, 0)]);
    });
}

#[test]
fn takes_nothing_recorded_from_another_log_for_a_runs_own_and_shows_it_to_no_caller_limited_to_some() {
    run(async {
        let place = Place::new();
        place.run("run-1", "secret", "codex", 7).await;
        let served = place.serve(false).await;
        assert_eq!(told(&served).await, (json!(7), json!(1), json!(0)));
        served.daemon.close().await.unwrap();

        // The same run id with another log, of a workflow that `build` may read: no turn yet, then as many as
        // before.
        let place = Place::over(place.dir, place._flags);
        place.run("run-2", "build", "claude", 100).await;
        let created = json!({ "workflowId": "build", "workflowVersion": "1", "workspace": { "hostId": "local", "cwd": "/w" }, "vars": {} });
        place.append("run-1", "run.created", created).await;
        let all_told = async || {
            for read_only in [false, true] {
                let served = place.serve(read_only).await;
                let seen = served.summary_as(&served.build, json!({ "by": "workflow" })).await;
                assert_eq!(seen["total"]["turns"], 1);
                assert_eq!(seen["total"]["tokens"]["input"], 100);
                assert_eq!(seen["missingRuns"], 1);
                let seen = seen.to_string();
                assert!(!seen.contains("secret") && !seen.contains("codex"), "{seen}");
                // Who may see every run still sees what the old one used.
                assert_eq!(told(&served).await, (json!(107), json!(2), json!(1)));
                served.daemon.close().await.unwrap();
            }
        };
        all_told().await;
        let at = json!({ "stepRunId": "s", "sessionId": "b" });
        for (kind, more) in [
            (
                "step.scheduled",
                json!({ "stepRunId": "s", "nodeId": "code", "nodeType": "agent", "attempt": 1 }),
            ),
            (
                "agent.session.opened",
                json!({ "agentId": "claude", "hostId": "local", "cwd": "/w" }),
            ),
            (
                "agent.turn.started",
                json!({ "promptHash": "h", "promptPreview": "p", "followUp": 0 }),
            ),
            ("run.completed", json!({ "outcome": "success" })),
        ] {
            let mut payload = more;
            if kind.starts_with("agent.") {
                for (name, value) in at.as_object().unwrap() {
                    payload[name] = value.clone();
                }
            }
            place.append("run-1", kind, payload).await;
        }
        all_told().await;
    });
}

/// A clock that takes the ledger's lock away the second time it is asked: when the writer comes to the second
/// month.
struct Losing {
    clock: FakeClock,
    lock: String,
    asked: Cell<usize>,
}

impl Clock for Losing {
    fn now(&self) -> i64 {
        self.asked.update(|asked| asked + 1);
        if self.asked.get() == 2 {
            std::fs::remove_dir_all(&self.lock).unwrap();
        }
        self.clock.now()
    }
}

#[test]
fn finishes_a_run_whose_recording_was_cut_short_between_two_months_and_says_it_is_missing_until_then() {
    run(async {
        let place = Place::new();
        place.start("run-1", "build", "claude", 10, None).await;
        place.clock.advance(40 * 24 * 3600 * 1000);
        let turn =
            json!({ "stepRunId": "s", "sessionId": "a", "promptHash": "h", "promptPreview": "p", "followUp": 1 });
        place.append("run-1", "agent.turn.started", turn).await;
        place.finish("run-1").await;
        let lock = place.dir.path().join("usage/record.lock");
        let cut = place.ledger(Rc::new(Losing {
            clock: place.clock.clone(),
            lock: lock.to_str().unwrap().to_owned(),
            asked: Cell::new(0),
        }));
        let error = cut.record_run(place.stores.events.clone(), "run-1").await.unwrap_err();
        assert!(error.is(ErrorCode::StoreLockLost), "{error:?}");

        let of = |turns: i64, missing: i64| (json!(10), json!(turns), json!(missing));
        assert_eq!(told_by_three(&place).await, [of(1, 1), of(2, 0), of(2, 0)]);
    });
}

#[test]
fn takes_a_windows_start_and_leaves_out_its_end() {
    run(async {
        let place = Place::new();
        let from = place.clock.iso_now();
        place.run("run-1", "build", "claude", 1).await;
        let middle = place.clock.iso_now();
        place.run("run-2", "build", "claude", 10).await;
        let served = place.serve(false).await;
        let input = async |window: Json| served.summary(window).await["total"]["tokens"]["input"].clone();
        assert_eq!(input(json!({ "from": from, "to": middle })).await, json!(1));
        assert_eq!(input(json!({ "from": middle })).await, json!(10));
        let backwards = json!({ "from": middle, "to": from });
        let refused = served.call(&served.reader, "usage.summary", backwards).await;
        assert!(refused.get("error").is_some(), "{refused}");
        served.daemon.close().await.unwrap();
    });
}

#[test]
fn writes_nothing_on_a_read_only_daemon_and_says_a_run_may_be_missing() {
    run(async {
        let place = Place::new();
        place.run("run-1", "build", "claude", 100).await;
        let served = place.serve(true).await;
        let summary = served.summary(json!({})).await;
        assert_eq!(
            (&summary["total"]["turns"], &summary["missingRuns"]),
            (&json!(0), &json!(1))
        );
        served.daemon.close().await.unwrap();
        assert_eq!(place.files(), 0);
    });
}

#[test]
fn is_listed_only_with_a_ledger() {
    run(async {
        let place = Place::new();
        for ledger in [Some(false), None] {
            let served = place.serve_with(ledger).await;
            let hello = json!({ "client": "test", "protocol": { "major": 2, "minor": 0 } });
            let answer = served.call(&served.reader, "hello", hello).await;
            let methods = answer["result"]["methods"].as_array().unwrap();
            assert_eq!(methods.contains(&json!("usage.summary")), ledger.is_some());
            served.daemon.close().await.unwrap();
        }
    });
}
