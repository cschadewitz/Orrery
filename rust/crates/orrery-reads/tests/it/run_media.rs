//! Reading back a picture or recording an agent returned (#2536), over each kind of store: who gets it, what
//! it is called, and what is said of one whose bytes are gone. From
//! packages/daemon/test/run-media-2536.test.ts; its runs of each route are in orrery-daemon's tests.

use std::rc::Rc;

use orrery_base::{Json, json};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_core::util::hash::sha256_bytes;
use orrery_js::json::from_value;
use orrery_model::AgentMedia;
use orrery_reads::run_media::{RunMediaList, list_run_media, read_run_media};
use orrery_store::{Stores, file_stores, memory_stores};
use orrery_store_format::sqlite::stores::{SqliteStoresOptions, sqlite_stores};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n the rest of a picture \x00\xff\xfe\r\n";

/// Each kind of store, in a folder of its own.
fn on_each(check: impl AsyncFn(&str, Rc<Stores>, &str)) {
    for kind in ["memory", "files", "SQLite"] {
        let dir = TempWorkspace::new();
        let path = dir.path().to_str().unwrap();
        let stores = match kind {
            "memory" => memory_stores(None),
            "files" => file_stores(path, None, None).unwrap(),
            _ => sqlite_stores(path, SqliteStoresOptions::default()).unwrap(),
        };
        local(check(kind, Rc::new(stores), path));
    }
}

async fn append(stores: &Stores, run_id: &str, more: Json) {
    let mut update = json!({ "kind": "tool_call_update" });
    update
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    let payload = json!({ "stepRunId": "s1", "sessionId": "a1", "update": update });
    let event = json!({ "type": "agent.update", "runId": run_id, "payload": payload });
    stores.events.append(from_value(event).unwrap()).await.unwrap();
}

/// Keeps the picture as media that an update of `run_id` names.
async fn keep(stores: &Stores, run_id: &str, change: impl FnOnce(&mut AgentMedia)) -> AgentMedia {
    let hash = stores.media.as_ref().unwrap().put(PNG.to_vec()).await.unwrap();
    let id = new_id(IdPrefix::Media);
    let mut media = AgentMedia::new(id, "image/png".to_owned(), PNG.len() as i64, hash);
    change(&mut media);
    append(stores, run_id, json!({ "text": "before" })).await;
    append(stores, run_id, json!({ "media": [media] })).await;
    media
}

#[test]
fn answers_only_for_the_run_whose_event_names_it_and_the_same_for_every_other_case() {
    on_each(async |kind, stores, _| {
        let mine = keep(&stores, "run_a", |_| {}).await;
        let theirs = keep(&stores, "run_b", |_| {}).await;
        let found = read_run_media(&stores, "run_a", &mine.id).await.unwrap().unwrap();
        assert_eq!(found.content_hash, mine.content_hash);
        assert_eq!(found.bytes.unwrap(), PNG);
        assert!(found.stored.is_some());
        assert_eq!(
            (&*found.name, &*found.media_type, found.size),
            ("image.png", "image/png", PNG.len() as i64)
        );
        // The same bytes under another run's id, an id only mentioned in text, and what is not there.
        append(&stores, "run_a", json!({ "text": format!("see {}", theirs.id) })).await;
        let nowhere = new_id(IdPrefix::Media);
        for (run_id, media_id) in [
            ("run_a", &theirs.id),
            ("run_b", &mine.id),
            ("run_a", &nowhere),
            ("run_none", &mine.id),
            ("run_a", &mine.content_hash),
            ("run_a", &String::new()),
            ("../runs/run_a", &mine.id),
            ("", &mine.id),
        ] {
            let found = read_run_media(&stores, run_id, media_id).await.unwrap();
            assert!(found.is_none(), "{kind}: {run_id} {media_id}");
        }
    });
}

#[test]
fn uses_the_agents_name_for_it_else_one_after_its_type() {
    on_each(async |kind, stores, _| {
        let named = keep(&stores, "run_a", |media| media.name = Some("plot.png".to_owned())).await;
        let opaque = keep(&stores, "run_a", |media| {
            media.media_type = "application/octet-stream".to_owned()
        })
        .await;
        for (media, name) in [(named, "plot.png"), (opaque, "file")] {
            let found = read_run_media(&stores, "run_a", &media.id).await.unwrap().unwrap();
            assert_eq!(found.name, name, "{kind}");
        }
    });
}

#[test]
fn never_answers_damaged_bytes_and_describes_media_whose_bytes_are_gone_without_them() {
    on_each(async |kind, stores, dir| {
        if kind == "memory" {
            return;
        }
        let media = keep(&stores, "run_a", |_| {}).await;
        let file = format!("{dir}/media/{}", sha256_bytes(PNG));
        std::fs::write(&file, "not the picture").unwrap();
        let damaged = read_run_media(&stores, "run_a", &media.id).await.unwrap().unwrap();
        assert_eq!((damaged.size, damaged.bytes), (PNG.len() as i64, None));
        std::fs::remove_file(&file).unwrap();
        let gone = read_run_media(&stores, "run_a", &media.id).await.unwrap().unwrap();
        assert_eq!((gone.name.as_str(), gone.bytes, gone.stored), ("image.png", None, None));
        assert_eq!(gone.content_hash, media.content_hash);
    });
}

#[test]
fn finds_nothing_in_a_log_written_before_media_existed() {
    local(async {
        let dir = TempWorkspace::new();
        let path = dir.path().to_str().unwrap();
        let open = || file_stores(path, None, None).unwrap();
        let media = keep(&open(), "run_a", |_| {}).await;
        // The same log as an earlier Orrery wrote it.
        let log = format!("{path}/runs/run_a.jsonl");
        let lines = std::fs::read_to_string(&log).unwrap();
        let old = lines.lines().map(|line| {
            let mut event = orrery_js::json::parse(line).unwrap();
            let update = event["payload"]["update"].as_object_mut().unwrap();
            update.shift_remove("media");
            format!("{}\n", orrery_js::json::stringify(&event))
        });
        std::fs::write(&log, old.collect::<String>()).unwrap();
        let reopened = open();
        assert_eq!(reopened.events.read("run_a").await.unwrap().len(), 2);
        assert!(read_run_media(&reopened, "run_a", &media.id).await.unwrap().is_none());
    });
}

/// What `dashboard.files` lists of a run (#2547).
#[test]
fn lists_the_newest_media_of_a_run_each_once_by_a_name_after_its_type() {
    on_each(async |kind, stores, _| {
        let names = |list: &RunMediaList| -> Vec<_> { list.media.iter().map(|one| one.media_id.clone()).collect() };
        assert_eq!(
            list_run_media(&stores, "run_a", 5).await.unwrap(),
            RunMediaList::default()
        );
        let first = keep(&stores, "run_a", |media| {
            media.name = Some("SYNTHETIC-name.png".to_owned())
        })
        .await;
        let second = keep(&stores, "run_a", |media| {
            media.media_type = "application/octet-stream".to_owned()
        })
        .await;
        keep(&stores, "run_b", |_| {}).await;
        // Named again, with another that is new: in one update, the last is the newest.
        let third = AgentMedia {
            id: new_id(IdPrefix::Media),
            ..second.clone()
        };
        append(&stores, "run_a", json!({ "media": [first, third] })).await;
        append(&stores, "run_a", json!({ "media": [] })).await;
        append(&stores, "run_a", json!({ "text": "\"media\":[{" })).await;

        let all = list_run_media(&stores, "run_a", 5).await.unwrap();
        assert_eq!(names(&all), [&*third.id, &*first.id, &*second.id], "{kind}");
        assert!(!all.more, "{kind}");
        // Not what the agent called it.
        let one = &all.media[1];
        assert_eq!(
            (one.name, &*one.media_type, one.size),
            ("image.png", "image/png", PNG.len() as i64)
        );
        assert_eq!(&*one.step_run_id, "s1");
        assert_eq!(all.media[0].name, "file");

        let some = list_run_media(&stores, "run_a", 2).await.unwrap();
        assert_eq!(
            (names(&some), some.more),
            (vec![third.id.clone(), first.id.clone()], true),
            "{kind}"
        );
        let exact = list_run_media(&stores, "run_a", 3).await.unwrap();
        assert_eq!((exact.media.len(), exact.more), (3, false), "{kind}");
        for run_id in ["run_none", "../runs/run_a", ""] {
            let none = list_run_media(&stores, run_id, 5).await.unwrap();
            assert_eq!(none, RunMediaList::default(), "{kind}: {run_id}");
        }
    });
}
