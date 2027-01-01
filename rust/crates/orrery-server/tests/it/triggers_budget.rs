//! Feedback triggers' reads stay inside one answer whatever the stores hold (#1852, protocol 2.79).
//! A synthetic source far larger than any page: hundreds of bindings with long reviewer lists and
//! branch patterns, and one binding with hundreds of lanes whose batches carry hundreds of events and
//! dozens of effects, every id as long as its schema allows and full of characters JSON must escape.
//! Through the real transport, each encoded response is at most `TRIGGERS_RESULT_MAX_BYTES`, every
//! cursor is followed to the end, each binding and lane arrives exactly once, and everything a view
//! leaves out is counted. Synthetic ids only. (packages/daemon/test/triggers-budget-1852.test.ts)

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_auth::principal::PresetName;
use orrery_base::{Json, Result, json};
use orrery_core::features::only_features;
use orrery_js::json::stringify;
use orrery_model::{
    FeedbackBatch, FeedbackBatchEvent, FeedbackBinding, FeedbackDispatchIntent, FeedbackEffectIntent, FeedbackLane,
    FeedbackLaneKey,
};
use orrery_protocol::generated::triggers::{
    TRIGGER_LANE_BATCHES_MAX, TRIGGERS_GET_RESULT_SCHEMA, TRIGGERS_LIST_RESULT_SCHEMA, TRIGGERS_RESULT_MAX_BYTES,
    TriggerEventCountsView,
};
use orrery_schema::Parse;
use orrery_server::methods::TriggerSources;
use orrery_triggers::triggers_model::{RunTriggerView, TriggerEffectRecord, TriggerSourceHealth, TriggersReadSource};
use pretty_assertions::assert_eq;

use crate::support::{fetch, request, run};
use crate::triggers_fixture::{
    AT, Served, WORKSPACE, batch, binding, digest, dispatch, each, lane, no_events, result, sha,
};

/// `n` characters, each of which JSON writes as six bytes.
fn escaped(prefix: &str, n: usize) -> String {
    format!("{prefix}{}", "\u{1}".repeat(n - prefix.len()))
}

const BINDINGS: usize = 300;
const REVIEWERS: usize = 120;
const BRANCHES: usize = 200;
const LANES: usize = 400;
const EVENTS: usize = 250;
const EFFECTS: usize = 60;
/// Sealed batches of each lane: two more than a view shows.
const SEALED: i64 = TRIGGER_LANE_BATCHES_MAX + 2;

fn hex(n: i64) -> String {
    format!("{:x}", n % 16)
}

struct BigSource {
    bindings: Vec<FeedbackBinding>,
    lanes: Vec<FeedbackLane>,
    dispatch: FeedbackDispatchIntent,
    effects: Vec<TriggerEffectRecord>,
    events: Vec<FeedbackBatchEvent>,
}

impl BigSource {
    fn new() -> Self {
        let bindings: Vec<FeedbackBinding> = (0..BINDINGS)
            .map(|i| {
                let reviewers = (0..REVIEWERS).map(|r| json!({ "id": 1 + r, "login": escaped(&format!("u{r}"), 100) }));
                let branches = (0..BRANCHES).map(|b| escaped(&format!("release/{b}"), 400));
                binding(json!({
                    "bindingId": escaped(&format!("fb_{i:04}"), 200),
                    "repositoryId": 10_000 + i,
                    "repositoryName": escaped(&format!("acme/r{i}"), 200),
                    "workflowId": escaped("wf", 200),
                    "agentId": escaped("ag", 200),
                    "reviewers": reviewers.collect::<Vec<_>>(),
                    "protectedBranches": branches.collect::<Vec<_>>(),
                }))
            })
            .collect();
        let repository_id = bindings[0].repository_id;
        let lanes = (0..LANES).map(|i| {
            let i = i64::try_from(i).unwrap();
            let held = i % 3 == 0;
            lane(
                1 + i,
                json!({
                    "key": { "workspaceId": WORKSPACE, "repositoryId": repository_id, "prNumber": 1 + i },
                    "state": if held { "held" } else { "running" },
                    "reason": if held { json!("protected-path") } else { Json::Null },
                    "activeBatchId": digest(&hex(i)),
                    "lastSequence": SEALED,
                }),
            )
        });
        let receipt = json!({
            "operationId": escaped("op", 200), "admissionId": escaped("adm", 200), "runId": escaped("run", 200),
        });
        let effects = (0..EFFECTS).map(|i| {
            let intent = FeedbackEffectIntent::parse(&json!({
                "v": 1,
                "effectId": escaped(&format!("eff_{i}"), 200),
                "batchId": digest("1"),
                "runId": escaped("run", 200),
                "lane": { "workspaceId": WORKSPACE, "repositoryId": repository_id, "prNumber": 1 },
                "createdAt": AT,
                "kind": "push",
                "ref": "refs/heads/feature/x",
                "expectedHead": sha("a"),
                "candidate": sha("f"),
            }));
            TriggerEffectRecord {
                intent: intent.unwrap(),
                outcome: None,
            }
        });
        let named = batch(1, 1, "1").events.remove(0);
        let events = (0..EVENTS).map(|e| FeedbackBatchEvent {
            event_id: escaped(&format!("fev_{e}"), 200),
            native_id: 1 + i64::try_from(e).unwrap(),
            ..named.clone()
        });
        BigSource {
            lanes: lanes.collect(),
            dispatch: dispatch(&batch(1, 1, "1"), receipt),
            effects: effects.collect(),
            events: events.collect(),
            bindings,
        }
    }
}

#[async_trait(?Send)]
impl TriggersReadSource for BigSource {
    async fn bindings(&self) -> Result<Vec<FeedbackBinding>> {
        Ok(self.bindings.clone())
    }
    async fn binding(&self, binding_id: &str) -> Result<Option<FeedbackBinding>> {
        let mut bindings = self.bindings.iter();
        Ok(bindings.find(|binding| binding.binding_id == binding_id).cloned())
    }
    async fn lanes(&self, binding: &FeedbackBinding) -> Result<Vec<FeedbackLane>> {
        let big = binding.binding_id == self.bindings[0].binding_id;
        Ok(if big { self.lanes.clone() } else { Vec::new() })
    }
    async fn batches(&self, lane: &FeedbackLaneKey, limit: usize) -> Result<Vec<FeedbackBatch>> {
        let newest_first = (1..=SEALED).rev().take(limit);
        let sealed = newest_first.map(|sequence| FeedbackBatch {
            lane: lane.clone(),
            events: self.events.clone(),
            ..batch(lane.pr_number, sequence, &hex(lane.pr_number * 7 + sequence))
        });
        Ok(sealed.collect())
    }
    async fn dispatch(&self, batch_id: &str) -> Result<Option<FeedbackDispatchIntent>> {
        let batch_id = batch_id.to_owned();
        Ok(Some(FeedbackDispatchIntent {
            batch_id,
            ..self.dispatch.clone()
        }))
    }
    async fn effects(&self, _batch_id: &str) -> Result<Vec<TriggerEffectRecord>> {
        Ok(self.effects.clone())
    }
    async fn health(&self, _binding_id: &str) -> Result<Option<TriggerSourceHealth>> {
        Ok(None)
    }
    async fn event_counts(&self, _binding_id: &str) -> Result<TriggerEventCountsView> {
        Ok(no_events())
    }
    async fn run_triggers(&self, _run_ids: &[&str]) -> Result<IndexMap<String, RunTriggerView>> {
        Ok(IndexMap::new())
    }
}

/// The owner of a daemon over the big source, who weighs every answer.
struct Caller {
    served: Served,
    token: String,
    sizes: RefCell<Vec<usize>>,
}

impl Caller {
    async fn new() -> Self {
        let served = Served::over(TriggerSources {
            reads: Some(Rc::new(BigSource::new())),
            ..TriggerSources::default()
        })
        .await;
        Caller {
            token: served.preset("laptop", PresetName::Owner).await,
            served,
            sizes: RefCell::default(),
        }
    }

    async fn call(&self, method: &str, params: Json) -> Json {
        let bearer = format!("Bearer {}", self.token);
        let body = stringify(&request(1, method, params));
        let headers = [("authorization", bearer.as_str())];
        let answered = fetch(&self.served.daemon, http::Method::POST, "/rpc", &headers, &body).await;
        self.sizes.borrow_mut().push(answered.body.len());
        answered.json()
    }

    /// Every answer so far fits, and there was more than one page.
    fn check_sizes(&self) {
        let sizes = self.sizes.borrow();
        let max = usize::try_from(TRIGGERS_RESULT_MAX_BYTES).unwrap();
        assert!(sizes.len() > 1);
        assert!(sizes.iter().all(|size| *size <= max), "{sizes:?}");
    }
}

fn len(list: &Json) -> usize {
    list.as_array().unwrap().len()
}

fn number(value: &Json) -> usize {
    usize::try_from(value.as_u64().unwrap()).unwrap()
}

#[test]
fn pages_every_binding_exactly_once_within_the_budget_with_omitted_reviewers_counted() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let caller = Caller::new().await;
        let mut seen: Vec<Json> = Vec::new();
        let mut params = json!({ "limit": 100 });
        for pages in 0.. {
            assert!(pages < BINDINGS);
            let answer = caller.call("triggers.list", params.clone()).await;
            let page = result(&answer, &TRIGGERS_LIST_RESULT_SCHEMA);
            let triggers = page["triggers"].as_array().unwrap();
            assert!(!triggers.is_empty());
            seen.extend(triggers.iter().cloned());
            let Some(cursor) = page.get("nextCursor") else { break };
            assert_eq!(*cursor, triggers.last().unwrap()["bindingId"]);
            params["cursor"] = cursor.clone();
        }
        caller.check_sizes();
        let ids: Vec<&str> = seen.iter().map(|view| view["bindingId"].as_str().unwrap()).collect();
        assert_eq!(ids.len(), BINDINGS);
        assert!(ids.is_sorted_by(|a, b| a < b), "each once, in order");
        for view in &seen {
            let reviewers = &view["reviewers"];
            assert!(len(reviewers) > 0);
            assert_eq!(len(reviewers) + number(&view["omittedReviewers"]), REVIEWERS);
            // A prefix, in enrollment order: nothing in the middle went missing.
            let ids: Vec<usize> = each(reviewers, "id").into_iter().map(number).collect();
            assert_eq!(ids, (1..=len(reviewers)).collect::<Vec<_>>());
        }
        caller.served.daemon.close().await.unwrap();
    });
}

#[test]
fn pages_every_lane_exactly_once_within_the_budget_with_what_a_view_leaves_out_counted() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let caller = Caller::new().await;
        let binding_id = escaped("fb_0000", 200);
        let highest_first: Vec<usize> = (1..=LANES).rev().collect();
        let mut lanes: Vec<Json> = Vec::new();
        let mut params = json!({ "bindingId": binding_id, "laneLimit": 200 });
        for pages in 0.. {
            assert!(pages < LANES);
            let answer = caller.call("triggers.get", params.clone()).await;
            let trigger = &result(&answer, &TRIGGERS_GET_RESULT_SCHEMA)["trigger"];
            assert_eq!(trigger["lanesTotal"], json!(LANES));
            let branches = len(&trigger["protectedBranches"]);
            assert!(branches > 0);
            assert_eq!(branches + number(&trigger["omittedProtectedBranches"]), BRANCHES);
            let views = trigger["laneViews"].as_array().unwrap();
            assert!(!views.is_empty());
            lanes.extend(views.iter().cloned());
            let Some(cursor) = trigger.get("nextLaneCursor") else {
                break;
            };
            assert_eq!(*cursor, views.last().unwrap()["prNumber"]);
            params["laneCursor"] = cursor.clone();
        }
        caller.check_sizes();
        let shown: Vec<usize> = lanes.iter().map(|view| number(&view["prNumber"])).collect();
        assert_eq!(shown, highest_first);
        for view in &lanes {
            let batches = view["batches"].as_array().unwrap();
            assert_eq!(batches.len(), usize::try_from(TRIGGER_LANE_BATCHES_MAX).unwrap());
            assert_eq!(view["olderBatches"], json!(true));
            for batch in batches {
                assert!(len(&batch["events"]) > 0);
                assert_eq!(len(&batch["events"]) + number(&batch["omittedEvents"]), EVENTS);
                assert!(len(&batch["effects"]) > 0);
                assert_eq!(len(&batch["effects"]) + number(&batch["omittedEffects"]), EFFECTS);
            }
        }

        // Only the held lanes, paged the same way.
        caller.sizes.borrow_mut().clear();
        let mut held: Vec<usize> = Vec::new();
        let mut params = json!({ "bindingId": binding_id, "laneStates": ["held"] });
        loop {
            let answer = caller.call("triggers.get", params.clone()).await;
            let trigger = &result(&answer, &TRIGGERS_GET_RESULT_SCHEMA)["trigger"];
            assert_eq!(trigger["lanesTotal"], json!(LANES.div_ceil(3)));
            held.extend(each(&trigger["laneViews"], "prNumber").into_iter().map(number));
            let Some(cursor) = trigger.get("nextLaneCursor") else {
                break;
            };
            params["laneCursor"] = cursor.clone();
        }
        caller.check_sizes();
        let every_third: Vec<usize> = highest_first.into_iter().filter(|n| (n - 1) % 3 == 0).collect();
        assert_eq!(held, every_third);
        caller.served.daemon.close().await.unwrap();
    });
}
