//! Logs on disk whose actors hold the id of a credential, as `runs.events` and a subscription show them,
//! against the TypeScript's: `rust/vectors/server/legacy.rec.mjs`. From
//! packages/daemon/test/legacy-actor-disclosure-365.test.ts.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::SubscriptionSource;
use orrery_base::{Clock, FakeClock, Json, Result, Subscription as Listening, json};
use orrery_js::json::stringify;
use orrery_model::OrreryEvent;
use orrery_protocol::generated::subscriptions::SubscribeParams;
use orrery_protocol::{ProtocolVersion, RunsEventsParams};
use orrery_reads::read_model::ReadModel;
use orrery_server::subscriptions::{Subscription, SubscriptionOptions};
use orrery_store::{EventRange, Stores, file_stores};
use orrery_vectors::{Answer, load};
use serde::Deserialize;

use crate::support::run;
use crate::world::bare_engine;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Watching {
    run_id: String,
    since: i64,
    protocol: Option<ProtocolVersion>,
}

type Listener = Rc<dyn Fn(&OrreryEvent)>;

/// A store's logs, and whoever listens, to be told by hand.
struct Source(Stores, RefCell<Option<Listener>>);

#[async_trait(?Send)]
impl SubscriptionSource for Source {
    fn subscribe(&self, listener: Listener, _: Option<&str>) -> Listening {
        self.1.replace(Some(listener));
        Listening::new(|| {})
    }
    async fn events_range(&self, run_id: &str, after: Option<i64>, limit: Option<i64>) -> Result<Vec<OrreryEvent>> {
        let range = EventRange {
            after,
            limit,
            ..EventRange::default()
        };
        self.0.events.read_range(run_id, range).await
    }
}

async fn shown(lines: &str, watching: Watching) -> Json {
    let Watching {
        run_id,
        since,
        protocol,
    } = watching;
    let dir = tempfile::Builder::new().prefix("orrery-legacy-").tempdir().unwrap();
    let file = dir.path().join("runs").join(format!("{run_id}.jsonl"));
    std::fs::create_dir(dir.path().join("runs")).unwrap();
    std::fs::write(&file, lines).unwrap();
    let clock: Rc<dyn Clock> = Rc::new(FakeClock::new());
    let stores = file_stores(dir.path().to_str().unwrap(), Some(clock.clone()), None).unwrap();
    // The bytes on disk are not rewritten: what is kept from sight is still there.
    let stored = stores.events.read(&run_id).await.unwrap();
    assert_eq!(
        stringify(&json!(stored)).contains("credentialId"),
        lines.contains("credentialId")
    );

    let reads = ReadModel::new(bare_engine(stores.clone(), clock), None);
    let page = RunsEventsParams {
        limit: 500,
        ..RunsEventsParams::new(run_id.clone())
    };
    let page = reads.runs_events(&page).await.unwrap();
    let source = Rc::new(Source(stores, RefCell::default()));
    let frames = Rc::new(RefCell::new(Vec::new()));
    let sent = frames.clone();
    let subscription = Subscription::new(SubscriptionOptions {
        id: "sub".to_owned(),
        params: SubscribeParams {
            run_id: Some(run_id),
            since: Some(since),
            protocol,
            ..SubscribeParams::default()
        },
        source: source.clone(),
        send: Rc::new(move |frame| sent.borrow_mut().push(json!([frame.method, frame.params]))),
        changes: Vec::new(),
        peers: None,
        live_inputs: None,
        // No window closes by itself while this looks.
        batch_ms: Some(60_000),
    });
    let replayed = subscription.start().await.unwrap();
    let replay = frames.take();
    // A reader that tells again what it read from the log.
    let live = source.1.borrow().clone().unwrap();
    stored.iter().for_each(|event| live(event));
    tokio::time::sleep(Duration::from_millis(20)).await;
    subscription.stop();
    json!({
        "page": page,
        "replayed": replayed,
        "replay": replay,
        "live": frames.take(),
        "untouched": std::fs::read_to_string(&file).unwrap() == lines,
    })
}

#[test]
fn shows_the_actors_of_an_old_log_as_principals_alone() {
    let world: Json = load("server/reads.world").cases()[0].answer.output();
    let events = world["events"].as_array().unwrap();
    load("server/legacy.disk").check_values(|case| {
        let watching: Watching = case.input();
        let mine = events.iter().filter(|event| event["runId"] == watching.run_id.as_str());
        let lines: String = mine.map(|event| stringify(event) + "\n").collect();
        Answer::Output(stringify(&run(shown(&lines, watching))))
    });
}
