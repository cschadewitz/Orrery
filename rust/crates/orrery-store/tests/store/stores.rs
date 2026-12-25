use std::cell::RefCell;
use std::rc::Rc;

use futures_util::future::join_all;
use orrery_base::{FakeClock, json, system_clock};
use orrery_store::{EventFilter, EventStore, InMemoryEventStore, JsonlEventStore, OrreryEvent, OrreryEventInput};

use crate::support::{TempDir, capture, read, run_created, run_started, typed, write};

mod events {
    use pretty_assertions::assert_eq;

    use super::*;

    async fn on_each(check: impl AsyncFn(&dyn EventStore)) {
        let dir = TempDir::new();
        let clock = || Rc::new(FakeClock::new());
        check(&InMemoryEventStore::new(clock())).await;
        check(&JsonlEventStore::new(dir.path(), clock(), None)).await;
    }

    async fn seqs(store: &dyn EventStore, run_id: &str) -> Vec<i64> {
        let events = store.read(run_id).await.unwrap();
        events.iter().map(OrreryEvent::seq).collect()
    }

    fn run_completed(run_id: &str) -> OrreryEventInput {
        typed(json!({ "type": "run.completed", "runId": run_id, "payload": { "outcome": "success" } }))
    }

    fn message(run_id: &str, text: &str) -> OrreryEventInput {
        let update = json!({ "kind": "agent_message_chunk", "text": text });
        let payload = json!({ "stepRunId": "s", "sessionId": "s", "update": update });
        typed(json!({ "type": "agent.update", "runId": run_id, "payload": payload }))
    }

    #[tokio::test(flavor = "local")]
    async fn assigns_gap_free_seq_per_run_and_notifies_subscribers() {
        on_each(async |store| {
            let seen = Rc::new(RefCell::new(Vec::new()));
            let heard = seen.clone();
            let listener = Rc::new(move |event: &OrreryEvent| heard.borrow_mut().push(event.seq()));
            let subscription = store.subscribe(listener, EventFilter::run("run_a"));
            let inputs = [run_created("run_a"), run_started("run_a"), run_created("run_b")];
            for result in join_all(inputs.map(|input| store.append(input))).await {
                result.unwrap();
            }
            assert_eq!(seqs(store, "run_a").await, [0, 1]);
            assert_eq!(seqs(store, "run_b").await, [0]);
            assert_eq!(*seen.borrow(), [0, 1]);
            assert_eq!(store.list_runs().await.unwrap(), ["run_a", "run_b"]);
            subscription.end();
            store.append(run_started("run_a")).await.unwrap();
            assert_eq!(*seen.borrow(), [0, 1]);
        })
        .await;
    }

    #[tokio::test(flavor = "local")]
    async fn a_type_filter_tells_a_listener_only_of_those_types() {
        on_each(async |store| {
            let seen = Rc::new(RefCell::new(Vec::new()));
            let heard = seen.clone();
            let filter = EventFilter {
                run_id: None,
                types: Some(vec!["run.started".to_owned()]),
            };
            let listener = Rc::new(move |event: &OrreryEvent| heard.borrow_mut().push(event.run_id().to_owned()));
            let _subscription = store.subscribe(listener, filter);
            for input in [run_created("run_a"), run_started("run_a"), run_started("run_b")] {
                store.append(input).await.unwrap();
            }
            assert_eq!(*seen.borrow(), ["run_a", "run_b"]);
        })
        .await;
    }

    #[tokio::test(flavor = "local")]
    async fn read_types_returns_only_the_requested_types_in_order() {
        on_each(async |store| {
            // A payload that quotes an event type must not be mistaken for one.
            for input in [
                run_created("run_a"),
                run_started("run_a"),
                message("run_a", "\"type\":\"run.completed\""),
                run_completed("run_a"),
            ] {
                store.append(input).await.unwrap();
            }
            let types = ["run.created", "run.completed"];
            let got = store.read_types("run_a", &types).await.unwrap();
            let got: Vec<_> = got.iter().map(|event| (event.kind(), event.seq())).collect();
            assert_eq!(got, [("run.created", 0), ("run.completed", 3)]);
            assert!(store.read_types("run_missing", &types).await.unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test(flavor = "local")]
    async fn jsonl_store_survives_a_restart() {
        let dir = TempDir::new();
        let open = || JsonlEventStore::new(dir.path(), system_clock(), None);
        open().append(run_created("run_x")).await.unwrap();
        assert_eq!(open().append(run_started("run_x")).await.unwrap().seq(), 1);
    }

    #[tokio::test(flavor = "local")]
    async fn two_jsonl_stores_over_one_directory_number_one_run_consistently() {
        let dir = TempDir::new();
        // Two processes over one store: an ACP facade beside a resume, or two CLI invocations.
        let open = || JsonlEventStore::new(dir.path(), system_clock(), None);
        let (a, b) = (open(), open());
        a.append(run_created("run_x")).await.unwrap();
        b.append(run_started("run_x")).await.unwrap();
        a.append(run_completed("run_x")).await.unwrap();
        let events = a.read("run_x").await.unwrap();
        let events: Vec<_> = events.iter().map(|event| (event.kind(), event.seq())).collect();
        assert_eq!(events, [("run.created", 0), ("run.started", 1), ("run.completed", 2)]);
        let from = |store: &JsonlEventStore, text: &'static str| {
            let store = store.clone();
            join_all((0..8).map(move |_| {
                let store = store.clone();
                async move { store.append(message("run_x", text)).await.unwrap() }
            }))
        };
        futures_util::join!(from(&a, "a"), from(&b, "b"));
        assert_eq!(seqs(&b, "run_x").await, (0..19).collect::<Vec<_>>());
        assert_eq!(a.list_runs().await.unwrap(), ["run_x"]);
    }

    #[tokio::test(flavor = "local")]
    async fn jsonl_store_reads_past_a_torn_line_and_keeps_appending_after_it() {
        let dir = TempDir::new();
        let (logger, warnings) = capture();
        let store = JsonlEventStore::new(dir.path(), Rc::new(FakeClock::new()), Some(logger));
        store.append(run_created("run_x")).await.unwrap();
        let file = dir.join("runs/run_x.jsonl");
        write(
            &file,
            read(&file) + r#"{"type":"run.started","runId":"run_x","payload":{},"id":"evt_1","seq":1,"at":"2"#,
        );
        let started = async || store.read_types("run_x", &["run.started"]).await.unwrap();
        assert_eq!(seqs(&store, "run_x").await, [0]);
        assert!(started().await.is_empty());
        assert_eq!(store.append(run_started("run_x")).await.unwrap().seq(), 1);
        assert_eq!(started().await.iter().map(OrreryEvent::seq).collect::<Vec<_>>(), [1]);
        assert!(warnings.borrow().iter().any(|line| line.contains("torn tail")));
    }

    /// A caller that stops waiting does not take back a write.
    #[tokio::test(flavor = "local")]
    async fn an_append_whose_caller_is_dropped_still_completes_and_releases_the_lock() {
        let dir = TempDir::new();
        let store = JsonlEventStore::new(dir.path(), system_clock(), None);
        {
            let append = store.append(run_created("run_x"));
            tokio::pin!(append);
            assert!(futures_util::poll!(&mut append).is_pending());
            tokio::task::yield_now().await;
        }
        assert_eq!(store.append(run_started("run_x")).await.unwrap().seq(), 1);
        assert_eq!(seqs(&store, "run_x").await, [0, 1]);
    }
}
