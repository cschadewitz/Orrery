//! Every kind of file the store keeps, damaged in one place at a time: what is read from it and what one more
//! write leaves of it, or how either is refused, is what TypeScript makes of the same bytes.
//! rust/vectors/store/damaged-files.rec.mjs.

use std::rc::Rc;

use indexmap::IndexSet;
use orrery_base::{Clock, FakeClock, Json, OrreryError, Result, json, node_path};
use orrery_core::canonical_json_unbounded;
use orrery_core::util::hash::sha256;
use orrery_js::regexp::RegExp;
use orrery_js::{buffer, json as js};
use orrery_model::PeerEvent;
use orrery_schema::{Issue, ZodError};
use orrery_store::{
    ArtifactQuery, CoordinatorJournal as _, CoordinatorJournalOptions, Document, DocumentStore as _, EffectIntent,
    EffectOutbox, EffectOutcome, EffectRecord, EffectView, FileFeedbackBindingStore, HookDeliveryOpen,
    HookJournal as _, HookJournalWriteOptions, HookTrustStore, HookTrustStoreOptions, InboxWriteOptions, IntakeEntry,
    IntakeJournal as _, IntakeQuery, IntakeWriteOptions, JsonFileDocumentStore, JsonlCoordinatorJournal,
    JsonlDurableInbox, JsonlDurableInboxOptions, JsonlUiViewJournal, MailboxAppendOptions, MailboxDecide,
    MemoryAppendOptions, Stores, ToolTelemetryScope, UiViewJournal as _, UiViewJournalOptions,
    feedback_effect_record_schema, file_stores, hook_http_effect_record_schema, hook_mcp_effect_record_schema,
    jsonl_intake_journal, next_feedback_fence, open_hook_journal, stored_feedback_batch_schema,
    stored_feedback_fence_schema, stored_feedback_intent_schema, stored_feedback_lane_schema,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

#[cfg(unix)]
use crate::support::chmod;
use crate::support::{TempDir, names_in, typed, write};

/// Where a value is, and what it becomes: nothing, or each of `1` in turn.
#[derive(Deserialize)]
struct Place(Vec<Json>, Vec<Json>);

#[derive(Deserialize)]
struct Damage {
    file: String,
    text: String,
    /// What the one more write writes; a lease is only read.
    add: Option<Json>,
    places: Vec<Place>,
    /// From where, how many bytes, and what comes instead, in base64.
    splices: Vec<(usize, usize, String)>,
}

/// What came of reading a file, and of a write to it where that is something else.
#[derive(Deserialize, PartialEq, Debug)]
#[serde(untagged)]
enum Outcome {
    Both(String),
    Each(String, String),
}

#[derive(Deserialize)]
struct Outcomes {
    whole: Outcome,
    places: Vec<Vec<Outcome>>,
    splices: Vec<Outcome>,
}

const RUN: &str = "run_01JEXAMP1E0000000000000000";
const THREAD: &str = "thr_01JF0000000000000000000000";
const VIEW: &str = "view_01JF0000000000000000000000";
const AT: &str = "2026-12-01T00:00:00.000Z";

fn stem(file: &str) -> &str {
    node_path::basename(file).rsplit_once('.').unwrap().0
}

fn clock() -> Option<Rc<dyn Clock>> {
    Some(Rc::new(FakeClock::new()))
}

fn stores(dir: &str) -> Stores {
    file_stores(dir, clock(), None).unwrap()
}

fn inbox<T: Serialize + Clone + 'static>(dir: String, schema: fn(Json) -> Result<T>) -> JsonlDurableInbox<T> {
    JsonlDurableInbox::new(dir, schema, inbox_options())
}

fn inbox_options() -> JsonlDurableInboxOptions {
    JsonlDurableInboxOptions {
        clock: clock(),
        logger: None,
    }
}

fn trust(dir: &str) -> Result<HookTrustStore> {
    let now = orrery_js::date::parse(AT).unwrap();
    let options = HookTrustStoreOptions {
        platform: Some("linux"),
        clock: Some(Rc::new(FakeClock::at(now))),
        ..HookTrustStoreOptions::default()
    };
    HookTrustStore::new(dir, options)
}

fn coordinator(dir: &str) -> JsonlCoordinatorJournal {
    let on = |name: &str| (name == "ORRERY_EXPERIMENTAL").then(|| "coordinator".to_owned());
    let options = CoordinatorJournalOptions {
        clock: clock(),
        logger: None,
        env: Some(Rc::new(on)),
    };
    JsonlCoordinatorJournal::on_disk(dir, options)
}

fn views(dir: &str) -> JsonlUiViewJournal {
    JsonlUiViewJournal::new(
        dir,
        UiViewJournalOptions {
            clock: clock(),
            logger: None,
        },
    )
}

/// The scope of a journal of peers, from the name of its file.
fn scope(file: &str) -> String {
    stem(file).to_uppercase().replace("PSC_", "psc_")
}

/// Without the members that TypeScript leaves out, where Rust has `None`.
fn present(mut value: Json) -> Json {
    value.as_object_mut().unwrap().retain(|_, member| !member.is_null());
    value
}

async fn documents<T: Document>(path: &str, schema: fn(Json) -> Result<T>) -> Result<Json> {
    let documents = JsonFileDocumentStore::new(path, schema).list().await?;
    Ok(js::to_value(&documents))
}

async fn put<T: Document>(path: &str, schema: fn(Json) -> Result<T>, document: Json) -> Result<()> {
    JsonFileDocumentStore::new(path, schema).put(schema(document)?).await
}

fn outbox<I: EffectIntent, O: EffectOutcome>(
    path: &str,
    schema: fn(Json) -> Result<EffectRecord<I, O>>,
) -> EffectOutbox<I, O> {
    EffectOutbox::new(Rc::new(inbox(node_path::dirname(path).to_owned(), schema)))
}

async fn intend<I: EffectIntent + DeserializeOwned, O: EffectOutcome>(
    path: &str,
    schema: fn(Json) -> Result<EffectRecord<I, O>>,
    intent: Json,
) -> Result<()> {
    let outbox = outbox(path, schema);
    outbox
        .record_intent(stem(path), typed(intent), InboxWriteOptions::default())
        .await?;
    Ok(())
}

async fn effects<I: EffectIntent, O: EffectOutcome>(
    path: &str,
    schema: fn(Json) -> Result<EffectRecord<I, O>>,
) -> Result<Json> {
    let views = outbox(path, schema).list(stem(path)).await?;
    let view = |view: &EffectView<I, O>| {
        present(json!({
            "intent": view.intent,
            "state": view.state.as_str(),
            "outcome": view.outcome,
            "uncertain": view.uncertain,
            "seq": view.seq,
        }))
    };
    Ok(views.iter().map(view).collect())
}

/// What the store reads from `file` below `dir`, as the recorder's `kinds` read it.
async fn read(kind: &str, dir: &str, file: &str) -> Result<Json> {
    let path = node_path::join(&[dir, file]);
    let stores = || stores(dir);
    Ok(match kind {
        "requests" => js::to_value(&stores().requests.list().await?),
        "work-items" => js::to_value(&stores().work_items.list().await?),
        "claims" => js::to_value(&stores().claims.list().await?),
        "leases" => js::to_value(&stores().leases.list().await?),
        "plans" => js::to_value(&stores().plan.plans.list().await?),
        "plan-journal" => js::to_value(&stores().plan.journal.read("plan_1").await?),
        "artifacts" => js::to_value(&stores().artifacts.list(ArtifactQuery::default()).await?),
        "telemetry" => {
            let telemetry = stores().tool_telemetry.unwrap();
            js::to_value(&telemetry.list(&ToolTelemetryScope::run(RUN), None).await?)
        }
        "memory" => js::to_value(&stores().memory.unwrap().read("ws-1").await?),
        "memory-usage" => {
            let memory = stores().memory.unwrap();
            let (counts, declines) = (
                memory.usage().read("ws-1").await?,
                memory.usage().declines("ws-1").await?,
            );
            json!([counts, declines])
        }
        "peers" => {
            let events = stores().peers.unwrap().read(&scope(file)).await?;
            events.iter().map(|event| js::to_value(&**event)).collect()
        }
        "events" => js::to_value(&stores().events.read("run_1").await?),
        "bindings" => js::to_value(&FileFeedbackBindingStore::for_config_dir(dir).list().await?),
        "lanes" => documents(&path, stored_feedback_lane_schema).await?,
        "batches" => documents(&path, stored_feedback_batch_schema).await?,
        "intents" => documents(&path, stored_feedback_intent_schema).await?,
        "fence" => documents(&path, stored_feedback_fence_schema).await?,
        "effects" => effects(&path, feedback_effect_record_schema).await?,
        "hook-effects" => effects(&path, hook_http_effect_record_schema).await?,
        "hook-mcp-effects" => effects(&path, hook_mcp_effect_record_schema).await?,
        "intake" => {
            let journal = jsonl_intake_journal(dir, inbox_options());
            let entries = journal.events(7001, IntakeQuery::default()).await?;
            let entry = |IntakeEntry { seq, event }| json!({ "seq": seq, "event": event });
            let events: Json = entries.into_iter().map(entry).collect();
            let checkpoint = journal.checkpoint(7001).await?;
            let baseline = journal.baseline(7001, "b1").await?.map(|view| {
                let mut baseline = js::to_value(&view.baseline);
                baseline["adopted"] = json!(view.adopted);
                baseline
            });
            let state = journal.state(7001).await?;
            let fence = state
                .fence
                .map(|fence| json!({ "holder": fence.holder, "token": fence.token }));
            let state = present(json!({
                "observations": state.observations,
                "generation": state.generation,
                "nextSeq": state.next_seq,
                "cursors": state.cursors,
                "fence": fence,
            }));
            json!([events, checkpoint, baseline, state])
        }
        "hook-journal" => {
            let journal = open_hook_journal(dir, None);
            let deliveries = journal.deliveries(stem(file)).await?;
            let states = deliveries
                .iter()
                .map(|one| json!([one.delivery_id, one.state, one.attempts]));
            let states: Json = states.collect();
            json!([journal.read(stem(file)).await?, states])
        }
        "trust" | "trust-journal" => js::to_value(&trust(dir)?.records().await?),
        "coordinator" => {
            let journal = coordinator(dir);
            json!([journal.read(THREAD).await?, journal.state(THREAD).await?.next_seq])
        }
        "ui-views" => {
            let journal = views(dir);
            json!([journal.read(VIEW).await?, journal.state(VIEW).await?.next_seq])
        }
        other => panic!("the recorder damages a kind of file this test does not know: {other}"),
    })
}

/// One more write to `file`, as the recorder's `kinds` make it.
async fn change(kind: &str, dir: &str, file: &str, add: Json) -> Result<()> {
    let path = node_path::join(&[dir, file]);
    let stores = stores(dir);
    match kind {
        "requests" => stores.requests.put(typed(add)).await?,
        "work-items" => stores.work_items.put(typed(add)).await?,
        "claims" => drop(stores.claims.claim(typed(add)).await?),
        "plans" => stores.plan.plans.put(typed(add)).await?,
        "plan-journal" => drop(stores.plan.journal.append(typed(add)).await?),
        "artifacts" => {
            let body = buffer::from_base64(add["body"].as_str().unwrap());
            stores.artifacts.put(typed(add["artifact"].clone()), body).await?;
        }
        "telemetry" => drop(stores.tool_telemetry.unwrap().append(typed(add)).await?),
        "memory" => {
            let memory = stores.memory.unwrap();
            memory
                .append("ws-1", typed(add), MemoryAppendOptions::default())
                .await?;
        }
        "memory-usage" => {
            let (memory, live) = (stores.memory.unwrap(), IndexSet::from(["mem_1".to_owned()]));
            memory.usage().record("ws-1", &typed::<Vec<_>>(add), AT, &live).await?;
        }
        "peers" => {
            let mut draft = add;
            draft["seq"] = json!(0);
            let draft: PeerEvent = typed(draft);
            let decide: MailboxDecide = Rc::new(move |_| Ok(Some(draft.clone())));
            let peers = stores.peers.unwrap();
            peers
                .append(&scope(file), decide, MailboxAppendOptions::default())
                .await?;
        }
        "events" => drop(stores.events.append(typed(add)).await?),
        "bindings" => drop(FileFeedbackBindingStore::for_config_dir(dir).create(typed(add)).await?),
        "lanes" => put(&path, stored_feedback_lane_schema, add).await?,
        "batches" => put(&path, stored_feedback_batch_schema, add).await?,
        "intents" => put(&path, stored_feedback_intent_schema, add).await?,
        "fence" => {
            next_feedback_fence(&JsonFileDocumentStore::new(&path, stored_feedback_fence_schema)).await?;
        }
        "effects" => intend(&path, feedback_effect_record_schema, add).await?,
        "hook-effects" => intend(&path, hook_http_effect_record_schema, add).await?,
        "hook-mcp-effects" => intend(&path, hook_mcp_effect_record_schema, add).await?,
        "intake" => {
            let journal = jsonl_intake_journal(dir, inbox_options());
            let fence = journal.state(7001).await?.fence;
            let options = IntakeWriteOptions {
                fence,
                ..IntakeWriteOptions::default()
            };
            journal.observe(typed(add), options).await?;
        }
        "hook-journal" => {
            let text = |value: &Json| value.as_str().unwrap().to_owned();
            let delivery = HookDeliveryOpen {
                delivery_id: text(&add["deliveryId"]),
                hook: typed(add["hook"].clone()),
                event: typed(add["event"].clone()),
                cursor: typed(add["cursor"].clone()),
                run_id: Some(text(&add["runId"])),
                step_run_id: None,
                lifecycle: None,
                skipped: None,
            };
            let journal = open_hook_journal(dir, clock());
            journal
                .open(stem(file), delivery, HookJournalWriteOptions::default())
                .await?;
        }
        "trust" | "trust-journal" => drop(trust(dir)?.revoke(add.as_str().unwrap(), "owner").await?),
        "coordinator" => drop(coordinator(dir).purge(THREAD).await?),
        "ui-views" => drop(views(dir).purge(VIEW).await?),
        other => panic!("the recorder writes to a kind of file this test does not know: {other}"),
    }
    Ok(())
}

/// What is in the store's files: a document or a line is its value, and what is no JSON is itself. An id
/// made at the fake clock's time is random after that time: it reads `new`.
fn left(dir: &str, made_now: &RegExp) -> Json {
    let mut files = Vec::new();
    let mut directories = vec![String::new()];
    while let Some(directory) = directories.pop() {
        for name in names_in(&node_path::join(&[dir, &directory])) {
            // As the recorder names it, on every system.
            let path = node_path::join(&[&directory, &name]).replace('\\', "/");
            match std::fs::read(node_path::join(&[dir, &path])) {
                Ok(bytes) => files.push((path, bytes)),
                Err(_) => directories.push(path),
            }
        }
    }
    // As the recorder walks: by name, a directory's files where its name is.
    files.sort_by(|(a, _), (b, _)| a.split('/').cmp(b.split('/')));
    let parsed = |text: &str| js::parse(text).unwrap_or_else(|_| json!(text));
    let file = |(path, bytes): (String, Vec<u8>)| {
        let latin1: String = bytes.into_iter().map(char::from).collect();
        let text = made_now.replace(&latin1, "new");
        match path.ends_with(".json") {
            true => json!([path, parsed(&text)]),
            false => json!([path, text.split('\n').map(parsed).collect::<Json>()]),
        }
    };
    files.into_iter().map(file).collect()
}

/// What the recorder says of an error: its code and message, or where its issues are.
fn refusal(dir: &str, error: &OrreryError) -> String {
    if error.is_orrery() {
        return format!(
            "{}: {}",
            error.code(),
            error.message().replace(dir, "").replace('\\', "/")
        );
    }
    let Some(zod) = error.downcast_ref::<ZodError>() else {
        return "not the JSON it should be".to_owned();
    };
    let issue = |issue: &Issue| {
        let path: Vec<_> = issue.path.iter().map(ToString::to_string).collect();
        format!("{} {}", path.join("."), issue.code())
    };
    zod.issues.iter().map(issue).collect::<Vec<_>>().join(", ")
}

/// `value` with `change` at `path`: another value, or nothing where there was one.
fn changed(value: &Json, path: &[Json], change: Option<&Json>) -> Json {
    let mut changed = value.clone();
    let Some((last, parents)) = path.split_last() else {
        return change.unwrap().clone();
    };
    let at = |value: &Json, place: &Json| match value {
        Json::Array(_) => format!("/{place}"),
        _ => format!("/{}", place.as_str().unwrap().replace('~', "~0").replace('/', "~1")),
    };
    let mut parent = &mut changed;
    for place in parents {
        let pointer = at(parent, place);
        parent = parent.pointer_mut(&pointer).unwrap();
    }
    match (parent, change) {
        (Json::Array(items), None) => drop(items.remove(last.as_u64().unwrap() as usize)),
        (Json::Object(fields), None) => drop(fields.shift_remove(last.as_str().unwrap())),
        (parent, Some(change)) => {
            let pointer = at(parent, last);
            *parent.pointer_mut(&pointer).unwrap() = change.clone();
        }
        _ => unreachable!(),
    }
    changed
}

/// The value a file holds: its one document, or its lines.
fn parse(file: &str, text: &str) -> Json {
    if file.ends_with(".json") {
        return js::parse(text).unwrap();
    }
    text.lines().map(|line| js::parse(line).unwrap()).collect()
}

fn print(file: &str, value: &Json) -> String {
    match value {
        Json::Array(records) if !file.ends_with(".json") => {
            records.iter().map(|record| js::stringify(record) + "\n").collect()
        }
        value => js::stringify(value),
    }
}

/// What came of reading or writing: a digest of what was read or is left, or the refusal.
fn outcome(dir: &str, result: Result<Json>) -> String {
    match result {
        Ok(value) => sha256(&canonical_json_unbounded(&value))[..16].to_owned(),
        Err(error) => refusal(dir, &error),
    }
}

#[tokio::test(flavor = "local")]
async fn a_damaged_file_is_read_and_written_as_typescript_does_it() {
    let made_now = RegExp::new("01KDVDNA00[0-9A-Z]{16}", "g").unwrap();
    let (mut as_expected, mut differences) = (0, Vec::new());
    for case in orrery_vectors::load("store/damaged-files.use").cases() {
        // Windows keeps no tool telemetry: its files could not be made private there.
        if cfg!(windows) && case.name == "telemetry" {
            continue;
        }
        // Read as on Linux, by the mode of its folder, and Windows has none.
        if cfg!(windows) && case.name.starts_with("trust") {
            continue;
        }
        let damage: Damage = case.input();
        let Damage {
            file,
            text,
            add,
            places,
            splices,
        } = damage;
        let expected: Outcomes = case.answer.output();
        let mut check = async |what: String, bytes: &[u8], expected: &Outcome| {
            let store = TempDir::new();
            let (dir, path) = (store.path(), store.join(&file));
            orrery_sys::fs::mkdir_all_mode(node_path::dirname(&path), 0o700)
                .await
                .unwrap();
            write(&path, bytes);
            #[cfg(unix)]
            chmod(&path, 0o600);
            let was = outcome(dir, read(&case.name, dir, &file).await);
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "{}: reading wrote", case.name);
            let is = match &add {
                None => was.clone(),
                Some(add) => {
                    let changed = change(&case.name, dir, &file, add.clone()).await;
                    outcome(dir, changed.map(|()| left(dir, &made_now)))
                }
            };
            let outcome = if is == was {
                Outcome::Both(was)
            } else {
                Outcome::Each(was, is)
            };
            if outcome == *expected {
                as_expected += 1;
            } else {
                differences.push(format!(
                    "{}: {what}\n  TypeScript: {expected:?}\n  Rust:       {outcome:?}",
                    case.name
                ));
            }
        };
        check("as it was".to_owned(), text.as_bytes(), &expected.whole).await;
        let value = parse(&file, &text);
        for (Place(at, values), expected) in places.iter().zip(&expected.places) {
            let gone = (!at.is_empty()).then_some(None);
            let changes = gone.into_iter().chain(values.iter().map(Some));
            for (change, expected) in changes.zip(expected) {
                let damaged = print(&file, &changed(&value, at, change));
                let what = format!(
                    "{} is {}",
                    js::stringify(at),
                    change.map_or("gone".to_owned(), js::stringify)
                );
                check(what, damaged.as_bytes(), expected).await;
            }
        }
        for ((start, removed, inserted), expected) in splices.iter().zip(&expected.splices) {
            let inserted = buffer::from_base64(inserted);
            let mut damaged = text.clone().into_bytes();
            damaged.splice(start..&(start + removed), inserted.iter().copied());
            let inserted = inserted.escape_ascii();
            check(
                format!("at {start}, {removed} bytes became \"{inserted}\""),
                &damaged,
                expected,
            )
            .await;
        }
    }
    let shown = differences.iter().take(40).cloned().collect::<Vec<_>>().join("\n");
    assert!(
        differences.is_empty(),
        "{} differ, {as_expected} do not:\n{shown}",
        differences.len()
    );
}
