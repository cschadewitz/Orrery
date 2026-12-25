//! The event seam, and the plan journal's.

use std::cell::RefCell;
use std::collections::HashSet;

use futures_util::future::join_all;
use orrery_base::Promise;
use orrery_model::{OrreryEvent, OrreryEventType, PlanEventInput};
use orrery_store::{EventFilter, EventRange};
use pretty_assertions::assert_eq;

use super::*;

fn seqs(events: &[OrreryEvent]) -> Vec<i64> {
    events.iter().map(|event| event.seq).collect()
}

pub async fn sequences_each_run_gap_free_from_0_under_concurrent_appends_from_several_handles_97<B: Backend>() {
    let backend = B::create();
    let handles = [backend.stores().events, backend.stores().events];
    let appends = (0..12).map(|i| {
        let run_id = format!("run_{}", i % 2);
        let input = if i % 3 == 0 {
            run_created(&run_id)
        } else {
            run_started(&run_id)
        };
        handles[i % 2].append(input)
    });
    let appended = all(join_all(appends).await);
    let ids = |events: &[OrreryEvent]| {
        events
            .iter()
            .map(|event| event.id.clone())
            .collect::<HashSet<_>>()
            .len()
    };
    for run_id in ["run_0", "run_1"] {
        let log = backend.stores().events.read(run_id).await.unwrap();
        assert_eq!(seqs(&log), [0, 1, 2, 3, 4, 5]);
        assert_eq!(ids(&log), 6);
        assert_eq!(backend.stores().events.last_seq(run_id).await.unwrap(), Some(5));
    }
    assert_eq!(ids(&appended), 12);
    assert_eq!(
        sorted(backend.stores().events.list_runs().await.unwrap()),
        ["run_0", "run_1"]
    );
}

pub async fn an_unknown_run_is_empty_not_an_error<B: Backend>() {
    let backend = B::create();
    let events = backend.stores().events;
    assert_eq!(events.read("run_none").await.unwrap(), []);
    assert_eq!(events.last_seq("run_none").await.unwrap(), None);
    let page = EventRange {
        limit: Some(5),
        ..EventRange::default()
    };
    assert_eq!(events.read_range("run_none", page).await.unwrap(), []);
}

pub async fn pages_forward_and_backward_deterministically_filtering_before_the_limit<B: Backend>() {
    let backend = B::create();
    let events = backend.stores().events;
    events.append(run_created("run_p")).await.unwrap();
    for _ in 0..9 {
        events.append(run_started("run_p")).await.unwrap();
    }
    let page = async |range: EventRange| seqs(&events.read_range("run_p", range).await.unwrap());
    let mut forward = Vec::new();
    let mut after = -1;
    loop {
        let next = page(EventRange {
            after: Some(after),
            limit: Some(4),
            ..EventRange::default()
        })
        .await;
        let Some(last) = next.last() else { break };
        after = *last;
        forward.extend(next);
    }
    assert_eq!(forward, seqs(&events.read("run_p").await.unwrap()));
    assert_eq!(forward, (0..10).collect::<Vec<_>>());
    let before = |before| EventRange {
        before: Some(before),
        limit: Some(3),
        ..EventRange::default()
    };
    assert_eq!(page(before(10)).await, [7, 8, 9]);
    assert_eq!(page(before(2)).await, [0, 1]);
    let first_created = EventRange {
        types: Some(vec!["run.created".to_owned()]),
        limit: Some(1),
        ..EventRange::default()
    };
    assert_eq!(page(first_created).await, [0]);
    let created = events
        .read_types("run_p", &[OrreryEventType::RunCreated])
        .await
        .unwrap();
    assert_eq!(seqs(&created), [0]);
}

pub async fn notifies_subscribers_only_once_the_event_is_readable_through_another_handle<B: Backend + 'static>() {
    let backend = Rc::new(B::create());
    let writer = backend.stores().events;
    let observed = Rc::new(RefCell::new(Vec::new()));
    let listener = Rc::new({
        let (backend, observed) = (backend.clone(), observed.clone());
        move |event: &OrreryEvent| {
            let (events, event) = (backend.stores().events, event.clone());
            let readable = async move {
                let log = events.read(&event.run_id).await?;
                Ok(log.iter().any(|own| own.id == event.id))
            };
            observed.borrow_mut().push(Promise::spawn(readable));
        }
    });
    let subscription = writer.subscribe(listener, EventFilter::run("run_s"));
    writer.append(run_created("run_s")).await.unwrap();
    writer.append(run_started("run_s")).await.unwrap();
    drop(subscription);
    writer.append(run_started("run_s")).await.unwrap();
    let observed = observed.take();
    assert_eq!(all(join_all(observed).await), [true, true]);
}

pub async fn sequences_each_plan_gap_free_under_concurrent_appends_from_several_handles<B: Backend>() {
    let backend = B::create();
    let journal = || backend.stores().plan.journal;
    let handles = [journal(), journal()];
    let appends = (0..8).map(|i| {
        let input: PlanEventInput = typed(json!({
            "type": "request.linked",
            "planId": format!("plan_{}", i % 2),
            "origin": { "kind": "api" },
            "payload": { "requestId": format!("req_{i}") },
        }));
        handles[i % 2].append(input)
    });
    all(join_all(appends).await);
    for plan_id in ["plan_0", "plan_1"] {
        let events = journal().read(plan_id).await.unwrap();
        assert_eq!(events.iter().map(|event| event.seq).collect::<Vec<_>>(), [0, 1, 2, 3]);
    }
    assert_eq!(sorted(journal().list_plans().await.unwrap()), ["plan_0", "plan_1"]);
    assert_eq!(journal().read("plan_none").await.unwrap(), []);
}
