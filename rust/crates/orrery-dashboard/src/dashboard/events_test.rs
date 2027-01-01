//! #2007: what an event stream is, over a scripted hub source and a clock the test moves. The wire
//! format, the heartbeat, the per-session limit, that a stream names only the collections a
//! session's rpc allowlist reads, and that it ends with its session, its credential or its grants.

use std::collections::BTreeSet;

use orrery_auth::principal::{Permission, PresetName};
use orrery_base::{Json, json};
use orrery_model::OrreryEvent;
use orrery_protocol::DASHBOARD_EVENTS_PATH;
use orrery_testkit::local_paused;

use super::super::invalidations::{DASHBOARD_WATCH_LIMITS, DashboardInvalidationsOptions};
use super::super::options::DashboardListener;
use super::super::watch_testing::*;
use super::*;

const HOUR: f64 = 3_600_000.0;

fn viewer(id: &str) -> Principal {
    who(id, &PresetName::Viewer.permissions())
}
fn session_of(principal: &Principal) -> Rc<DashboardSession> {
    Rc::new(DashboardSession {
        id: "ds_AAAAAAAAAAAAAAAA".to_owned(),
        principal: principal.id.clone(),
        credential_id: principal.credential_id.clone().expect("a credential"),
        listener: DashboardListener::Main,
        remote: None,
        created_at: 0,
        last_used_at: Cell::new(0),
        expires_at: i64::MAX,
    })
}

/// The browser's end of one stream, and the session's principal as the test has it stand.
#[derive(Default)]
struct Page {
    principal: RefCell<Option<Rc<Principal>>>,
    reads: Cell<usize>,
    gone: bool,
    written: RefCell<Vec<String>>,
    ended: Cell<usize>,
    unsent: Cell<usize>,
}
impl EventSink for Page {
    fn write(&self, chunk: String) -> bool {
        if !self.gone {
            self.written.borrow_mut().push(chunk);
        }
        !self.gone
    }
    fn end(&self) {
        self.ended.set(self.ended.get() + 1);
    }
    fn writable_length(&self) -> usize {
        self.unsent.get()
    }
}

struct Open {
    page: Rc<Page>,
    session: Rc<DashboardSession>,
    started: Result<EventStream, WatchRefusal>,
}
impl Open {
    fn written(&self) -> Vec<String> {
        self.page.written.borrow().clone()
    }
    /// The `data:` of every event in what the stream wrote, decoded as the page decodes it.
    fn events(&self) -> Vec<Json> {
        let written = self.written();
        let events = written.iter().filter(|chunk| chunk.starts_with("event:"));
        events
            .map(|chunk| {
                let data = chunk.strip_prefix("event: dashboard.invalidated\ndata: ").expect(chunk);
                let line = data.strip_suffix("\n\n").expect(chunk);
                assert!(!line.contains('\n'), "{chunk}");
                let sent = json::parse(line).expect("JSON");
                let decoded: DashboardInvalidatedParams = serde_json::from_value(sent).expect("the contract's params");
                serde_json::to_value(decoded).expect("an event")
            })
            .collect()
    }
    fn heard(&self, collection: &str, run_id: &str) -> bool {
        let events = self.events();
        events
            .iter()
            .any(|event| event["collection"] == collection && event["runId"] == run_id)
    }
    fn now(&self, principal: Option<Principal>) {
        *self.page.principal.borrow_mut() = principal.map(Rc::new);
    }
    fn ended(&self) -> usize {
        self.page.ended.get()
    }
    fn close(&self) {
        self.started.as_ref().expect("a stream").close();
    }
}
fn collections(events: &[Json]) -> BTreeSet<&str> {
    events
        .iter()
        .map(|event| event["collection"].as_str().expect("a collection"))
        .collect()
}

/// A bearer connection's `dashboard.watch` on the same hub: every collection, held by run.
struct Bearer {
    principal: Rc<Principal>,
    frames: RefCell<Vec<Json>>,
    ended: RefCell<Vec<DashboardInvalidationReason>>,
}
impl WatchSubscriber for Bearer {
    fn credential_id(&self) -> &str {
        self.principal.credential_id.as_deref().expect("a credential")
    }
    fn current(&self) -> Option<Rc<Principal>> {
        Some(self.principal.clone())
    }
    fn send(&self, params: &DashboardInvalidatedParams) {
        let frame = serde_json::to_value(params).expect("a frame");
        self.frames.borrow_mut().push(frame);
    }
    fn ended(&self, reason: DashboardInvalidationReason) {
        self.ended.borrow_mut().push(reason);
    }
}

struct Setup {
    watches: Rc<DashboardInvalidations>,
    streams: DashboardEventStreams,
    sources: Rc<Sources>,
    guard: Rc<Guard>,
}
fn setup(revalidate_ms: f64) -> Setup {
    let sources = Sources::new();
    let guard = Rc::new(Guard::default());
    let watches = Rc::new(DashboardInvalidations::new(DashboardInvalidationsOptions {
        source: Some(sources.clone()),
        agents: Some(sources.clone()),
        live_inputs: Some(sources.clone()),
        fleet: None,
        authorizer: guard.clone(),
        limits: DASHBOARD_WATCH_LIMITS,
    }));
    let streams = DashboardEventStreams::new(EventStreamsOptions::new(watches.clone(), revalidate_ms));
    Setup {
        watches,
        streams,
        sources,
        guard,
    }
}
impl Setup {
    fn open(&self, principal: Principal) -> Open {
        let session = session_of(&principal);
        self.open_on(principal, &session, false)
    }
    fn open_on(&self, principal: Principal, session: &Rc<DashboardSession>, gone: bool) -> Open {
        let principal = Rc::new(principal);
        let page = Rc::new(Page {
            principal: RefCell::new(Some(principal.clone())),
            gone,
            ..Page::default()
        });
        let reader = page.clone();
        let started = self.streams.start(EventStreamRequest {
            session: session.clone(),
            principal,
            current: Box::new(move || {
                reader.reads.set(reader.reads.get() + 1);
                reader.principal.borrow().clone()
            }),
            sink: page.clone(),
        });
        Open {
            page,
            session: session.clone(),
            started,
        }
    }
    fn bearer(&self, principal: Principal) -> Rc<Bearer> {
        let bearer = Rc::new(Bearer {
            principal: Rc::new(principal),
            frames: RefCell::default(),
            ended: RefCell::default(),
        });
        let opened = self.watches.watch(bearer.clone(), bearer.principal.clone());
        assert!(opened.is_ok());
        bearer
    }
    async fn emit(&self, events: &[OrreryEvent]) {
        for event in events {
            self.sources.announce(event);
        }
        self.guard.quiesce().await;
    }
    async fn agent_changed(&self) {
        self.sources.agent_changed();
        self.guard.quiesce().await;
    }
    async fn live_lapsed(&self, run_id: &str) {
        self.sources.live_lapsed(run_id);
        self.guard.quiesce().await;
    }
    /// Streams, watches and timers.
    fn held(&self) -> [usize; 3] {
        let timers = self.streams.timers() + self.watches.timers();
        [self.streams.len(), self.watches.len(), timers]
    }
}

mod the_event_streams_wire {
    use super::*;

    #[test]
    fn is_a_route_under_the_dashboards_api_with_a_15_second_heartbeat_and_4_streams_a_session() {
        assert_eq!(DASHBOARD_EVENTS_PATH, "/dashboard/api/events");
        assert_eq!(DASHBOARD_EVENTS_HEARTBEAT_MS, 15_000);
        assert_eq!(DASHBOARD_EVENT_STREAMS_PER_SESSION, 4);
    }

    #[test]
    fn writes_one_comment_first_so_the_page_sees_the_stream_open() {
        local_paused(async {
            let h = setup(5000.0);
            let viewer = h.open(viewer("viewer"));
            assert!(viewer.started.is_ok());
            assert_eq!(viewer.written(), [EVENT_STREAM_OPEN]);
            assert!(EVENT_STREAM_OPEN.starts_with(':'));
        });
    }

    #[test]
    fn writes_an_invalidation_as_one_server_sent_event_holding_the_contracts_params_and_nothing_else() {
        local_paused(async {
            let h = setup(5000.0);
            let viewer = h.open(viewer("viewer"));
            let started = run_started("run-a");
            let seq = started.seq;
            h.emit(&[started]).await;
            // One write per event, each the contract's params on one `data:` line.
            let event = |params: String| format!("event: dashboard.invalidated\ndata: {params}\n\n");
            assert_eq!(
                viewer.written()[1..],
                [
                    event(format!(
                        r#"{{"collection":"runs","runId":"run-a","seq":{seq},"reason":"changed"}}"#
                    )),
                    event(format!(
                        r#"{{"collection":"attention","runId":"run-a","seq":{seq},"reason":"changed"}}"#
                    )),
                    event(r#"{"collection":"overview","reason":"changed"}"#.to_owned()),
                ]
            );
            assert_eq!(viewer.events().len(), 3);
        });
    }

    #[test]
    fn sends_a_heartbeat_every_15_seconds_a_comment_that_names_nothing() {
        local_paused(async {
            let h = setup(HOUR);
            let viewer = h.open(viewer("viewer"));
            advance(14_999).await;
            assert_eq!(viewer.written(), [EVENT_STREAM_OPEN]);
            advance(1).await;
            assert_eq!(viewer.written(), [EVENT_STREAM_OPEN, EVENT_STREAM_HEARTBEAT]);
            advance(60_000).await;
            let written = viewer.written();
            let beats = written.iter().filter(|chunk| *chunk == EVENT_STREAM_HEARTBEAT);
            assert_eq!(beats.count(), 5);
            // A heartbeat is no invalidation: nothing is reread for it.
            assert_eq!(EVENT_STREAM_HEARTBEAT, ": hb\n\n");
            assert!(viewer.events().is_empty());
        });
    }

    #[test]
    fn starts_empty_a_stream_opened_after_a_change_is_not_told_of_it() {
        local_paused(async {
            let h = setup(5000.0);
            let first = h.open(viewer("viewer"));
            h.emit(&[run_started("run-a")]).await;
            let late = h.open(viewer("viewer"));
            advance(5000).await;
            assert!(!first.events().is_empty());
            assert!(late.events().is_empty());
        });
    }
}

/// A synthetic daemon, one credential, two ways in. The browser session's rpc allowlist reads
/// `dashboard.session`, `dashboard.overview`, `dashboard.runs`, `dashboard.run`,
/// `dashboard.attention`, `dashboard.agents` (#2009) and `dashboard.fleet` (#2013), so its stream
/// names `session`, `overview`, `runs`, `attention`, `agents` and, on a hub, `fleet`. The bearer
/// connection beside it reaches every read and is told of every collection.
mod a_stream_names_only_what_its_session_can_reread {
    use super::*;

    #[test]
    fn invalidates_runs_attention_and_agents_as_the_socket_does_beside_the_overview() {
        local_paused(async {
            let h = setup(HOUR);
            let page = h.open(owner());
            let socket = h.bearer(owner());
            h.emit(&[run_started("synthetic-run-a"), step_started("synthetic-run-a")])
                .await;
            h.agent_changed().await;
            h.live_lapsed("synthetic-run-b").await;
            advance(14_999).await;
            let heard = page.events();
            // Every collection the page can now reread, and only those.
            let named = BTreeSet::from(["overview", "runs", "attention", "agents"]);
            assert_eq!(collections(&heard), named);
            // A run is named with its position, so the run screen rereads only when it is behind.
            let positioned = |event: &Json| {
                event["collection"] == "runs" && event["runId"] == "synthetic-run-a" && event["seq"].is_i64()
            };
            assert!(heard.iter().any(positioned));
            assert!(page.heard("attention", "synthetic-run-b"));
            // The same changes, to the same principal, as the socket was told them.
            let keys = |events: &[Json]| -> BTreeSet<String> { events.iter().map(Json::to_string).collect() };
            assert_eq!(keys(&heard), keys(&socket.frames.borrow()));
            assert!(!page.written().concat().contains("fleet"));
            assert_eq!(page.ended(), 0);
        });
    }

    #[test]
    fn holds_changes_by_run_a_burst_past_the_limit_ends_it_with_overflow_as_a_socket() {
        local_paused(async {
            let h = setup(HOUR);
            let page = h.open(owner());
            let socket = h.bearer(owner());
            let runs = runs("synthetic-run", 1000);
            assert!(runs.len() > DASHBOARD_WATCH_LIMITS.max_pending_runs);
            h.emit(&all_started(&runs)).await;
            advance(5000).await;
            assert_eq!(*socket.ended.borrow(), [DashboardInvalidationReason::Overflow]);
            // The page is told to reread everything and the response ends: it reconnects and
            // rereads.
            let last = json!({ "collection": "session", "reason": "overflow" });
            assert_eq!(page.events().last(), Some(&last));
            assert_eq!(page.ended(), 1);
            assert_eq!(h.streams.len(), 0);
            // A fresh stream on the same session hears the next change as ever.
            let again = h.open_on(owner(), &page.session, false);
            h.emit(&[run_started("synthetic-run-next")]).await;
            assert!(collections(&again.events()).contains("runs"));
        });
    }

    #[test]
    fn says_nothing_at_all_of_runs_its_session_cannot_see_and_names_its_own() {
        local_paused(async {
            let h = setup(HOUR);
            h.guard.shows("alice", &["synthetic-run-alice"]);
            let alice = h.open(who("alice", &[Permission::RunsRead]));
            // Another tenant's runs, far past what a watch holds: nothing of them, not even the
            // overview.
            h.emit(&all_started(&runs("synthetic-run-other", 1000))).await;
            h.agent_changed().await;
            advance(5000).await;
            assert_eq!(alice.written(), [EVENT_STREAM_OPEN]);
            assert_eq!(alice.ended(), 0);
            // Her own run: the overview and the run, by its id; no agents, which she cannot read.
            h.emit(&[run_started("synthetic-run-alice")]).await;
            advance(5000).await;
            let heard = alice.events();
            assert!(collections(&heard).contains("overview"));
            assert!(alice.heard("runs", "synthetic-run-alice"));
            assert!(!collections(&heard).contains("agents"));
            assert!(!alice.written().concat().contains("synthetic-run-other"));
        });
    }

    #[test]
    fn keeps_the_session_frames_they_end_the_stream_and_name_nothing_else() {
        local_paused(async {
            let h = setup(5000.0);
            let moved = h.open(viewer("viewer"));
            moved.now(Some(who("viewer", &[Permission::RunsRead])));
            advance(5000).await;
            let last = [json!({ "collection": "session", "reason": "grant-changed" })];
            assert_eq!(moved.events(), last);
            assert_eq!(moved.ended(), 1);
            assert!(DASHBOARD_SESSION_COLLECTIONS.contains(&DashboardCollection::Session));
        });
    }
}

mod how_a_stream_ends {
    use super::*;

    #[test]
    fn ends_the_response_within_the_revalidation_interval_once_the_session_or_its_credential_is_gone() {
        local_paused(async {
            let h = setup(5000.0);
            let viewer = h.open(viewer("viewer"));
            advance(4000).await;
            viewer.now(None);
            assert_eq!(viewer.ended(), 0);
            advance(1000).await;
            assert_eq!(viewer.ended(), 1);
            // It said nothing on the way out, and nothing after.
            assert_eq!(viewer.written(), [EVENT_STREAM_OPEN]);
            assert_eq!(h.held(), [0, 0, 0]);
            h.emit(&[run_started("run-a")]).await;
            advance(60_000).await;
            assert_eq!(viewer.written(), [EVENT_STREAM_OPEN]);
            assert_eq!(viewer.ended(), 1);
        });
    }

    #[test]
    fn ends_before_a_frame_when_the_credential_went_since_the_last_look() {
        local_paused(async {
            let h = setup(HOUR);
            let viewer = h.open(viewer("viewer"));
            viewer.now(None);
            h.emit(&[run_started("run-a")]).await;
            assert_eq!(viewer.written(), [EVENT_STREAM_OPEN]);
            assert_eq!(viewer.ended(), 1);
        });
    }

    #[test]
    fn sends_one_session_invalidation_and_ends_when_the_grants_changed_on_the_interval_or_at_a_frame() {
        local_paused(async {
            let h = setup(5000.0);
            let last = [json!({ "collection": "session", "reason": "grant-changed" })];
            let idle = h.open(viewer("viewer"));
            idle.now(Some(who("viewer", &[Permission::RunsRead])));
            advance(5000).await;
            assert_eq!(idle.events(), last);
            assert_eq!(idle.ended(), 1);

            let busy = h.open(viewer("other"));
            busy.now(Some(who("other", &[Permission::AgentsRead])));
            h.emit(&[run_started("run-a")]).await;
            assert_eq!(busy.events(), last);
            assert_eq!(busy.ended(), 1);
        });
    }

    #[test]
    fn writes_no_more_for_a_reader_that_has_stopped_reading() {
        local_paused(async {
            let h = setup(HOUR);
            let stalled = h.open(viewer("viewer"));
            stalled.page.unsent.set(EVENT_STREAM_BUFFER_BYTES + 1);
            h.emit(&[run_started("run-a")]).await;
            // One last frame, then the response is ended.
            let last = [json!({ "collection": "session", "reason": "overflow" })];
            assert_eq!(stalled.events(), last);
            assert_eq!(stalled.ended(), 1);

            let quiet = h.open(viewer("other"));
            quiet.page.unsent.set(EVENT_STREAM_BUFFER_BYTES + 1);
            advance(15_000).await;
            assert_eq!(quiet.written(), [EVENT_STREAM_OPEN]);
            assert_eq!(quiet.ended(), 1);
        });
    }

    #[test]
    fn stops_without_ending_the_response_when_the_browser_goes_away_and_frees_its_timers() {
        local_paused(async {
            let h = setup(5000.0);
            let viewer = h.open(viewer("viewer"));
            viewer.close();
            viewer.close();
            assert_eq!(viewer.ended(), 0);
            assert_eq!(h.held(), [0, 0, 0]);
            h.emit(&[run_started("run-a")]).await;
            advance(60_000).await;
            assert_eq!(viewer.written(), [EVENT_STREAM_OPEN]);
        });
    }

    #[test]
    fn starts_no_timer_for_a_connection_that_was_gone_before_its_first_byte() {
        local_paused(async {
            let h = setup(5000.0);
            let session = session_of(&viewer("viewer"));
            let gone = h.open_on(viewer("viewer"), &session, true);
            assert!(gone.started.is_ok());
            assert!(gone.written().is_empty());
            assert_eq!(h.held(), [0, 0, 0]);
            assert_eq!(h.streams.count(&session), 0);
            advance(60_000).await;
            assert_eq!(gone.page.reads.get(), 0);
        });
    }

    #[test]
    fn does_not_read_the_session_while_nothing_is_due() {
        local_paused(async {
            let h = setup(5000.0);
            let viewer = h.open(viewer("viewer"));
            advance(4999).await;
            assert_eq!(viewer.page.reads.get(), 0);
            advance(1).await;
            assert_eq!(viewer.page.reads.get(), 1);
        });
    }

    #[test]
    fn ends_every_stream_of_a_revoked_session_at_once_and_no_other() {
        local_paused(async {
            let h = setup(5000.0);
            let session = session_of(&viewer("viewer"));
            let mine = [(); 2].map(|()| h.open_on(viewer("viewer"), &session, false));
            let other = h.open(viewer("viewer"));
            assert_eq!(h.streams.end_session(&session), 2);
            for stream in &mine {
                assert_eq!(stream.ended(), 1);
                assert_eq!(stream.written(), [EVENT_STREAM_OPEN]);
            }
            assert_eq!(other.ended(), 0);
            assert_eq!(h.streams.len(), 1);
            assert_eq!(h.streams.end_session(&session), 0);
        });
    }
}

mod how_many_streams {
    use super::*;

    #[test]
    fn refuses_a_fifth_stream_on_one_session_before_anything_is_written_and_takes_it_once_one_closes() {
        local_paused(async {
            let h = setup(5000.0);
            let session = session_of(&viewer("viewer"));
            let open = || h.open_on(viewer("viewer"), &session, false);
            let held = [(); 4].map(|()| open());
            assert!(held.iter().all(|stream| stream.started.is_ok()));
            assert_eq!(h.streams.count(&session), 4);
            let fifth = open();
            assert_eq!(fifth.started.err(), Some(WatchRefusal::Session));
            assert!(fifth.page.written.borrow().is_empty());
            assert_eq!(fifth.page.reads.get(), 0);
            // Another session of the same credential has its own four.
            assert!(h.open(viewer("viewer")).started.is_ok());
            held[0].close();
            assert_eq!(h.streams.count(&session), 3);
            assert!(open().started.is_ok());
        });
    }

    #[test]
    fn is_refused_by_the_credentials_own_limit_too_with_nothing_written() {
        local_paused(async {
            let h = setup(5000.0);
            // 16 watches a credential: four sessions of four streams.
            for _ in 0..4 {
                let session = session_of(&viewer("viewer"));
                for _ in 0..4 {
                    assert!(h.open_on(viewer("viewer"), &session, false).started.is_ok());
                }
            }
            let refused = h.open(viewer("viewer"));
            assert!(refused.written().is_empty());
            assert_eq!(refused.started.err(), Some(WatchRefusal::Credential));
            assert_eq!(h.streams.len(), 16);
        });
    }
}
