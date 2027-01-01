//! The plan reads (#169), over a plan built the way a real one is (`orrery_plan::fixture`). From the
//! "plan reads" half of packages/daemon/test/plan-methods.test.ts.
//!
//! Every answer is asserted through its own protocol schema rather than by shape, because the
//! schema is the contract: a field the daemon forgot, or one it invented, fails here and not
//! in a renderer. The two that would otherwise drift are pinned to their other implementation
//! instead of to a literal - `items.list`'s classification against `PlanService::schedule`,
//! and `schedule.explain` against `PlanService::explain`, which is what `orrery plan explain`
//! prints.

use std::collections::HashMap;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, json};
use orrery_js::json::{stringify, to_value};
use orrery_model::{DecisionStatus, DependencyStatus, PlanOrigin, PlanOriginKind};
use orrery_plan::fixture::PlanFixture;
use orrery_plan::{DecisionChoice, ScheduleOptions};
use orrery_protocol::generated::plan::*;
use orrery_reads::PlanModel;
use orrery_schema::Schema;
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;
use serde::Serialize;

use crate::support::ReadOnly;

fn plans(fixture: &PlanFixture) -> PlanModel {
    let orchestrator = ReadOnly::over((*fixture.stores).clone(), &fixture.clock);
    PlanModel::new(fixture.plan.clone(), Rc::new(orchestrator), None)
}

/// The answer as JSON, once its schema has read it and kept every field.
fn parsed(schema: &Schema, answer: &impl Serialize) -> Json {
    let answer = to_value(answer);
    let read = schema.safe_parse(&answer).expect("the answer fits its schema");
    assert_eq!(read, answer);
    answer
}

fn items(plan_id: &str) -> ItemsListParams {
    ItemsListParams::new(plan_id.to_owned())
}

fn slugs(items: &[PlanItemView]) -> Vec<&str> {
    items.iter().map(|item| item.slug.as_str()).collect()
}

fn sorted(mut names: Vec<&str>) -> Vec<&str> {
    names.sort_unstable();
    names
}

#[test]
fn plans_list_answers_one_plan_with_counts_that_add_up_to_its_items() {
    local(async {
        let f = PlanFixture::new().await;
        let result = plans(&f).plans_list(None).await.unwrap();
        parsed(&PLANS_LIST_RESULT_SCHEMA, &result);
        assert_eq!(result.plans.len(), 1);
        let plan = &result.plans[0];
        assert_eq!(plan.key, "sso");
        assert_eq!(plan.title, "SSO rollout");
        assert_eq!(plan.request_ids, ["req-1"]);
        assert_eq!(plan.policy.risk_appetite, "high");
        assert_eq!(plan.counts.values().sum::<i64>(), f.ids.len() as i64);
        // The plan as the fixture built it: one of each thing worth having one of.
        assert_eq!(
            to_value(&plan.counts),
            json!({ "ready": 1, "running": 1, "waiting": 4, "held": 1, "unschedulable": 0, "done": 1, "failed": 1 })
        );
    });
}

#[test]
fn plan_get_answers_the_same_view_for_one_plan_and_refuses_an_unknown_one() {
    local(async {
        let f = PlanFixture::new().await;
        let plans = plans(&f);
        let get = async |plan_id: &str| {
            let params = PlanGetParams {
                plan_id: plan_id.to_owned(),
            };
            plans.plan_get(&params).await
        };
        let result = get(&f.plan_id).await.unwrap();
        parsed(&PLAN_GET_RESULT_SCHEMA, &result);
        assert_eq!(result.plan.id, f.plan_id);
        assert_eq!(result.plan.risk_matrix.scale, 5);
        assert_eq!(result.as_of, "2026-03-01T09:00:00.000Z");
        assert_eq!(*get("plan_nope").await.unwrap_err().code(), ErrorCode::PlanNotFound);
    });
}

#[test]
fn items_list_classifies_every_item_exactly_as_schedule_buckets_it() {
    local(async {
        let f = PlanFixture::new().await;
        let result = plans(&f).items_list(&items(&f.plan_id)).await.unwrap();
        parsed(&ITEMS_LIST_RESULT_SCHEMA, &result);
        // The scheduler's own answer, computed independently of the read model.
        let schedule = f.plan.schedule(&f.plan_id, ScheduleOptions::default()).await.unwrap();
        let mut expected: HashMap<&str, ItemClassification> = HashMap::new();
        for item in &schedule.ready {
            expected.insert(&item.work_item_id, ItemClassification::Ready);
        }
        for id in &schedule.running {
            expected.insert(id, ItemClassification::Running);
        }
        for item in &schedule.waiting {
            expected.insert(&item.work_item_id, ItemClassification::Waiting);
        }
        for item in &schedule.held {
            expected.insert(&item.work_item_id, ItemClassification::Held);
        }
        for item in &schedule.unschedulable {
            expected.insert(&item.work_item_id, ItemClassification::Unschedulable);
        }
        for id in &schedule.settled.done {
            expected.insert(id, ItemClassification::Done);
        }
        for id in schedule.settled.failed.iter().chain(&schedule.settled.cancelled) {
            expected.insert(id, ItemClassification::Failed);
        }
        assert_eq!(result.total, expected.len() as i64);
        for item in &result.items {
            assert_eq!(item.classification, expected[item.id.as_str()], "{}", item.slug);
        }

        let by_slug = |slug: &str| result.items.iter().find(|item| item.slug == slug).unwrap();
        assert_eq!(by_slug("auth-api").classification, ItemClassification::Ready);
        assert_eq!(by_slug("auth-ui").classification, ItemClassification::Waiting);
        assert_eq!(by_slug("auth-crypto").classification, ItemClassification::Held);
        assert_eq!(by_slug("auth-metrics").classification, ItemClassification::Running);
        // The held item's exposure is what holds it, and it travels with the row.
        let risk = &by_slug("auth-crypto").risk;
        assert_eq!(risk.level, RiskExposureViewLevel::Critical);
        assert_eq!(
            risk.risks.iter().map(|risk| &*risk.key).collect::<Vec<_>>(),
            ["key-leak"]
        );
        // The claim is the run holding the item, which is what the table's last column shows.
        assert_eq!(by_slug("auth-metrics").claim.as_ref().unwrap().run_id, "run-metrics");
        assert!(by_slug("auth-api").claim.is_none());
        // Ready first, in the scheduler's order: the rows are the dispatch order, not a sort.
        assert_eq!(result.items[0].slug, "auth-api");
        assert!(!result.items[0].priority.as_ref().unwrap().reasons.is_empty());
    });
}

#[test]
fn items_list_filters_and_pages_without_reordering() {
    local(async {
        let f = PlanFixture::new().await;
        let plans = plans(&f);
        let list = async |params: ItemsListParams| {
            let result = plans.items_list(&params).await.unwrap();
            parsed(&ITEMS_LIST_RESULT_SCHEMA, &result);
            result
        };
        let of_class = || ItemsListParams {
            classification: Some(vec![ItemClassification::Waiting]),
            ..items(&f.plan_id)
        };
        let waiting = list(of_class()).await;
        assert_eq!(
            sorted(slugs(&waiting.items)),
            ["auth-docs", "auth-legal", "auth-store", "auth-ui"]
        );
        assert_eq!(waiting.total, 4);

        let page = list(ItemsListParams {
            limit: 2,
            offset: 1,
            ..of_class()
        })
        .await;
        // `total` counts the filter and not the page, so a client pages without asking again.
        assert_eq!(page.total, 4);
        assert_eq!(slugs(&page.items), slugs(&waiting.items[1..3]));

        let text = list(ItemsListParams {
            text: Some("LOGIN".to_owned()),
            ..items(&f.plan_id)
        })
        .await;
        // Case-insensitive, over slug and title both.
        assert_eq!(sorted(slugs(&text.items)), ["auth-legacy", "auth-metrics", "auth-ui"]);

        let by_request = list(ItemsListParams {
            request_id: Some("req-nope".to_owned()),
            ..items(&f.plan_id)
        })
        .await;
        assert_eq!(by_request.items, []);
    });
}

#[test]
fn schedule_get_answers_the_compact_schedule_with_ids_on_every_bucket_entry() {
    local(async {
        let f = PlanFixture::new().await;
        let params = ScheduleGetParams {
            plan_id: f.plan_id.clone(),
        };
        let result = plans(&f).schedule_get(&params).await.unwrap();
        parsed(&SCHEDULE_GET_RESULT_SCHEMA, &result);
        let schedule = result.schedule;
        assert_eq!(schedule.ready.len(), 1);
        assert_eq!(schedule.ready[0].slug, "auth-api");
        assert_eq!(schedule.ready[0].work_item_id, f.ids["auth-api"]);
        assert!(!schedule.ready[0].reasons.is_empty());
        let store = schedule.waiting.iter().find(|item| item.slug == "auth-store").unwrap();
        assert_eq!(store.on, ["waiting for decision datastore"]);
        assert_eq!(
            schedule.held.iter().map(|item| &*item.slug).collect::<Vec<_>>(),
            ["auth-crypto"]
        );
        assert_eq!(schedule.running, ["auth-metrics"]);
        assert_eq!(schedule.done, ["auth-spike"]);
        assert_eq!(schedule.failed, ["auth-legacy"]);
        assert!(schedule.cycles.is_empty());
        assert_eq!(schedule.critical_path[0], "auth-api");
        assert_eq!(
            schedule.open_decisions.iter().map(|d| &*d.key).collect::<Vec<_>>(),
            ["datastore"]
        );
    });
}

#[test]
fn schedule_explain_is_orrery_plan_explains_output_line_for_line() {
    local(async {
        let f = PlanFixture::new().await;
        let plans = plans(&f);
        let explain = async |item: &str| {
            let params = ScheduleExplainParams {
                plan_id: f.plan_id.clone(),
                work_item_id: item.to_owned(),
            };
            plans.schedule_explain(&params, None).await
        };
        for slug in ["auth-api", "auth-ui", "auth-store", "auth-crypto", "auth-legacy"] {
            let result = explain(slug).await.unwrap();
            parsed(&SCHEDULE_EXPLAIN_RESULT_SCHEMA, &result);
            // The CLI prints exactly `PlanService::explain`; the wire must not paraphrase it.
            assert_eq!(result.lines, f.plan.explain(&f.plan_id, slug).await.unwrap());
            assert!(!result.lines.is_empty());
        }
        let held = explain("auth-crypto").await.unwrap().lines;
        assert!(held.iter().any(|line| line.starts_with("held: ")), "{held:?}");
        assert!(
            held.iter().any(|line| line == "risk key-leak: open (L4 x I5)"),
            "{held:?}"
        );
        // An id works as well as a slug, and an unknown one is refused rather than guessed at.
        let by_id = explain(&f.ids["auth-api"]).await.unwrap().lines;
        assert!(by_id[0].starts_with("auth-api: "), "{by_id:?}");
        assert_eq!(*explain("nope").await.unwrap_err().code(), ErrorCode::PlanInvalid);
    });
}

#[test]
fn dependencies_list_carries_the_live_evaluation_beside_the_stored_status() {
    local(async {
        let f = PlanFixture::new().await;
        let plans = plans(&f);
        let list = async |change: &dyn Fn(&mut DependenciesListParams)| {
            let mut params = DependenciesListParams::new(f.plan_id.clone());
            change(&mut params);
            let result = plans.dependencies_list(&params).await.unwrap();
            parsed(&DEPENDENCIES_LIST_RESULT_SCHEMA, &result);
            result.dependencies
        };
        let all = list(&|_| {}).await;
        // Four edges, not five: the decision's `blocks: ["auth-store"]` and that item's
        // `dependsOn: ["decision:datastore"]` are one dependency, declared from both ends.
        assert_eq!(all.len(), 4);
        let from = |slug: &str| all.iter().find(|edge| edge.from_slug.as_deref() == Some(slug)).unwrap();

        assert_eq!(
            to_value(&from("auth-ui").target),
            json!({ "kind": "work-item", "workItemId": f.ids["auth-api"], "slug": "auth-api" })
        );
        assert_eq!(from("auth-ui").evaluation.state, DependencyViewEvaluationState::Waiting);
        assert_includes(
            &from("auth-docs").target,
            json!({ "kind": "work-item", "stage": "spec" }),
        );
        assert_eq!(
            to_value(&from("auth-store").target),
            json!({ "kind": "decision", "decisionId": f.decision_id, "key": "datastore" })
        );
        assert_eq!(
            to_value(&from("auth-legal").target),
            json!({ "kind": "external", "key": "legal-review" })
        );
        assert_eq!(
            from("auth-legal").evaluation.detail,
            "waiting for external 'legal-review'"
        );

        let one = list(&|params| params.work_item_id = Some("auth-store".to_owned())).await;
        assert_eq!(one.len(), 1);
        let waived = list(&|params| params.status = Some(vec![DependencyStatus::Waived])).await;
        assert_eq!(waived, []);
    });
}

#[test]
fn risks_list_scores_and_levels_every_risk_against_the_plans_own_matrix() {
    local(async {
        let f = PlanFixture::new().await;
        let plans = plans(&f);
        let result = plans
            .risks_list(&RisksListParams::new(f.plan_id.clone()))
            .await
            .unwrap();
        parsed(&RISKS_LIST_RESULT_SCHEMA, &result);
        assert_eq!(
            to_value(&result.matrix),
            json!({ "scale": 5, "thresholds": { "medium": 5, "high": 10, "critical": 16 } })
        );
        assert_eq!(result.appetite, "high");
        // Highest score first.
        let keys: Vec<_> = result.risks.iter().map(|risk| &*risk.key).collect();
        assert_eq!(keys, ["key-leak", "vendor-slip"]);
        let leak = &result.risks[0];
        assert_eq!(leak.score, 20.0);
        assert_eq!(leak.level, "critical");
        assert!(leak.open);
        let crypto = [ItemRef {
            id: f.ids["auth-crypto"].clone(),
            slug: "auth-crypto".to_owned(),
        }];
        assert_eq!(leak.affects, crypto);
        assert_eq!(leak.mitigated_by, crypto);

        let by_item = plans
            .risks_list(&RisksListParams {
                work_item_id: Some("auth-api".to_owned()),
                ..RisksListParams::new(f.plan_id.clone())
            })
            .await
            .unwrap();
        let keys: Vec<_> = by_item.risks.iter().map(|risk| &*risk.key).collect();
        assert_eq!(keys, ["vendor-slip"]);
    });
}

async fn decisions(plans: &PlanModel, plan_id: &str, status: Option<Vec<DecisionStatus>>) -> Vec<DecisionView> {
    let params = DecisionsListParams {
        plan_id: plan_id.to_owned(),
        status,
    };
    let result = plans.decisions_list(&params).await.unwrap();
    parsed(&DECISIONS_LIST_RESULT_SCHEMA, &result);
    result.decisions
}

#[test]
fn decisions_list_carries_the_matrix_and_the_items_each_decision_gates() {
    local(async {
        let f = PlanFixture::new().await;
        let plans = plans(&f);
        let all = decisions(&plans, &f.plan_id, None).await;
        assert_eq!(all.len(), 1);
        let decision = &all[0];
        assert_eq!(decision.key, "datastore");
        assert_eq!(decision.status, DecisionStatus::Open);
        let criteria: Vec<_> = decision.criteria.iter().map(|criterion| &*criterion.key).collect();
        assert_eq!(criteria, ["latency", "ops"]);
        let options: Vec<_> = decision.options.iter().map(|option| &*option.key).collect();
        assert_eq!(options, ["cookie", "redis"]);
        // `blocks` is the dependencies, resolved: the decision itself keeps no copy of them.
        assert_eq!(
            to_value(&decision.blocks),
            json!([{ "id": f.ids["auth-store"], "slug": "auth-store" }])
        );
        assert_eq!(decision.chosen, None);

        let decided = decisions(&plans, &f.plan_id, Some(vec![DecisionStatus::Decided])).await;
        assert_eq!(decided, []);
    });
}

async fn journal(plans: &PlanModel, params: JournalListParams) -> JournalListResult {
    let result = plans.journal_list(&params).await.unwrap();
    parsed(&JOURNAL_LIST_RESULT_SCHEMA, &result);
    result
}

#[test]
fn decisions_list_previews_the_matrix_for_an_undecided_decision_and_says_it_is_a_preview() {
    // #173
    local(async {
        let f = PlanFixture::new().await;
        let plans = plans(&f);
        let open = decisions(&plans, &f.plan_id, None).await.remove(0);
        // Nothing evaluated it, so the stored decision has no result; the read computes one.
        assert_eq!(open.result_is_preview, Some(true));
        let result = open.result.unwrap();
        assert_eq!(result.recommended, "cookie");
        let ranking: Vec<_> = result.ranking.iter().map(|entry| &*entry.option).collect();
        assert_eq!(ranking, ["cookie", "redis"]);
        // A read writes nothing: the journal has no evaluation in it.
        let entries = journal(
            &plans,
            JournalListParams {
                limit: 500,
                ..JournalListParams::new(f.plan_id.clone())
            },
        )
        .await
        .entries;
        assert!(entries.iter().all(|entry| entry.r#type != "decision.updated"));

        // Once decided, the result is the stored one and is not labelled a preview.
        let choice = DecisionChoice {
            chosen: Some("redis".to_owned()),
            ..DecisionChoice::default()
        };
        let human = PlanOrigin::new(PlanOriginKind::Human);
        f.plan
            .evaluate_decision(&f.plan_id, "datastore", choice, &human)
            .await
            .unwrap();
        let decided = decisions(&plans, &f.plan_id, None).await.remove(0);
        assert_eq!(decided.result.unwrap().recommended, "cookie");
        assert_eq!(decided.result_is_preview, None);
    });
}

#[test]
fn journal_list_pages_forwards_and_backwards_over_the_same_entries() {
    local(async {
        let f = PlanFixture::new().await;
        let plans = plans(&f);
        let page = |limit| JournalListParams {
            limit,
            ..JournalListParams::new(f.plan_id.clone())
        };
        let seqs = |entries: &[PlanJournalEntryView]| entries.iter().map(|entry| entry.seq).collect::<Vec<_>>();
        let whole = journal(&plans, page(500)).await;
        assert!(whole.entries.len() > 10);
        assert!(!whole.has_more);
        assert_eq!(whole.last_seq, whole.entries.last().unwrap().seq);
        // Oldest first, and the summary is the line the CLI prints.
        assert_eq!(whole.entries[0].r#type, "plan.created");
        let added = whole.entries.iter().find(|entry| entry.r#type == "work-item.added");
        assert_eq!(added.unwrap().summary, "auth-api");

        let first = journal(&plans, page(3)).await;
        assert_eq!(first.entries.len(), 3);
        assert!(first.has_more);
        let second = journal(
            &plans,
            JournalListParams {
                after: first.next_cursor,
                ..page(3)
            },
        )
        .await;
        assert_eq!(seqs(&second.entries), seqs(&whole.entries[3..6]));

        // Backwards from the same anchor lands exactly on the page before it, still oldest first.
        let back = journal(
            &plans,
            JournalListParams {
                before: Some(second.entries[0].seq),
                ..page(3)
            },
        )
        .await;
        assert_eq!(seqs(&back.entries), seqs(&first.entries));
        assert!(!back.has_more);

        // An unknown type matches nothing rather than failing.
        let typed = journal(
            &plans,
            JournalListParams {
                types: Some(vec!["risk.raised".to_owned(), "no.such.type".to_owned()]),
                ..page(500)
            },
        )
        .await;
        let types: Vec<_> = typed.entries.iter().map(|entry| &*entry.r#type).collect();
        assert_eq!(types, ["risk.raised", "risk.raised"]);
    });
}

/// #174
#[test]
fn carries_no_date_estimate_anywhere() {
    local(async {
        let f = PlanFixture::new().await;
        let plans = plans(&f);
        let plan_id = f.plan_id.clone();
        let schedule = plans.schedule_get(&ScheduleGetParams { plan_id }).await.unwrap();
        let everything = stringify(&json!([
            to_value(&plans.plans_list(None).await.unwrap()),
            to_value(&plans.items_list(&items(&f.plan_id)).await.unwrap()),
            to_value(&schedule),
            to_value(
                &plans
                    .risks_list(&RisksListParams::new(f.plan_id.clone()))
                    .await
                    .unwrap()
            ),
            to_value(&decisions(&plans, &f.plan_id, None).await),
        ]));
        // The only durations, completion percentages or forecasts Orrery could put on the wire
        // would be invented ones, so none of the field names that would carry them exists.
        for forbidden in [
            "eta",
            "etaMs",
            "readyBy",
            "estimatedAt",
            "percentComplete",
            "remainingMs",
            "dueAt",
        ] {
            assert!(!everything.contains(&format!("\"{forbidden}\"")), "{forbidden}");
        }
        // `criticalPathLength` is in the plan's estimate units and is deliberately not a time.
        assert!(to_value(&schedule)["schedule"]["criticalPathLength"].is_number());
    });
}
