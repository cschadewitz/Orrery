//! Every kind of file the store reads, damaged in one place at a time: what is read from it, or how it is
//! refused, is what TypeScript makes of the same bytes. rust/vectors/store/damaged-files.rec.mjs.

use std::rc::Rc;

use orrery_base::{Json, OrreryError, Result, json, node_path};
use orrery_core::canonical_json_unbounded;
use orrery_core::util::hash::sha256;
use orrery_js::{buffer, json as js};
use orrery_schema::{Issue, ZodError};
use orrery_store::{
    ArtifactQuery, CoordinatorJournal as _, CoordinatorJournalOptions, Document, DocumentStore as _, EffectIntent,
    EffectOutbox, EffectOutcome, EffectRecord, EffectView, FileFeedbackBindingStore, HookJournal as _, HookTrustStore,
    HookTrustStoreOptions, IntakeEntry, IntakeJournal as _, IntakeQuery, JsonFileDocumentStore,
    JsonlCoordinatorJournal, JsonlDurableInbox, JsonlDurableInboxOptions, JsonlUiViewJournal, Stores,
    ToolTelemetryScope, UiViewJournal as _, UiViewJournalOptions, feedback_effect_record_schema, file_stores,
    hook_http_effect_record_schema, hook_mcp_effect_record_schema, jsonl_intake_journal, open_hook_journal,
    stored_feedback_batch_schema, stored_feedback_fence_schema, stored_feedback_intent_schema,
    stored_feedback_lane_schema,
};
use serde::{Deserialize, Serialize};

#[cfg(unix)]
use crate::support::chmod;
use crate::support::{TempDir, write};

/// Where a value is, and what it becomes: nothing, or each of `1` in turn.
#[derive(Deserialize)]
struct Place(Vec<Json>, Vec<Json>);

#[derive(Deserialize)]
struct Damage {
    file: String,
    text: String,
    places: Vec<Place>,
    /// From where, how many bytes, and what comes instead, in base64.
    splices: Vec<(usize, usize, String)>,
}

#[derive(Deserialize)]
struct Outcomes {
    whole: String,
    places: Vec<Vec<String>>,
    splices: Vec<String>,
}

const RUN: &str = "run_01JEXAMP1E0000000000000000";
const THREAD: &str = "thr_01JF0000000000000000000000";
const VIEW: &str = "view_01JF0000000000000000000000";

fn stem(file: &str) -> &str {
    node_path::basename(file).rsplit_once('.').unwrap().0
}

fn stores(dir: &str) -> Stores {
    file_stores(dir, None, None).unwrap()
}

fn inbox<T: Serialize + Clone + 'static>(dir: String, schema: fn(Json) -> Result<T>) -> JsonlDurableInbox<T> {
    JsonlDurableInbox::new(dir, schema, JsonlDurableInboxOptions::default())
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

async fn effects<I: EffectIntent, O: EffectOutcome>(
    path: &str,
    schema: fn(Json) -> Result<EffectRecord<I, O>>,
) -> Result<Json> {
    let outbox = EffectOutbox::new(Rc::new(inbox(node_path::dirname(path).to_owned(), schema)));
    let views = outbox.list(stem(path)).await?;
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
            let events = stores()
                .peers
                .unwrap()
                .read(&stem(file).to_uppercase().replace("PSC_", "psc_"))
                .await?;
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
            let journal = jsonl_intake_journal(dir, JsonlDurableInboxOptions::default());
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
        "trust" | "trust-journal" => {
            let options = HookTrustStoreOptions {
                platform: Some("linux"),
                ..HookTrustStoreOptions::default()
            };
            js::to_value(&HookTrustStore::new(dir, options)?.records().await?)
        }
        "coordinator" => {
            let on = |name: &str| (name == "ORRERY_EXPERIMENTAL").then(|| "coordinator".to_owned());
            let options = CoordinatorJournalOptions {
                env: Some(Rc::new(on)),
                ..CoordinatorJournalOptions::default()
            };
            let journal = JsonlCoordinatorJournal::on_disk(dir, options);
            json!([journal.read(THREAD).await?, journal.state(THREAD).await?.next_seq])
        }
        "ui-views" => {
            let journal = JsonlUiViewJournal::new(dir, UiViewJournalOptions::default());
            json!([journal.read(VIEW).await?, journal.state(VIEW).await?.next_seq])
        }
        other => panic!("the recorder damages a kind of file this test does not know: {other}"),
    })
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

#[tokio::test(flavor = "local")]
async fn a_damaged_file_reads_as_typescript_reads_it() {
    let (mut read_as_expected, mut differences) = (0, Vec::new());
    for case in orrery_vectors::load("store/damaged-files.read").cases() {
        // Windows keeps no tool telemetry: its files could not be made private there.
        if cfg!(windows) && case.name == "telemetry" {
            continue;
        }
        let damage: Damage = case.input();
        let Damage {
            file,
            text,
            places,
            splices,
        } = damage;
        let expected: Outcomes = case.answer.output();
        let dir = TempDir::new();
        let path = dir.join(&file);
        orrery_sys::fs::mkdir_all_mode(node_path::dirname(&path), 0o700)
            .await
            .unwrap();
        write(&path, "");
        #[cfg(unix)]
        chmod(&path, 0o600);
        let mut check = async |what: String, bytes: &[u8], expected: &str| {
            write(&path, bytes);
            let outcome = match read(&case.name, dir.path(), &file).await {
                Ok(value) => sha256(&canonical_json_unbounded(&value))[..16].to_owned(),
                Err(error) => refusal(dir.path(), &error),
            };
            if outcome == expected {
                read_as_expected += 1;
            } else {
                differences.push(format!(
                    "{}: {what}\n  TypeScript: {expected}\n  Rust:       {outcome}",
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
        "{} differ, {read_as_expected} do not:\n{shown}",
        differences.len()
    );
}
