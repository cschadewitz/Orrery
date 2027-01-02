//! A run keeps the pictures and audio its agents returned (#2536): stored before the event that names them,
//! within the limits, and never encoded in the log. With `remote-files` off the log holds only the note it
//! has where each was. From packages/engine/test/run-media-2536.test.ts.

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::FutureExt as _;
use orrery_base::{Clock as _, FakeClock, Json, OrreryError, Promise, Resolver, Result, Subscription, json};
use orrery_contracts::agents::{AgentMediaItem, MediaFetch, RemoteMediaItem, SessionUpdateEvent, UpdateMedia};
use orrery_core::features::only_features;
use orrery_core::util::hash::sha256_bytes;
use orrery_engine::orchestrator::OrchestratorOptions;
use orrery_engine::run_media::{KeptMedia, RunMediaKeeper};
use orrery_js::buffer::to_base64;
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::{
    AGENT_MEDIA_ITEM_MAX_BYTES, AGENT_MEDIA_PER_UPDATE, AGENT_MEDIA_RUN_MAX_BYTES, AgentMedia, AgentMediaOmitted,
    AgentUpdateSummary, OrreryEvent, OrreryEventInput, OrreryEventPayload, WorkflowDefinition,
};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_run::run_context::{RunContext, RunContextDeps};
use orrery_store::{EventFilter, EventListener, EventStore, EventSync, InMemoryMediaStore, MediaStore, Stores};
use orrery_testkit::{Lines, local, settle};
use pretty_assertions::assert_eq;

use crate::sessions::{Sessions, assert_completed, end_turn, engine, session};
use crate::support::{Engine, plain, workflow};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n the rest of a picture \x00\xff\xfe";
const OTHER: &[u8] = b"\x89PNG\r\n\x1a\n another picture \x00\xff\xfe";
const MP3: &[u8] = b"ID3\x04 a recording \xff\xfb";

const ON: &[&str] = &["remote-files"];

const PICTURES: &str = r#"
id: pictures
name: Pictures
start: s
inputSchema:
  fields:
    token: { type: string, sensitive: true }
nodes:
  s: { type: start }
  look: { type: agent, agent: { role: coder }, prompt: "look" }
  e: { type: end }
edges: [{ from: s, to: look }, { from: look, to: e }]
"#;

fn image(bytes: &[u8]) -> Json {
    json!({ "type": "image", "data": to_base64(bytes), "mimeType": "image/png" })
}

fn text(text: &str) -> Json {
    json!({ "type": "text", "text": text })
}

fn said(content: &Json) -> Json {
    json!({ "sessionUpdate": "agent_message_chunk", "content": content })
}

fn returned(content: &[Json]) -> Json {
    let blocks = content
        .iter()
        .map(|block| json!({ "type": "content", "content": block }));
    json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "t1",
        "status": "completed",
        "content": blocks.collect::<Vec<_>>(),
    })
}

/// What a run left.
struct Ran {
    engine: Engine,
    run_id: String,
    logged: Vec<AgentUpdateSummary>,
    log: String,
}

impl Ran {
    fn media(&self) -> Vec<AgentMedia> {
        let named = self.logged.iter().filter_map(|update| update.media.clone());
        named.flatten().collect()
    }

    async fn kept(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        let media = self.engine.orchestrator.stores().media.clone().unwrap();
        media.read(&sha256_bytes(bytes)).await.unwrap()
    }
}

/// Sessions that send `updates` in their only turn.
fn sending(updates: Vec<Json>) -> Rc<Sessions> {
    let own: Rc<OnceCell<Weak<Sessions>>> = Rc::default();
    let opened = own.clone();
    let sessions = Sessions::new(move |options, n| {
        let mut session = session(options, n);
        let (updates, opened) = (updates.clone(), opened.clone());
        session.on_prompt = Some(Box::new(move |_, _| {
            let sessions = opened.get().and_then(Weak::upgrade).unwrap();
            let session = sessions.opened.borrow().last().cloned().unwrap();
            for update in &updates {
                let update = from_value(update.clone()).unwrap();
                session.updates.emit(&SessionUpdateEvent::new("acp", update, 1));
            }
            Box::pin(async { end_turn() })
        }));
        Ok(session)
    });
    assert!(own.set(Rc::downgrade(&sessions)).is_ok());
    sessions
}

/// One run whose agent sends `updates` in its only turn, and what the run's log says of them.
async fn run(updates: Vec<Json>, vars: Json, change: impl FnOnce(&mut Stores)) -> Ran {
    let sessions = sending(updates);
    let agent = json!([{ "id": "a", "command": "unused", "roles": ["coder"] }]);
    let engine = engine(PICTURES, agent, &sessions, |options: &mut OrchestratorOptions| {
        change(&mut options.stores);
    });
    let state = engine.start_and_run("pictures", vars).await;
    assert_completed(&state);
    let events = engine.orchestrator.stores().events.read(&state.run.id).await.unwrap();
    let logged = events.iter().filter_map(|event| match &event.payload {
        OrreryEventPayload::AgentUpdate(said) => Some(said.update.clone()),
        _ => None,
    });
    Ran {
        logged: logged.collect(),
        log: stringify(&to_value(&events)),
        run_id: state.run.id,
        engine,
    }
}

/// The start of what a picture is encoded as, which must be nowhere in a log.
fn encoded(bytes: &[u8]) -> String {
    to_base64(bytes)[..20].to_owned()
}

fn omitted(update: &AgentUpdateSummary) -> Json {
    to_value(&update.media_omitted)
}

#[test]
fn keeps_the_pictures_and_audio_of_a_mixed_update_and_the_log_names_them_where_they_came() {
    let _on = only_features(ON);
    local(async {
        let audio = json!({ "type": "audio", "data": to_base64(MP3), "mimeType": "audio/mpeg" });
        let ran = run(
            vec![
                said(&text("look: ")),
                said(&image(OTHER)),
                said(&text("done")),
                returned(&[text("the page"), image(PNG), audio]),
            ],
            json!({}),
            |_| {},
        )
        .await;
        let shown = |update: &AgentUpdateSummary| {
            let named = update.media.as_ref().map(Vec::len);
            (update.kind.clone(), update.text.clone(), named)
        };
        let message = |text: &str, named| ("agent_message_chunk".to_owned(), Some(text.to_owned()), named);
        assert_eq!(
            ran.logged.iter().map(shown).collect::<Vec<_>>(),
            [
                message("look: ", None),
                message("[image]", Some(1)),
                message("done", None),
                ("tool_call_update".to_owned(), None, Some(2)),
            ]
        );
        let result = &ran.logged[3].result.as_ref().unwrap().text;
        let at = |part: &str| result.find(part).unwrap_or_else(|| panic!("{part} in {result}"));
        assert!(at("the page") < at("[image]") && at("[image]") < at("[audio]"));
        let media = ran.media();
        let facts = media
            .iter()
            .map(|media| (&*media.media_type, media.size, media.content_hash.clone()));
        let expected = [("image/png", OTHER), ("image/png", PNG), ("audio/mpeg", MP3)];
        let expected = expected.map(|(media_type, bytes)| (media_type, bytes.len() as i64, sha256_bytes(bytes)));
        assert_eq!(facts.collect::<Vec<_>>(), expected);
        assert!(media.iter().all(|media| media.id.starts_with("med_")));
        assert!(media[0].id != media[1].id && media[1].id != media[2].id && media[0].id != media[2].id);
        for bytes in [PNG, OTHER, MP3] {
            assert_eq!(ran.kept(bytes).await.unwrap(), bytes);
            assert!(!ran.log.contains(&encoded(bytes)));
        }
    });
}

#[test]
fn stores_the_same_picture_once_however_often_it_is_returned() {
    let _on = only_features(ON);
    local(async {
        let store = Media::new();
        let watched = store.clone();
        let updates = vec![returned(&[image(PNG)]), returned(&[image(PNG)])];
        let ran = run(updates, json!({}), move |stores| stores.media = Some(watched)).await;
        assert_eq!(ran.media().len(), 2);
        assert_eq!(store.hashes(), [sha256_bytes(PNG)]);
    });
}

/// Asks, before each `agent.update`, whether the bytes it names are stored.
struct Asking {
    inner: Rc<dyn EventStore>,
    media: Rc<dyn MediaStore>,
    there: Rc<RefCell<Vec<bool>>>,
}

#[async_trait(?Send)]
impl EventStore for Asking {
    fn protects(&self) -> bool {
        self.inner.protects()
    }
    fn event_sync(&self) -> Option<&dyn EventSync> {
        self.inner.event_sync()
    }
    async fn append(&self, input: OrreryEventInput) -> Result<OrreryEvent> {
        if let OrreryEventPayload::AgentUpdate(said) = &input.payload {
            for named in said.update.media.iter().flatten() {
                let there = self.media.read(&named.content_hash).await?.is_some();
                self.there.borrow_mut().push(there);
            }
        }
        self.inner.append(input).await
    }
    async fn read(&self, run_id: &str) -> Result<Vec<OrreryEvent>> {
        self.inner.read(run_id).await
    }
    async fn list_runs(&self) -> Result<Vec<String>> {
        self.inner.list_runs().await
    }
    fn subscribe(&self, listener: EventListener, filter: EventFilter) -> Subscription {
        self.inner.subscribe(listener, filter)
    }
}

#[test]
fn appends_an_event_only_once_the_bytes_it_names_are_stored() {
    let _on = only_features(ON);
    local(async {
        let there: Rc<RefCell<Vec<bool>>> = Rc::default();
        let asked = there.clone();
        let updates = vec![returned(&[image(PNG)]), said(&image(OTHER))];
        run(updates, json!({}), move |stores| {
            stores.events = Rc::new(Asking {
                inner: stores.events.clone(),
                media: stores.media.clone().unwrap(),
                there: asked,
            });
        })
        .await;
        assert_eq!(there.take(), [true, true]);
    });
}

/// A media store that says what it holds. It can refuse some bytes, or hold every write back until it is told
/// how that one ends.
struct Media {
    kept: InMemoryMediaStore,
    hashes: RefCell<Vec<String>>,
    refuses: RefCell<Vec<String>>,
    held: Cell<bool>,
    writes: RefCell<Vec<Resolver<bool>>>,
}

impl Media {
    fn new() -> Rc<Self> {
        Rc::new(Media {
            kept: InMemoryMediaStore::default(),
            hashes: RefCell::default(),
            refuses: RefCell::default(),
            held: Cell::new(false),
            writes: RefCell::default(),
        })
    }

    /// `list()`.
    fn hashes(&self) -> Vec<String> {
        let mut hashes = self.hashes.borrow().clone();
        hashes.sort();
        hashes.dedup();
        hashes
    }
}

#[async_trait(?Send)]
impl MediaStore for Media {
    async fn put(&self, bytes: Vec<u8>) -> Result<String> {
        let hash = sha256_bytes(&bytes);
        let stores = if self.held.get() {
            let (told, tell) = Promise::with_resolver();
            self.writes.borrow_mut().push(tell);
            told.await
        } else {
            !self.refuses.borrow().contains(&hash)
        };
        if !stores {
            return Err(OrreryError::plain("ENOSPC: /private/place"));
        }
        self.hashes.borrow_mut().push(hash);
        self.kept.put(bytes).await
    }
    async fn read(&self, content_hash: &str) -> Result<Option<Vec<u8>>> {
        self.kept.read(content_hash).await
    }
    async fn identity(&self, content_hash: &str) -> Result<Option<String>> {
        self.kept.identity(content_hash).await
    }
}

#[test]
fn goes_on_with_the_step_when_an_item_is_malformed_or_the_store_fails_and_says_what_is_missing() {
    let _on = only_features(ON);
    local(async {
        let store = Media::new();
        store.refuses.borrow_mut().push(sha256_bytes(OTHER));
        let malformed = json!({ "type": "image", "data": "%% not base64 %%", "mimeType": "image/png" });
        let update = returned(&[text("three"), malformed, image(OTHER), image(PNG)]);
        let ran = run(vec![update], json!({}), move |stores| stores.media = Some(store)).await;
        assert_eq!(
            omitted(&ran.logged[0]),
            json!([
                { "reason": "malformed", "detail": "A picture was left out: it was not valid base64." },
                { "reason": "notStored", "detail": "A picture was left out: it could not be stored." },
            ])
        );
        let hashes: Vec<_> = ran.media().into_iter().map(|media| media.content_hash).collect();
        assert_eq!(hashes, [sha256_bytes(PNG)]);
        assert!(!ran.log.contains("not base64 %%") && !ran.log.contains("ENOSPC"));
    });
}

#[test]
fn leaves_out_a_picture_whose_bytes_hold_a_value_the_run_protects_without_quoting_it() {
    let _on = only_features(ON);
    local(async {
        let token = "tok-5f1c-sentinel";
        let holds = [PNG, b"tEXt", token.as_bytes()].concat();
        let store = Media::new();
        let watched = store.clone();
        let updates = vec![returned(&[image(&holds), image(PNG)])];
        let ran = run(updates, json!({ "token": token }), move |stores| {
            stores.media = Some(watched);
        })
        .await;
        let detail = "A picture was left out: it holds a value this run protects.";
        assert_eq!(
            omitted(&ran.logged[0]),
            json!([{ "reason": "protected", "detail": detail }])
        );
        assert_eq!(store.hashes(), [sha256_bytes(PNG)]);
        assert!(!ran.log.contains(token));
    });
}

#[test]
fn does_not_take_a_short_protected_value_for_one_found_by_chance() {
    let _on = only_features(ON);
    local(async {
        let ran = run(vec![returned(&[image(PNG)])], json!({ "token": "PNG" }), |_| {}).await;
        assert_eq!(ran.media().len(), 1);
    });
}

/// A run as an interpreter that takes it up has it.
async fn loaded(engine: &Engine, run_id: &str, definition: WorkflowDefinition, lines: Rc<Lines>) -> Rc<RunContext> {
    let orchestrator = engine.orchestrator.clone();
    let deps = RunContextDeps {
        stores: orchestrator.stores().clone(),
        clock: Rc::new(FakeClock::new()),
        logger: lines,
        work_items: Rc::new(orchestrator.plan.clone()),
        load_state: Rc::new(move |id| {
            let orchestrator = orchestrator.clone();
            Box::pin(async move { orchestrator.get_state(&id).await })
        }),
    };
    RunContext::load(run_id, definition.into(), deps).await.unwrap()
}

#[test]
fn counts_what_the_runs_log_already_names_after_a_restart() {
    let _on = only_features(ON);
    local(async {
        let updates = vec![returned(&[image(PNG), image(OTHER)]), returned(&[image(PNG)])];
        let ran = run(updates, json!({}), |_| {}).await;
        let resumed = loaded(&ran.engine, &ran.run_id, workflow(PICTURES), Lines::new()).await;
        let counted: Vec<_> = resumed.media.borrow().clone().into_iter().collect();
        let of = |bytes: &[u8]| (sha256_bytes(bytes), bytes.len() as i64);
        assert_eq!(counted, [of(PNG), of(OTHER)]);
    });
}

#[test]
fn with_remote_files_off_stores_nothing_and_the_log_holds_a_short_note_in_place_of_the_data() {
    let _off = only_features(&[]);
    local(async {
        let store = Media::new();
        let watched = store.clone();
        let updates = vec![
            said(&text("look: ")),
            said(&image(PNG)),
            said(&text(" done")),
            returned(&[text("the page"), image(OTHER)]),
        ];
        let ran = run(updates, json!({}), move |stores| stores.media = Some(watched)).await;
        // A message stays one event, as before.
        assert_eq!(
            to_value(&ran.logged[0]),
            json!({ "kind": "agent_message_chunk", "text": "look: [image] done" })
        );
        let result = &ran.logged[1].result.as_ref().unwrap().text;
        assert!(result.contains("the page") && result.contains("[image]"), "{result}");
        assert_eq!(store.hashes(), Vec::<String>::new());
        assert!(!ran.log.contains("\"media"));
        for bytes in [PNG, OTHER] {
            assert!(!ran.log.contains(&encoded(bytes)));
        }
    });
}

/// The limits of what a run keeps.
struct Limits {
    run: Rc<RunContext>,
    store: Rc<Media>,
    keeper: RunMediaKeeper,
    lines: Rc<Lines>,
}

impl Limits {
    /// A run that already keeps this many bytes.
    async fn after(earlier: i64) -> Self {
        let engine = Engine::new([plain("w", "1")]);
        engine.created("run_a", "w").await;
        let lines = Lines::new();
        let mut definition = plain("w", "1");
        definition.version = "1.0.0".to_owned();
        let run = loaded(&engine, "run_a", definition, lines.clone()).await;
        if earlier > 0 {
            run.media.borrow_mut().insert("earlier".to_owned(), earlier);
        }
        let store = Media::new();
        Limits {
            keeper: RunMediaKeeper::new(run.clone(), store.clone(), Rc::new(FakeClock::new())),
            run,
            store,
            lines,
        }
    }

    async fn keep(&self, items: &[AgentMediaItem]) -> KeptMedia {
        let items: Vec<UpdateMedia> = items.iter().cloned().map(UpdateMedia::from).collect();
        self.keeper.keep(&items).await
    }

    fn total(&self) -> i64 {
        self.run.media.borrow().values().sum()
    }
}

fn item(bytes: &[u8]) -> AgentMediaItem {
    AgentMediaItem {
        data: to_base64(bytes),
        media_type: "image/png".to_owned(),
        name: None,
    }
}

fn reasons(kept: &KeptMedia) -> Vec<&str> {
    let omitted = kept.media_omitted.iter().flatten();
    omitted.map(|omitted| &*omitted.reason).collect()
}

fn named(kept: &KeptMedia) -> usize {
    kept.media.as_ref().map_or(0, Vec::len)
}

const ITEM_MAX: usize = AGENT_MEDIA_ITEM_MAX_BYTES as usize;

#[test]
fn keeps_an_item_at_the_size_limit_and_leaves_out_one_past_it() {
    local(async {
        let limits = Limits::after(0).await;
        let most = vec![0; ITEM_MAX];
        let past = |bytes: usize| AgentMediaItem {
            media_type: "Audio/wav".to_owned(),
            ..item(&vec![0; bytes])
        };
        // One byte past it has as much text as the most there is; four bytes past it have more.
        let kept = limits
            .keep(&[item(&most), past(ITEM_MAX + 1), past(ITEM_MAX + 4)])
            .await;
        let media = kept.media.unwrap();
        assert_eq!(media.len(), 1);
        assert_eq!(
            (media[0].size, &*media[0].media_type),
            (AGENT_MEDIA_ITEM_MAX_BYTES, "application/octet-stream")
        );
        let too_large = json!({
            "reason": "tooLarge",
            "detail": "A recording was left out: it is larger than 20 MiB.",
        });
        assert_eq!(to_value(&kept.media_omitted), json!([too_large, too_large]));
        assert_eq!(limits.store.hashes(), [sha256_bytes(&most)]);
    });
}

#[test]
fn stops_at_the_runs_limit_also_for_steps_side_by_side_and_counts_the_same_bytes_once() {
    local(async {
        let limits = Limits::after(AGENT_MEDIA_RUN_MAX_BYTES - PNG.len() as i64).await;
        let (png, other) = ([item(PNG)], [item(OTHER)]);
        let (one, two) = tokio::join!(limits.keep(&png), limits.keep(&other));
        assert_eq!(named(&one), 1);
        let detail = "A picture was left out: a run keeps at most 200 MiB of pictures and audio.";
        assert_eq!(two.media, None);
        assert_eq!(
            to_value(&two.media_omitted),
            json!([{ "reason": "runLimit", "detail": detail }])
        );
        assert_eq!(named(&limits.keep(&png).await), 1);
        assert_eq!(limits.store.hashes(), [sha256_bytes(PNG)]);
        let counted: Vec<_> = limits.run.media.borrow().keys().cloned().collect();
        assert_eq!(counted, ["earlier".to_owned(), sha256_bytes(PNG)]);
        assert!(limits.run.media_writes.borrow().is_empty());
    });
}

/// What another daemon has: it answers after a moment, and both are noted.
struct Elsewhere {
    name: &'static str,
    answer: Result<Vec<u8>, AgentMediaOmitted>,
    order: Rc<RefCell<Vec<String>>>,
}

#[async_trait(?Send)]
impl MediaFetch for Elsewhere {
    async fn fetch(&self) -> Result<Vec<u8>, AgentMediaOmitted> {
        self.order.borrow_mut().push(format!("{} asked", self.name));
        tokio::time::sleep(Duration::from_millis(5)).await;
        self.order.borrow_mut().push(format!("{} came", self.name));
        self.answer.clone()
    }
}

#[test]
fn fetches_items_that_are_on_another_daemon_one_at_a_time_under_the_same_limits_and_says_which_did_not_come() {
    local(async {
        let limits = Limits::after(AGENT_MEDIA_RUN_MAX_BYTES - PNG.len() as i64).await;
        let order: Rc<RefCell<Vec<String>>> = Rc::default();
        let remote = |name, answer| {
            UpdateMedia::Remote(RemoteMediaItem {
                media_type: "image/png".to_owned(),
                name: Some(String::from(name)),
                bytes: Rc::new(Elsewhere {
                    name,
                    answer,
                    order: order.clone(),
                }),
            })
        };
        let not_copied = AgentMediaOmitted {
            reason: "notCopied".to_owned(),
            detail: "A picture was left out: it did not come.".to_owned(),
        };
        let items = [
            remote("a", Ok(PNG.to_vec())),
            remote("b", Err(not_copied.clone())),
            remote("c", Ok(OTHER.to_vec())),
        ];
        let kept = limits.keeper.keep(&items).await;
        assert_eq!(reasons(&kept), ["notCopied", "runLimit"]);
        assert_eq!(kept.media_omitted.as_ref().unwrap()[0], not_copied);
        let [media] = &kept.media.unwrap()[..] else {
            panic!("one is kept");
        };
        assert_eq!(
            (media.name.as_deref(), &media.content_hash, &*media.media_type),
            (Some("a"), &sha256_bytes(PNG), "image/png")
        );
        let in_turn = ["a asked", "a came", "b asked", "b came", "c asked", "c came"];
        assert_eq!(*order.borrow(), in_turn);
        assert_eq!(limits.store.hashes(), [sha256_bytes(PNG)]);
        let counted: Vec<_> = limits.run.media.borrow().keys().cloned().collect();
        assert_eq!(counted, ["earlier".to_owned(), sha256_bytes(PNG)]);
    });
}

#[test]
fn does_not_count_an_item_it_could_not_store() {
    local(async {
        let limits = Limits::after(0).await;
        limits.store.refuses.borrow_mut().push(sha256_bytes(PNG));
        assert_eq!(reasons(&limits.keep(&[item(PNG)]).await), ["notStored"]);
        assert_eq!(limits.total(), 0);
        let warned = limits.lines.at(orrery_base::LogLevel::Warn);
        assert_eq!(warned, ["media an agent returned was not stored"]);
        // Nothing is left of the write that failed: the next one is its own.
        limits.store.refuses.borrow_mut().clear();
        assert_eq!(named(&limits.keep(&[item(PNG)]).await), 1);
    });
}

#[test]
fn keeps_its_space_for_bytes_two_steps_return_at_once_until_neither_can_still_store_them() {
    local(async {
        let limits = Limits::after(AGENT_MEDIA_RUN_MAX_BYTES - PNG.len() as i64).await;
        limits.store.held.set(true);
        let png = [item(PNG)];
        let mut steps = Box::pin(async { tokio::join!(limits.keep(&png), limits.keep(&png)) });
        assert!(steps.as_mut().now_or_never().is_none());
        settle().await;
        // One write for both, so both hear how it ended.
        assert_eq!(limits.store.writes.borrow().len(), 1);
        let first = limits.store.writes.borrow_mut().remove(0);
        first.resolve(false);
        let (one, two) = steps.await;
        assert_eq!((reasons(&one), reasons(&two)), (vec!["notStored"], vec!["notStored"]));
        // The space that was given back is taken by another step.
        let another = [item(&OTHER[..PNG.len().min(OTHER.len())])];
        let mut other = Box::pin(limits.keep(&another));
        assert!(other.as_mut().now_or_never().is_none());
        settle().await;
        let write = limits.store.writes.borrow_mut().remove(0);
        write.resolve(true);
        assert_eq!(named(&other.await), 1);
        assert!(limits.total() <= AGENT_MEDIA_RUN_MAX_BYTES);
        assert_eq!(limits.store.hashes().len(), 1);
    });
}

#[test]
fn names_only_so_many_items_of_one_update_and_says_how_many_more_there_were() {
    local(async {
        let limits = Limits::after(0).await;
        let items: Vec<_> = (0..AGENT_MEDIA_PER_UPDATE + 3)
            .map(|n| item(format!("p{n}").as_bytes()))
            .collect();
        let kept = limits.keep(&items).await;
        assert_eq!(named(&kept) as i64, AGENT_MEDIA_PER_UPDATE);
        let detail = "3 more left out: at most 32 pictures and recordings of one update are kept.";
        assert_eq!(
            to_value(&kept.media_omitted),
            json!([{ "reason": "tooMany", "detail": detail }])
        );
    });
}

#[test]
fn leaves_out_what_is_not_the_base64_of_any_bytes() {
    local(async {
        let limits = Limits::after(0).await;
        for data in [
            "", "=", "A", "AAA", "AA==AA==", "AA=", "AAAA\n", "-_-_", "AB==", "\u{e9}",
        ] {
            let malformed = AgentMediaItem {
                data: data.to_owned(),
                ..item(&[])
            };
            assert_eq!(reasons(&limits.keep(&[malformed]).await), ["malformed"], "{data:?}");
        }
        assert_eq!(limits.store.hashes(), Vec::<String>::new());
    });
}

#[test]
fn keeps_the_name_an_agent_gave_and_the_time_of_the_runs_clock() {
    local(async {
        let limits = Limits::after(0).await;
        let plot = AgentMediaItem {
            name: Some("plot.png".to_owned()),
            media_type: "image/*".to_owned(),
            ..item(PNG)
        };
        let kept = limits.keep(&[plot]).await.media.unwrap().remove(0);
        assert_eq!(kept.name.as_deref(), Some("plot.png"));
        assert_eq!(kept.media_type, "image/png");
        let now = FakeClock::new().now() as u64;
        let at = orrery_core::ids::new_id_at(orrery_core::ids::IdPrefix::Media, now);
        assert_eq!(kept.id[..14], at[..14]);
    });
}

/// From packages/daemon/test/run-media-2536.test.ts: each of the three routes, from what the agent sends to
/// `read_run_media`, over a store on disk opened again.
mod routes {
    use std::collections::HashMap;

    use orrery_claude::session::session_updates;
    use orrery_codex::codex_app_server_session::items::{CodexItemPhase, codex_item_update};
    use orrery_contracts::agents::{AgentHost, AgentProcessHandle, AgentRegistry, HostLayer, SpawnAgentOptions};
    use orrery_hosts::LocalHost;
    use orrery_model::AgentSpec;
    use orrery_reads::run_media::read_run_media;
    use orrery_run::orchestrator::SessionFactory;
    use orrery_run::workspace::LocalWorkspaceProvider;
    use orrery_schema::Parse as _;
    use orrery_store::file_stores;
    use orrery_testkit::TempWorkspace;
    use orrery_testkit::agents::{Script, ScriptedHost};
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::harness::Acp;

    /// This machine, whose agents are the scripted ones.
    struct Machine {
        files: Rc<dyn AgentHost>,
        agents: Rc<ScriptedHost>,
    }

    #[async_trait(?Send)]
    impl HostLayer for Machine {
        fn inner(&self) -> &Rc<dyn AgentHost> {
            &self.files
        }

        async fn spawn_agent(
            &self,
            agent: &AgentSpec,
            options: SpawnAgentOptions,
        ) -> Result<Rc<dyn AgentProcessHandle>> {
            self.agents.spawn_agent(agent, options).await
        }
    }

    /// An agent that answers a prompt with one tool call that returns text and a picture.
    async fn screenshot(mut script: Script) {
        while let Some(message) = script.read().await {
            let result = match message["method"].as_str() {
                Some("initialize") => json!({ "protocolVersion": 1, "agentCapabilities": {} }),
                Some("session/new") => json!({ "sessionId": "s1" }),
                Some("session/prompt") => {
                    let call = json!({
                        "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Screenshot", "status": "in_progress",
                    });
                    for update in [call, returned(&[text("the page"), image(PNG)])] {
                        let params = json!({ "sessionId": "s1", "update": update });
                        let sent = json!({ "jsonrpc": "2.0", "method": "session/update", "params": params });
                        script.write(sent).await;
                    }
                    json!({ "stopReason": "end_turn" })
                }
                _ => continue,
            };
            script.answer(&message, result).await;
        }
    }

    fn claude() -> Vec<Json> {
        let message = |role: &str, block: Json| json!({ "type": role, "parent_tool_use_id": null, "session_id": "s", "message": { "role": role, "content": [block] } });
        let source = json!({ "type": "base64", "media_type": "image/png", "data": to_base64(PNG) });
        let used = json!({ "type": "tool_use", "id": "t1", "name": "Read", "input": { "file_path": "a.png" } });
        let result = json!({
            "type": "tool_result", "tool_use_id": "t1", "content": [{ "type": "image", "source": source }],
        });
        let mut tools = HashMap::new();
        let messages = [message("assistant", used), message("user", result)];
        let updates = messages.iter().flat_map(|message| session_updates(message, &mut tools));
        updates.map(|update| to_value(&update)).collect()
    }

    fn codex() -> Vec<Json> {
        let call = |status: &str, result: Json| {
            json!({
                "type": "mcpToolCall", "id": "m1", "server": "browser", "tool": "screenshot", "arguments": {},
                "status": status, "result": result,
            })
        };
        let started = call("inProgress", Json::Null);
        let completed = call("completed", json!({ "content": [image(PNG)] }));
        let started = codex_item_update(&started, CodexItemPhase::Started);
        let completed = codex_item_update(&completed, CodexItemPhase::Completed);
        started.iter().chain(&completed).map(to_value).collect()
    }

    /// The files below `dir`, and what each holds.
    fn contents(dir: &std::path::Path, found: &mut Vec<(String, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                contents(&entry.path(), found);
            } else {
                found.push((entry.path().display().to_string(), std::fs::read(entry.path()).unwrap()));
            }
        }
    }

    /// Runs `pictures` over a store on disk, whose agent is on this host.
    fn reads_back(host: Rc<ScriptedHost>, factory: impl FnOnce() -> Rc<dyn SessionFactory>) {
        let _on = only_features(ON);
        let dir = TempWorkspace::new();
        let path = dir.path().to_str().unwrap();
        local(async {
            let agents = AgentRegistry::new(orrery_base::system_clock());
            let files = Rc::new(LocalHost::new(orrery_model::LocalHost::new("local".to_owned())));
            agents.add_host(Rc::new(Machine { files, agents: host })).unwrap();
            let agent = json!({ "id": "a", "command": "unused", "roles": ["coder"] });
            agents.add_agent(AgentSpec::parse(&agent).unwrap()).unwrap();
            let engine = Engine::with([workflow(PICTURES)], |options| {
                options.stores = file_stores(path, None, None).unwrap();
                options.agents = Rc::new(agents);
                options.session_factory = factory();
                options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(path)));
            });
            let state = engine.start_and_run("pictures", json!({})).await;
            assert_completed(&state);

            let stores = file_stores(path, None, None).unwrap();
            let events = stores.events.read(&state.run.id).await.unwrap();
            let named = events.iter().filter_map(|event| match &event.payload {
                OrreryEventPayload::AgentUpdate(said) => said.update.media.clone(),
                _ => None,
            });
            let named: Vec<AgentMedia> = named.flatten().collect();
            assert_eq!(named.len(), 1);
            let found = read_run_media(&stores, &state.run.id, &named[0].id).await.unwrap();
            let found = found.unwrap();
            assert_eq!(found.bytes.unwrap(), PNG);
            assert_eq!(
                (&*found.name, &*found.media_type, found.size, &*found.content_hash),
                ("image.png", "image/png", PNG.len() as i64, &*sha256_bytes(PNG))
            );
        });
        let mut files = Vec::new();
        contents(dir.path(), &mut files);
        assert!(files.iter().any(|(name, _)| name.ends_with(&sha256_bytes(PNG))));
        let encoded = encoded(PNG);
        for (name, bytes) in files {
            assert!(!String::from_utf8_lossy(&bytes).contains(&encoded), "{name}");
        }
    }

    /// A session that sends `updates` in its turn, each as its route's own mapping made it.
    fn playing(updates: Vec<Json>) {
        let nothing = ScriptedHost::new(|_| async { unreachable!("no process is started") });
        reads_back(nothing, || sending(updates));
    }

    #[test]
    fn a_picture_a_tool_returned_is_read_back_from_an_acp_agent() {
        reads_back(ScriptedHost::new(screenshot), || Rc::new(Acp));
    }

    #[test]
    fn a_picture_a_tool_returned_is_read_back_from_the_claude_agent_sdk() {
        playing(claude());
    }

    #[test]
    fn a_picture_a_tool_returned_is_read_back_from_the_codex_app_server() {
        playing(codex());
    }
}
