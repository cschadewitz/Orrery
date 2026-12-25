//! A store to switch between files and SQLite, and what is in it on either side. From
//! packages/store/test/fixtures: sqlite-store-fixture.ts and the two that are killed mid-switch.

use std::collections::BTreeMap;
use std::rc::Rc;

use orrery_base::{Json, OrreryError, Result, json, node_path};
use orrery_core::workflow::parse_workflow;
use orrery_js::buffer;
use orrery_model::{OrreryEventInput, Request, WorkflowDefinition};
use orrery_schema::Parse as _;
use orrery_store::{ArtifactQuery, DocumentStore, StoreBackend, Stores, file_stores};
use orrery_store_format::sqlite::legacy_fence::{LEGACY_FENCE_NOTE, LEGACY_FENCES, SQLITE_SWITCH_DIR};
use orrery_store_format::sqlite::stores::SQLITE_METADATA_FILE;
use orrery_store_format::store_format::{
    StoreFormatMode, StoreFormatOptions, StoreFormatOutcome, StoreWriteFence, enter_store_format,
};
use orrery_store_format::store_format_switch::{SwitchHooks, SwitchOptions, SwitchOutcome};
use orrery_sys::fs::Stat;
use orrery_sys::fs::sync as fs;
use orrery_sys::protected_file::{read_private_json, write_private_json};
use orrery_sys::{SysResultExt as _, process};
use pretty_assertions::assert_eq;

use crate::sqlite_fixture::{kinds, put_artifact, request_linked, run_started, sqlite};
use crate::support::{TempStore, child, failing_hook, hook, typed};

pub fn run_created(run_id: &str) -> OrreryEventInput {
    let payload = json!({
        "workflowId": "pinned", "workflowVersion": "1", "workspace": { "hostId": "local", "cwd": "/w" }, "vars": {},
    });
    typed(json!({ "type": "run.created", "runId": run_id, "payload": payload }))
}

pub fn request(id: &str) -> Request {
    let at = "2026-11-23T00:00:00.000Z";
    Request::parse(&json!({ "id": id, "title": "A request", "body": "", "createdAt": at, "updatedAt": at })).unwrap()
}

pub fn workflow() -> WorkflowDefinition {
    let text = "id: pinned\nname: Pinned\nstart: e\nnodes: { e: { type: end } }\nedges: []";
    parse_workflow(text, "workflow.yaml").unwrap()
}

/// The workflow with another version.
pub fn second_version() -> WorkflowDefinition {
    WorkflowDefinition {
        version: "2".to_owned(),
        ..workflow()
    }
}

pub fn old_workflow() -> WorkflowDefinition {
    let text = "id: old\nname: Old\nstart: e\nnodes: { e: { type: end } }\nedges: []";
    parse_workflow(text, "workflow.yaml").unwrap()
}

pub fn enter_options(mode: StoreFormatMode) -> StoreFormatOptions {
    StoreFormatOptions::new("0.8.0", mode)
}

/// What a start does with the store before it opens it.
pub async fn enter(dir: &str) -> Result<StoreFormatOutcome> {
    enter_store_format(dir, enter_options(StoreFormatMode::Write)).await
}

/// What a check that must change nothing does.
pub async fn inspect(dir: &str) -> Result<StoreFormatOutcome> {
    enter_store_format(dir, enter_options(StoreFormatMode::Read)).await
}

pub fn files(dir: &str) -> Stores {
    file_stores(dir, None, None).unwrap()
}

pub async fn private_record(store: &TempStore, name: &str) -> Option<Json> {
    read_private_json(&store.at("private-execution"), name).await.unwrap()
}

pub async fn put_private_record(store: &TempStore, name: &str, secret: i64) {
    let record = json!({ "secret": secret });
    write_private_json(&store.at("private-execution"), name, &record)
        .await
        .unwrap();
}

/// A store on files with something at every path the legacy fence covers.
pub async fn populated() -> TempStore {
    let store = TempStore::new();
    enter(&store.dir).await.unwrap();
    let files = files(&store.dir);
    files.events.append(run_created("run_a")).await.unwrap();
    files.events.append(run_started("run_a")).await.unwrap();
    files.requests.put(request("req_1")).await.unwrap();
    files
        .plan
        .journal
        .append(request_linked("plan_a", "req_1"))
        .await
        .unwrap();
    put_artifact(&files, "art_1", "run_a", "hello").await;
    assert!(files.workflows.put(&workflow()).await.unwrap());
    put_private_record(&store, "record.json", 1).await;
    // A plain snapshot an Orrery before 0.7 pinned.
    fs::mkdir_all(store.at("workflows")).unwrap();
    store.write("workflows/old@v1.json", orrery_js::json::stringify(&old_workflow()));
    store
}

/// Whether a path is a lock, or in one.
pub fn is_lock(path: &str) -> bool {
    path.split('/').any(|name| name.ends_with(".lock"))
}

/// Every file's bytes, leaving out what a refused switch may leave (backups, the inert database).
pub fn contents(store: &TempStore) -> BTreeMap<String, String> {
    let mut contents = store.contents();
    contents.retain(|path, _| !is_lock(path) && !path.starts_with(SQLITE_METADATA_FILE));
    let shown = contents
        .into_iter()
        .map(|(path, bytes)| (path, buffer::to_base64(&bytes)));
    shown.collect()
}

pub fn is_marker(path: &str) -> bool {
    let Some(info) = fs::lstat(path).unless("ENOENT").unwrap() else {
        return false;
    };
    let file = if info.is_directory() {
        node_path::join(&[path, "ORCA-SQLITE-STORE.json"]) // rename-keep: the fence marker name existing stores hold
    } else {
        path.to_owned()
    };
    let marker = format!("{{\"orcaStore\":\"sqlite\",\"note\":\"{LEGACY_FENCE_NOTE}\"}}\n"); // rename-keep: as above
    fs::read_file(file).is_ok_and(|bytes| bytes == marker.as_bytes())
}

/// Whether a switch's journal is there for the next start.
pub fn has_journal(store: &TempStore) -> bool {
    fs::exists(store.at(&format!("{SQLITE_SWITCH_DIR}/journal.json")))
}

#[track_caller]
pub fn assert_fenced(store: &TempStore) {
    for fence in LEGACY_FENCES {
        assert!(is_marker(&store.at(fence.path)), "{}", fence.path);
    }
    assert!(!fs::exists(store.at(SQLITE_SWITCH_DIR)));
}

/// The ids in `store`, sorted.
pub async fn request_ids(store: &Rc<dyn DocumentStore<Request>>) -> Vec<String> {
    let mut ids: Vec<_> = store
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|request| request.id)
        .collect();
    ids.sort();
    ids
}

pub async fn artifact_ids(stores: &Stores) -> Vec<String> {
    let artifacts = stores.artifacts.list(ArtifactQuery::default()).await.unwrap();
    artifacts.into_iter().map(|artifact| artifact.id).collect()
}

/// What [`populated`] wrote, read on SQLite.
pub async fn assert_reads_on_sqlite(store: &TempStore) {
    let stores = sqlite(&store.dir);
    assert_eq!(
        kinds(&stores.events.read("run_a").await.unwrap()),
        ["run.created", "run.started"]
    );
    assert_eq!(request_ids(&stores.requests).await, ["req_1"]);
    assert_eq!(stores.plan.journal.read("plan_a").await.unwrap().len(), 1);
    assert_eq!(artifact_ids(&stores).await, ["art_1"]);
    for workflow in [workflow(), old_workflow()] {
        let kept = stores.workflows.get(&workflow.id, &workflow.version).await.unwrap();
        assert_eq!(kept, Some(workflow));
    }
    assert_eq!(private_record(store, "record.json").await, Some(json!({ "secret": 1 })));
}

pub fn switch_options() -> SwitchOptions {
    SwitchOptions::new("0.8.0")
}

pub fn with_fence(fence: Rc<dyn StoreWriteFence>) -> SwitchOptions {
    SwitchOptions {
        fence: Some(fence),
        ..switch_options()
    }
}

pub fn with_hooks(hooks: SwitchHooks) -> SwitchOptions {
    SwitchOptions {
        hooks,
        ..switch_options()
    }
}

/// A hook of the switch that runs `run` after each path of the legacy fence.
pub fn step(run: impl Fn(&str) -> Result<()> + 'static) -> SwitchHooks {
    SwitchHooks {
        step: Some(Rc::new(move |path: &str| {
            let done = run(path);
            Box::pin(async { done })
        })),
        ..SwitchHooks::default()
    }
}

/// Fails once `path` is fenced, or restored.
pub fn fails_at(path: &'static str) -> SwitchHooks {
    step(move |done| {
        if done == path {
            return Err(OrreryError::plain("disk full"));
        }
        Ok(())
    })
}

/// A failed flush of the marker, after its rename.
pub fn failed_flush() -> SwitchHooks {
    SwitchHooks {
        after_marker_rename: Some(failing_hook("EIO: i/o error, fsync")),
        ..SwitchHooks::default()
    }
}

/// Dies, as far as the store can tell, once the marker is written.
pub fn dies_after_marker() -> SwitchHooks {
    SwitchHooks {
        after_marker: Some(failing_hook("killed")),
        ..SwitchHooks::default()
    }
}

#[track_caller]
pub fn assert_fails<T>(result: Result<T>, message: &str) {
    let Err(error) = result else {
        panic!("did not fail with {message}");
    };
    assert!(error.message().contains(message), "{error:?}");
}

/// What a finished switch answers with: the format the store is in now, and its backup.
#[track_caller]
pub fn switched(outcome: Result<SwitchOutcome>) -> (&'static str, String) {
    match outcome.unwrap() {
        SwitchOutcome::Switched { epoch, backup } => (epoch, backup),
        current @ SwitchOutcome::Current { .. } => panic!("not switched: {current:?}"),
    }
}

/// The start that settles an interrupted switch, and the backend it ends on.
pub async fn settled(store: &TempStore) -> StoreBackend {
    enter(&store.dir).await.unwrap().backend
}

/// The switch's journal, changed by `change` as if an earlier build had written it.
pub fn rewrite_journal(dir: &str, change: impl FnOnce(&Stat) -> String) {
    let info = fs::lstat(node_path::join(&[dir, SQLITE_METADATA_FILE])).unwrap();
    let path = node_path::join(&[dir, SQLITE_SWITCH_DIR, "journal.json"]);
    let mut journal = orrery_js::json::parse(&fs::read_text(&path).unwrap()).unwrap();
    let recorded = journal["database"].as_str().unwrap().to_owned();
    assert!(
        recorded.starts_with(&format!("{}:{}", info.dev, info.ino)),
        "{recorded}"
    );
    journal["database"] = json!(change(&info));
    fs::write_file(path, orrery_js::json::stringify(&journal) + "\n").unwrap();
}

/// The device and inode alone, as an earlier build or a platform without birth times journals them.
pub fn without_birth_time(info: &Stat) -> String {
    format!("{}:{}", info.dev, info.ino)
}

/// Kills this process, as a power cut or `kill -9` would, once a switch is at `point`: a path of the
/// legacy fence, or the name of a hook.
pub fn killed_at(point: &str) -> SwitchOptions {
    let kill = || {
        process::kill(process::pid().cast_signed(), 9).unwrap();
        unreachable!("killed")
    };
    let at = |name: &str| {
        let here = point == name;
        Some(hook(move || {
            if here {
                kill()
            }
        }))
    };
    let path = point.to_owned();
    with_hooks(SwitchHooks {
        prepared: at("prepared"),
        step: Some(Rc::new(move |done: &str| {
            if done == path {
                kill()
            }
            Box::pin(async { Ok(()) })
        })),
        before_marker: at("beforeMarker"),
        after_marker_rename: at("afterMarkerRename"),
        after_marker: at("afterMarker"),
    })
}

/// Run the test `name` as another process that switches `store` and is killed at `point`.
pub fn kill_at(name: &str, store: &TempStore, point: &str) {
    use std::os::unix::process::ExitStatusExt as _;
    let mut child = child(name, &format!("{point} {}", store.dir));
    let status = child.stdout(std::process::Stdio::null()).status().unwrap();
    assert_eq!(status.signal(), Some(9), "{point}: {status}");
}
