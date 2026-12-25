//! packages/engine/test/memory-consolidation-budget-1402.test.ts: consolidation's per-request spend cap
//! (#1402, `memory.consolidate.maxBudgetUsd`). Each attempt's agent step is capped at what earlier
//! attempts left, counted from what the agent reported (a session that reported nothing counts as its
//! whole cap); a request with nothing left is never tried again; an agent that cannot enforce a cap is
//! refused before it starts. A stand-in agent reports the spend, so nothing here calls a provider.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Json, OrreryError, Promise, Resolver, Result, Subscription, SystemClock, json, silent_logger};
use orrery_memory::*;
use orrery_model::*;
use orrery_store::*;
use orrery_testkit::{local, until};
use pretty_assertions::assert_eq;

use super::consolidation_support::*;
use super::support::*;

const SPENT_ALL: &str = "has spent or reserved all of its budget";

/// `toBeCloseTo(expected, 10)`
#[track_caller]
fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 5e-11, "{actual} is not {expected}");
}

fn text(value: &(impl serde::Serialize + ?Sized)) -> String {
    orrery_js::json::stringify(value)
}

/// `settings()` with a per-request cap.
fn capped(max_budget_usd: f64) -> MemoryConsolidationSettings {
    MemoryConsolidationSettings {
        max_budget_usd: Some(max_budget_usd),
        ..settings()
    }
}

fn turn(reports: f64) -> Turn {
    Turn {
        reports: Some(reports),
        ..Turn::default()
    }
}

/// A consolidator whose agent enforces caps and takes `turns`, and a request of the owner's that ended.
async fn budgeted(live: MemoryConsolidationSettings, turns: impl Into<Vec<Turn>>) -> (Fixture, Request) {
    let f = fixture(Some(live));
    f.world.enforces_caps.set(true);
    *f.world.turns.borrow_mut() = turns.into();
    let twice = [said("Use pnpm, not npm."), said("Again: Use pnpm, not npm.")];
    let Ended { request, answers, .. } = ended_request_of(&f.stores, OWNER, "req_b", &twice).await;
    let candidates = json!([pnpm(&answers)]);
    f.world.answers(move |_| Some(candidates.clone()));
    (f, request)
}

impl Fixture {
    /// The cap of each session that was opened.
    fn caps(&self) -> Vec<Option<f64>> {
        self.world.caps.borrow().clone()
    }

    fn launches(&self) -> usize {
        self.world.launched.borrow().len()
    }

    async fn learned(&self) -> Vec<Arc<MemoryEntry>> {
        let mut entries = self.entries().await;
        entries.retain(|entry| entry.text == "Use pnpm, not npm.");
        entries
    }

    /// What the request's consolidations spent, under a cap of `cap`.
    async fn spend(&self, request: &Request, cap: f64) -> ConsolidationSpend {
        spend(&self.stores, &request.id, cap, &[]).await
    }

    /// The launch var the `index`th consolidation was created with.
    async fn launch(&self, index: usize) -> Json {
        self.state(index).await.run.vars[MEMORY_CONSOLIDATION_VAR].clone()
    }
}

async fn spend(stores: &Stores, request_id: &str, cap: f64, held: &[&str]) -> ConsolidationSpend {
    let held: HashSet<String> = held.iter().map(|&step| step.to_owned()).collect();
    consolidation_spend(&*stores.events, request_id, cap, &held)
        .await
        .unwrap()
}

/// The launch var of a consolidation started past the consolidator.
fn by_hand(request: &Request, max_budget_usd: f64) -> Json {
    json!({ "consolidation": {
        "requestId": request.id, "runId": request.program_run_id, "maxBudgetUsd": max_budget_usd,
    } })
}

mod the_per_request_spend_cap {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn caps_the_agent_step_at_the_per_request_budget_and_records_the_grant_with_the_run() {
        local(async {
            let (f, request) = budgeted(capped(0.5), [turn(0.12)]).await;
            f.settle(&request).await;
            assert_eq!(f.state(0).await.run.status, RunStatus::Completed);
            assert_eq!(f.caps(), [Some(0.5)]);
            let launch = f.launch(0).await;
            assert_eq!(launch["requestId"], request.id);
            assert_eq!(launch["maxBudgetUsd"], 0.5);
            assert_eq!(f.learned().await.len(), 1);
            // What it spent is kept as a number in its record, and counted.
            let expected = ConsolidationSpend {
                spent_usd: 0.12,
                attempts: 1,
                unreported: 0,
            };
            assert_eq!(f.spend(&request, 0.5).await, expected);
        });
    }

    #[test]
    fn gives_a_retry_only_what_the_failed_attempt_left() {
        local(async {
            let crash = Turn {
                then: Then::Crash,
                ..turn(0.3)
            };
            let (f, request) = budgeted(capped(1.0), [crash, turn(0.1)]).await;
            f.settle(&request).await;
            assert_eq!(f.state(0).await.run.status, RunStatus::Failed);
            assert_eq!(f.learned().await, []);
            f.restart().await;
            assert_eq!(f.launches(), 2);
            assert_eq!(f.state(1).await.run.status, RunStatus::Completed);
            close(f.caps()[1].unwrap(), 0.7);
            assert_eq!(f.learned().await.len(), 1);
        });
    }

    #[test]
    fn never_tries_a_request_again_once_a_cap_ended_it_and_writes_nothing() {
        local(async {
            let cap = Turn {
                then: Then::Cap,
                ..turn(0.2)
            };
            let (f, request) = budgeted(capped(0.25), [cap]).await;
            f.settle(&request).await;
            assert_eq!(f.state(0).await.run.status, RunStatus::Failed);
            assert_eq!(f.learned().await, []);
            // The cap failure's spend (above the cap: the call that crosses it is spent) is counted.
            close(f.spend(&request, 0.25).await.spent_usd, 0.3);
            f.restart().await;
            f.settle(&request).await;
            assert_eq!(f.launches(), 1);
            assert_eq!(f.caps().len(), 1);
            let told = "memory consolidation of this request spent its budget; it is not tried again";
            let infos = f.world.lines.at(orrery_base::LogLevel::Info);
            assert!(infos.iter().any(|message| message == told), "{infos:?}");
        });
    }

    #[test]
    fn counts_a_session_that_reported_no_spend_as_its_whole_cap() {
        local(async {
            let silent = Turn {
                then: Then::Crash,
                ..Turn::default()
            };
            let (f, request) = budgeted(capped(0.4), [silent]).await;
            f.settle(&request).await;
            let expected = ConsolidationSpend {
                spent_usd: 0.4,
                attempts: 1,
                unreported: 1,
            };
            assert_eq!(f.spend(&request, 0.4).await, expected);
            f.restart().await;
            assert_eq!(f.launches(), 1);
        });
    }

    /// TS: "refuses the step before it starts when the cap shrank below what was spent, and asks each step"
    #[test]
    fn refuses_the_step_before_it_starts_when_the_cap_shrank_below_what_was_spent() {
        local(async {
            // The first attempt failed after spending 0.3 under a cap of 1; the owner then lowered the cap.
            let crash = Turn {
                then: Then::Crash,
                ..turn(0.3)
            };
            let (f, request) = budgeted(capped(1.0), [crash]).await;
            f.settle(&request).await;
            // Started by hand past the consolidator's own check, as a lowered cap that landed between its
            // check and the step would be: the step asks again, and nothing opens.
            *f.world.live.borrow_mut() = Some(capped(0.2));
            let vars = by_hand(&request, 0.7);
            let run_id = f.world.start("memory-consolidate", vars, None).await;
            let state = f.world.drive(&run_id, &f.consolidator).await;
            assert_eq!(state.run.status, RunStatus::Failed);
            assert!(text(&state.steps).contains(SPENT_ALL), "{}", text(&state.steps));
            assert_eq!(f.caps().len(), 1);
        });
    }

    #[test]
    fn refuses_an_agent_that_cannot_enforce_the_cap_before_it_starts_nothing_spent_nothing_written() {
        local(async {
            let (f, request) = budgeted(capped(0.5), [turn(0.1)]).await;
            f.world.enforces_caps.set(false);
            f.settle(&request).await;
            let state = f.state(0).await;
            assert_eq!(state.run.status, RunStatus::Failed);
            let refused = "only an agent with driver: claude-agent-sdk";
            assert!(text(&state).contains(refused), "{}", text(&state));
            assert_eq!(f.caps(), []);
            assert_eq!(f.learned().await, []);
            let expected = ConsolidationSpend {
                spent_usd: 0.0,
                attempts: 1,
                unreported: 0,
            };
            assert_eq!(f.spend(&request, 0.5).await, expected);
        });
    }

    #[test]
    fn leaves_an_uncapped_consolidation_as_it_was_no_cap_reaches_the_agent_none_is_recorded() {
        local(async {
            let (f, request) = budgeted(settings(), [turn(3.0)]).await;
            f.world.enforces_caps.set(false);
            f.settle(&request).await;
            assert_eq!(f.state(0).await.run.status, RunStatus::Completed);
            assert_eq!(f.caps(), [None]);
            assert_eq!(f.launch(0).await.get("maxBudgetUsd"), None);
        });
    }
}

mod a_cancelled_consolidation {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn leaves_memory_unchanged_and_is_retried_at_the_next_start_within_what_the_cancelled_attempt_left() {
        local(async {
            let (f, request) = budgeted(capped(0.5), []).await;
            // The first attempt reports a spend, then the run is cancelled while its agent's turn is open.
            let world = Rc::downgrade(&f.world);
            let cancelled = Turn {
                then: Then::UntilCancelled,
                meanwhile: Some(Rc::new(move || {
                    let world = world.upgrade().unwrap();
                    orrery_base::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        world.cancel(&world.launched(0), "stopped by hand");
                    });
                })),
                ..turn(0.15)
            };
            *f.world.turns.borrow_mut() = vec![cancelled, turn(0.05)];
            let before = f.events().await;
            f.settle(&request).await;
            assert_eq!(f.state(0).await.run.status, RunStatus::Cancelled);
            // Nothing reached memory: no proposal, no consolidation event, no confirmation.
            assert_eq!(f.events().await, before);
            assert_eq!(f.learned().await, []);
            // What the cancelled attempt spent stays counted.
            let spent = f.spend(&request, 0.5).await;
            assert_eq!((spent.attempts, spent.unreported), (1, 0));
            close(spent.spent_usd, 0.15);
            // The next start retries it, capped at what is left, and this time it is written.
            f.restart().await;
            assert_eq!(f.launches(), 2);
            assert_eq!(f.state(1).await.run.status, RunStatus::Completed);
            let [first, second] = f.caps()[..] else {
                panic!("{:?}", f.caps());
            };
            assert_eq!(first, Some(0.5));
            close(second.unwrap(), 0.35);
            let learned = f.learned().await;
            assert_eq!(learned.len(), 1);
            assert_eq!(learned[0].status, MemoryStatus::Proposed);
            // And once written, a later start has nothing left to do for it.
            f.restart().await;
            assert_eq!(f.launches(), 2);
        });
    }
}

mod reserved_and_remembered {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn keeps_what_earlier_attempts_spent_when_the_configured_workflow_changes() {
        local(async {
            let crash = Turn {
                then: Then::Crash,
                ..turn(0.3)
            };
            let (f, request) = budgeted(capped(1.0), [crash, turn(0.1)]).await;
            f.settle(&request).await;
            assert_eq!(f.state(0).await.run.status, RunStatus::Failed);
            // The owner points consolidation at another workflow: the request's earlier spend still counts.
            let renamed = MEMORY_CONSOLIDATE.replacen("id: memory-consolidate", "id: memory-consolidate-v2", 1);
            f.world.register(&renamed);
            *f.world.live.borrow_mut() = Some(MemoryConsolidationSettings {
                workflow: "memory-consolidate-v2".to_owned(),
                ..capped(1.0)
            });
            f.restart().await;
            assert_eq!(f.launches(), 2);
            let second = f.state(1).await.run;
            assert_eq!(second.workflow_id, "memory-consolidate-v2");
            assert_eq!(second.status, RunStatus::Completed);
            close(f.caps()[1].unwrap(), 0.7);
        });
    }

    #[test]
    fn reserves_the_grant_for_one_step_a_second_step_running_beside_it_gets_nothing_and_opens_nothing() {
        local(async {
            let (hold, open) = Promise::with_resolver();
            let held = Turn {
                hold: Some(hold),
                ..turn(0.1)
            };
            let (f, request) = budgeted(capped(0.5), [held, turn(0.1)]).await;
            f.world.register(
                r#"
id: consolidate-pair
name: Two capped steps side by side
version: "1"
start: s
nodes:
  s: { type: start }
  pair:
    type: parallel
    concurrency: 2
    failFast: false
    branches:
      a: { graph: { start: s, nodes: { s: { type: start }, w: { type: agent, agent: { id: keeper }, prompt: "a" }, e: { type: end } }, edges: [{ from: s, to: w }, { from: w, to: e }] } }
      b: { graph: { start: s, nodes: { s: { type: start }, w: { type: agent, agent: { id: keeper }, prompt: "b" }, e: { type: end } }, edges: [{ from: s, to: w }, { from: w, to: e }] } }
  e: { type: end }
edges: [{ from: s, to: pair }, { from: pair, to: e }]
"#,
            );
            let run_id = f.world.start("consolidate-pair", by_hand(&request, 0.5), None).await;
            let (world, consolidator) = (f.world.clone(), f.consolidator.clone());
            let run = orrery_base::spawn(async move { world.drive(&run_id, &consolidator).await });
            // Both steps ask before the first one's turn ends.
            until(|| f.world.asked.borrow().len() == 2).await;
            open.resolve(());
            let state = run.await.unwrap();
            let mut asked = f.world.asked.borrow().clone();
            asked.sort_by(|a, b| a.partial_cmp(b).unwrap());
            assert_eq!(asked, [Some(0.0), Some(0.5)]);
            assert_eq!(f.caps(), [Some(0.5)]);
            let mut refused = 0;
            for child in state.steps.values().flat_map(|step| &step.child_run_ids) {
                refused += usize::from(text(&f.world.state(child).await).contains(SPENT_ALL));
            }
            assert_eq!(refused, 1);
            // Released when the first step ended: what it spent is the record's from then on.
            let left = consolidation_budget_left(&*f.stores.events, &capped(0.5), &request.id, &IndexMap::new())
                .await
                .unwrap();
            close(left.unwrap(), 0.4);
        });
    }
}

/// An event store whose `list_runs`, once `pause` is set, tells `reached` and waits for `gate`.
struct Paused {
    events: Rc<dyn EventStore>,
    pause: Cell<bool>,
    reached: Resolver<()>,
    gate: Promise<()>,
}

#[async_trait(?Send)]
impl EventStore for Paused {
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        self.events.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.events.read(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        if self.pause.get() {
            self.reached.resolve(());
            self.gate.clone().await;
        }
        self.events.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.events.subscribe(listener, filter)
    }
}

/// TS: "a reservation released while what is left is read (#1402 review)", "counts the released step once:
/// by its reservation in that read, by its spend after"
#[test]
fn a_reservation_released_while_what_is_left_is_read_counts_the_step_once() {
    local(async {
        let stores = memory_stores(None);
        // The history read can be paused: `list_runs` waits on `gate` once `pause` is set.
        let (paused, reached) = Promise::with_resolver();
        let (gate, resume) = Promise::with_resolver();
        let events = Rc::new(Paused {
            events: stores.events.clone(),
            pause: Cell::new(false),
            reached,
            gate,
        });
        let consolidator = MemoryConsolidator::new(MemoryConsolidatorOptions {
            source: MemoryConsolidationSource {
                memory: service(&stores),
                place: Rc::new(|_| place()),
                settings: Rc::new(|_| Some(capped(0.5))),
                admission_gates: None,
            },
            stores: Rc::new(Stores {
                events: events.clone(),
                ..stores.clone()
            }),
            launch: Rc::new(|_| Box::pin(async { Err(OrreryError::plain("not here")) })),
            logger: silent_logger(),
            catch_up_limit: None,
            catch_up_window_ms: None,
            clock: Rc::new(SystemClock),
        });
        let launch = json!({ "requestId": "req_r", "runId": "run_req_r", "maxBudgetUsd": 0.5 });
        append(&stores, created("run_c", json!({ "consolidation": launch }), json!({}))).await;
        let ask = async |step_run_id: &str| {
            let request = ConsolidationBudgetRequest {
                run_id: "run_c".to_owned(),
                step_run_id: step_run_id.to_owned(),
                launch: launch.clone(),
                admitted: None,
            };
            consolidator.budget(request).await.unwrap().unwrap()
        };
        let first = ask("st_1").await;
        assert_eq!(first.max_budget_usd, 0.5);
        // The first step runs and reports what it spent.
        append(&stores, started("run_c", "st_1", "sess_1")).await;
        append(&stores, spent("run_c", "st_1", "sess_1", 0.2)).await;
        // A second step asks; while its read of the record is paused, the first step settles.
        events.pause.set(true);
        let settles = async {
            paused.await;
            first.release();
            resume.resolve(());
        };
        let (second, ()) = tokio::join!(ask("st_2"), settles);
        // The first step's reservation (0.5) is counted, and its 0.2 is not counted beside it.
        assert_eq!(second.max_budget_usd, 0.0);
        events.pause.set(false);
        second.release();
        // From then on the record counts what it spent, once.
        close(ask("st_3").await.max_budget_usd, 0.3);
    });
}

/// TS: "a consolidation turned off after it was admitted (#1402 review)", "opens no further agent: off is
/// refused, never run without the cap"
#[test]
fn a_consolidation_turned_off_after_it_was_admitted_opens_no_further_agent() {
    local(async {
        let (f, request) = budgeted(capped(0.5), []).await;
        // The owner turns consolidation off (or pauses learning) while the first step runs.
        let world = Rc::downgrade(&f.world);
        let turned_off = Turn {
            meanwhile: Some(Rc::new(move || world.upgrade().unwrap().turn_off())),
            ..turn(0.1)
        };
        *f.world.turns.borrow_mut() = vec![turned_off, turn(0.1)];
        f.world.register(
            r#"
id: consolidate-two
name: Two capped steps in a row
version: "1"
start: s
nodes:
  s: { type: start }
  a: { type: agent, agent: { id: keeper }, prompt: "a" }
  b: { type: agent, agent: { id: keeper }, prompt: "b" }
  e: { type: end }
edges: [{ from: s, to: a }, { from: a, to: b }, { from: b, to: e }]
"#,
        );
        let run_id = f.world.start("consolidate-two", by_hand(&request, 0.5), None).await;
        let state = f.world.drive(&run_id, &f.consolidator).await;
        assert_eq!(state.run.status, RunStatus::Failed);
        assert_eq!(f.caps(), [Some(0.5)]);
        let b = state.steps.values().find(|step| step.node_id == "b").unwrap();
        let error = b.error.as_ref().unwrap();
        assert_eq!(error.code, "NOT_SUPPORTED");
        assert_eq!(error.details.as_ref().unwrap()["reason"], "consolidation-off");
    });
}

mod the_settings_spend_cap {
    use orrery_core::util::yaml;
    use orrery_schema::Parse;
    use pretty_assertions::assert_eq;

    use super::*;

    fn memory(max_budget_usd: Option<f64>) -> OrreryConfigMemory {
        let mut consolidate = json!({ "enabled": true });
        if let Some(cap) = max_budget_usd {
            consolidate["maxBudgetUsd"] = json!(cap);
        }
        let config = OrreryConfig::parse(&json!({ "memory": { "consolidate": consolidate } })).unwrap();
        config.memory.unwrap()
    }

    #[test]
    fn holds_the_lower_cap_of_the_live_and_the_admitted_configuration_and_a_cap_either_one_sets() {
        let cap = |live, admitted| {
            let admitted = AdmittedMemory {
                memory: Some(memory(admitted)),
            };
            let both = consolidation_settings(Some(&memory(live)), Some(&admitted));
            both.unwrap().max_budget_usd
        };
        assert_eq!(cap(Some(0.5), Some(2.0)), Some(0.5));
        assert_eq!(cap(Some(2.0), Some(0.5)), Some(0.5));
        assert_eq!(cap(None, Some(0.5)), Some(0.5));
        assert_eq!(cap(Some(0.5), None), Some(0.5));
        assert_eq!(cap(None, None), None);
    }

    #[test]
    fn takes_only_a_positive_finite_cap_of_at_most_100_dollars() {
        // As a configuration file writes them: JSON has no form for an infinite number.
        let config = |cap: &str| {
            let read = yaml::parse(&format!("memory: {{ consolidate: {{ maxBudgetUsd: {cap} }} }}")).unwrap();
            OrreryConfig::parse(&read)
        };
        for bad in ["0", "-1", "101", ".inf"] {
            assert!(config(bad).is_err(), "{bad}");
        }
        assert!(config("100").is_ok());
    }
}

fn created(run_id: &str, vars: Json, extra: Json) -> Json {
    let payload = json!({
        "workflowId": "memory-consolidate", "workflowVersion": "1",
        "workspace": { "hostId": "local", "cwd": "/w" }, "vars": vars,
    });
    json!({ "type": "run.created", "runId": run_id, "payload": with(payload, extra) })
}

fn started(run_id: &str, step_run_id: &str, session_id: &str) -> Json {
    json!({ "type": "agent.turn.started", "runId": run_id, "payload": {
        "stepRunId": step_run_id, "sessionId": session_id, "promptHash": "h", "promptPreview": "p", "followUp": 0,
    } })
}

fn spent_in(currency: &str, run_id: &str, step_run_id: &str, session_id: &str, amount: f64) -> Json {
    let update = json!({ "kind": "usage_update", "cost": { "amount": amount, "currency": currency } });
    let payload = json!({ "stepRunId": step_run_id, "sessionId": session_id, "update": update });
    json!({ "type": "agent.update", "runId": run_id, "payload": payload })
}

fn spent(run_id: &str, step_run_id: &str, session_id: &str, amount: f64) -> Json {
    spent_in("USD", run_id, step_run_id, session_id, amount)
}

/// TS: "consolidationSpend", "counts the runs below a consolidation, and only Orrery's consolidations of
/// that request"
#[test]
fn spend_counts_the_runs_below_a_consolidation_and_only_orrerys_consolidations_of_that_request() {
    local(async {
        let stores = memory_stores(None);
        let mine = || json!({ "consolidation": { "requestId": "req_1", "maxBudgetUsd": 0.5 } });
        let actor = json!({ "principalId": OWNER, "credentialId": format!("cred-{OWNER}") });
        let events = [
            created("run_root", mine(), json!({})),
            started("run_root", "st_a", "sess_a"),
            spent("run_root", "st_a", "sess_a", 0.05),
            spent("run_root", "st_a", "sess_a", 0.1), // cumulative: the most counts
            created("run_child", mine(), json!({ "parentRunId": "run_root" })),
            started("run_child", "st_b", "sess_b"),
            spent("run_child", "st_b", "sess_b", 0.2),
            created("run_grandchild", json!({}), json!({ "parentRunId": "run_child" })),
            started("run_grandchild", "st_c", "sess_c"), // reported nothing: the root's grant
            // A session that never took a turn spent nothing; a cost in another currency is not dollars.
            spent("run_root", "st_x", "sess_x", 9.0),
            started("run_root", "st_e", "sess_e"),
            spent_in("EUR", "run_root", "st_e", "sess_e", 0.01),
            // Counted: an attempt under a workflow configured earlier.
            created("run_older", mine(), json!({ "workflowId": "consolidate-v1" })),
            started("run_older", "st_o", "sess_o"),
            spent("run_older", "st_o", "sess_o", 0.04),
            // Not counted here: a step holding a reservation (the caller counts the reservation).
            started("run_root", "st_held", "sess_held"),
            // Not counted: another request's, a person's run.
            created(
                "run_other",
                json!({ "consolidation": { "requestId": "req_2" } }),
                json!({}),
            ),
            started("run_other", "st_d", "sess_d"),
            created("run_person", mine(), json!({ "actor": actor })),
            started("run_person", "st_f", "sess_f"),
        ];
        for event in events {
            append(&stores, event).await;
        }
        let held = spend(&stores, "req_1", 7.0, &["st_held"]).await;
        assert_eq!((held.attempts, held.unreported), (2, 2));
        close(held.spent_usd, 0.1 + 0.2 + 0.5 + 0.5 + 0.04);
        // Without the reservation, the held step's silent session counts as its run's whole grant.
        assert_eq!(spend(&stores, "req_1", 7.0, &[]).await.unreported, 3);
        // A run started without a cap counts an unreported session at the cap asked about.
        let uncapped = ConsolidationSpend {
            spent_usd: 7.0,
            attempts: 1,
            unreported: 1,
        };
        assert_eq!(spend(&stores, "req_2", 7.0, &[]).await, uncapped);
    });
}
