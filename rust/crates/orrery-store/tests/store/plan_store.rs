use std::cell::RefCell;
use std::rc::Rc;

use futures_util::future::join_all;
use orrery_base::{FakeClock, Json, json, system_clock};
use orrery_model::{Plan, PlanEvent, PlanEventInput, SchedulingPolicy};
use orrery_store::{InMemoryPlanJournal, JsonlPlanJournal, PlanJournal, file_plan_stores};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, capture, read, typed, write};

fn plan(id: &str, key: &str) -> Plan {
    let thresholds = json!({ "medium": 5, "high": 10, "critical": 16 });
    typed(json!({
        "id": id,
        "key": key,
        "name": "P",
        "description": "",
        "status": "active",
        "requestIds": [],
        "riskMatrix": { "scale": 5, "thresholds": thresholds },
        "policy": orrery_js::json::to_value(&SchedulingPolicy::default()),
        "meta": {},
        "createdAt": "t",
        "updatedAt": "t",
    }))
}

fn created(plan_id: &str, plan: &Plan) -> PlanEventInput {
    event(
        plan_id,
        "plan.created",
        "system",
        json!({ "plan": orrery_js::json::to_value(plan) }),
    )
}

fn linked(plan_id: &str, request_id: &str) -> PlanEventInput {
    event(plan_id, "request.linked", "api", json!({ "requestId": request_id }))
}

fn event(plan_id: &str, kind: &str, origin: &str, payload: Json) -> PlanEventInput {
    typed(json!({ "type": kind, "planId": plan_id, "origin": { "kind": origin }, "payload": payload }))
}

fn open(dir: &TempDir) -> JsonlPlanJournal {
    JsonlPlanJournal::new(dir.path(), system_clock(), None)
}

async fn seqs(journal: &dyn PlanJournal, plan_id: &str) -> Vec<i64> {
    let events = journal.read(plan_id).await.unwrap();
    events.iter().map(|event| event.seq).collect()
}

async fn assigns_per_plan_seq_and_filters_subscribers(journal: &dyn PlanJournal) {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let all = Rc::new(RefCell::new(Vec::new()));
    let one = Rc::new({
        let seen = seen.clone();
        move |event: &PlanEvent| {
            let line = format!("{}:{}:{}", event.plan_id, event.seq, event.event_type());
            seen.borrow_mut().push(line);
        }
    });
    let every = Rc::new({
        let all = all.clone();
        move |event: &PlanEvent| all.borrow_mut().push(format!("{}:{}", event.plan_id, event.seq))
    });
    let _one = journal.subscribe(one, Some("plan_1"));
    let every = journal.subscribe(every, None);
    let inputs = [
        created("plan_1", &plan("plan_1", "p")),
        linked("plan_1", "req_1"),
        created("plan_2", &plan("plan_2", "q")),
    ];
    for appended in join_all(inputs.map(|input| journal.append(input))).await {
        appended.unwrap();
    }
    assert_eq!(seqs(journal, "plan_1").await, [0, 1]);
    assert_eq!(*seen.borrow(), ["plan_1:0:plan.created", "plan_1:1:request.linked"]);
    // A listener without a plan id sees every plan, and stops when unsubscribed.
    all.borrow_mut().sort();
    assert_eq!(*all.borrow(), ["plan_1:0", "plan_1:1", "plan_2:0"]);
    drop(every);
    journal.append(linked("plan_2", "req_2")).await.unwrap();
    assert_eq!(all.borrow().len(), 3);
    let mut plans = journal.list_plans().await.unwrap();
    plans.sort();
    assert_eq!(plans, ["plan_1", "plan_2"]);
}

#[tokio::test(flavor = "local")]
async fn both_journals_assign_per_plan_seq_and_filter_subscribers() {
    let dir = TempDir::new();
    let clock = Rc::new(FakeClock::new());
    assigns_per_plan_seq_and_filters_subscribers(&InMemoryPlanJournal::new(clock.clone())).await;
    assigns_per_plan_seq_and_filters_subscribers(&JsonlPlanJournal::new(dir.path(), clock, None)).await;
}

#[tokio::test(flavor = "local")]
async fn jsonl_survives_a_restart() {
    let dir = TempDir::new();
    open(&dir)
        .append(created("plan_x", &plan("plan_1", "p")))
        .await
        .unwrap();
    assert_eq!(open(&dir).append(linked("plan_x", "r")).await.unwrap().seq, 1);
}

#[tokio::test(flavor = "local")]
async fn two_jsonl_journals_over_one_directory_number_one_plan_consistently() {
    let dir = TempDir::new();
    let (a, b) = (open(&dir), open(&dir));
    a.append(created("plan_x", &plan("plan_1", "p"))).await.unwrap();
    b.append(linked("plan_x", "r1")).await.unwrap();
    a.append(linked("plan_x", "r2")).await.unwrap();
    assert_eq!(seqs(&b, "plan_x").await, [0, 1, 2]);
    let appends = (0..6).map(|i| {
        let journal = if i % 2 == 1 { &a } else { &b };
        journal.append(linked("plan_x", &format!("c{i}")))
    });
    for appended in join_all(appends).await {
        appended.unwrap();
    }
    assert_eq!(seqs(&a, "plan_x").await, (0..9).collect::<Vec<_>>());
}

#[tokio::test(flavor = "local")]
async fn jsonl_journal_survives_a_corrupt_line_and_a_torn_tail_instead_of_failing_every_later_append() {
    let dir = TempDir::new();
    let (logger, warnings) = capture();
    let journal = JsonlPlanJournal::new(dir.path(), Rc::new(FakeClock::new()), Some(logger));
    journal.append(created("plan_x", &plan("plan_1", "p"))).await.unwrap();
    let file = dir.join("plans/plan_x.jsonl");
    let torn = r#"{"type":"request.linked","planId":"plan_x","origin":{"kind":"api"},"payload":{"requestId":"r"},"id":"pev_2","seq":1,"at""#;
    write(&file, read(&file) + "<<corrupt>>\n" + torn);
    assert_eq!(seqs(&journal, "plan_x").await, [0]);
    assert_eq!(journal.append(linked("plan_x", "r")).await.unwrap().seq, 1);
    let events = open(&dir).read("plan_x").await.unwrap();
    let events: Vec<_> = events
        .iter()
        .map(|event| (event.seq, event.event_type().as_str()))
        .collect();
    assert_eq!(events, [(0, "plan.created"), (1, "request.linked")]);
    let warned = |text: &str| warnings.borrow().iter().any(|line| line.contains(text));
    assert!(warned("torn tail"));
    assert!(warned("not JSON"));
}

#[tokio::test(flavor = "local")]
async fn file_plan_stores_round_trip_plans_dependencies_risks_and_decisions_through_json_files() {
    let dir = TempDir::new();
    let stores = file_plan_stores(dir.path(), None, None);
    stores.plans.put(plan("plan_1", "p")).await.unwrap();
    let dependency = json!({
        "id": "dep_1",
        "planId": "plan_1",
        "from": "wi_a",
        "target": { "kind": "external", "key": "vendor" },
        "type": "blocks",
        "requiredBy": "start",
        "status": "open",
        "origin": { "kind": "human" },
        "createdAt": "t",
        "updatedAt": "t",
    });
    stores.dependencies.put(typed(dependency.clone())).await.unwrap();
    let risk = json!({
        "id": "risk_1",
        "planId": "plan_1",
        "key": "k",
        "title": "K",
        "description": "",
        "category": "technical",
        "likelihood": 2,
        "impact": 3,
        "status": "open",
        "triggers": [],
        "affects": [],
        "mitigatedBy": [],
        "origin": { "kind": "human" },
        "createdAt": "t",
        "updatedAt": "t",
    });
    stores.risks.put(typed(risk)).await.unwrap();
    let decision = json!({
        "id": "dec_1",
        "planId": "plan_1",
        "key": "d",
        "title": "D",
        "question": "",
        "status": "open",
        "criteria": [],
        "options": [],
        "scale": 10,
        "consequences": [],
        "origin": { "kind": "human" },
        "createdAt": "t",
        "updatedAt": "t",
    });
    stores.decisions.put(typed(decision)).await.unwrap();
    let again = file_plan_stores(dir.path(), None, None);
    assert_eq!(again.plans.get("plan_1").await.unwrap(), Some(plan("plan_1", "p")));
    let read = again.dependencies.list().await.unwrap();
    assert_eq!(orrery_js::json::to_value(&read), json!([dependency]));
    assert_eq!(again.risks.get("risk_1").await.unwrap().unwrap().impact, 3);
    assert_eq!(again.decisions.get("dec_1").await.unwrap().unwrap().title, "D");
}
