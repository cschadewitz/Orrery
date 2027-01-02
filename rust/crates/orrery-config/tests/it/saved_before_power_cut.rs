//! `packages/daemon/test/saved-before-power-cut.test.ts`: what a power cut may not take back. The files of
//! one's own logins are in orrery-auth's tests.

use std::path::Path;
use std::sync::{Arc, Mutex};

use orrery_base::{LocalBoxFuture, Result, json};
use orrery_config::{ConfigModel, ConfigModelOptions, atomic_source};
use orrery_guards::permissions::{ReplacePolicyOptions, replace_permission_policy_file};
use orrery_js::json::from_value;
use orrery_protocol::ConfigDocument;
use orrery_sys::NodeError;
use orrery_sys::fs::faults::{self, Guard};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

/// A flush, with what stood at the file's own path at that moment.
#[derive(Debug, PartialEq)]
struct Flush {
    folder: bool,
    text: Option<String>,
    published: Option<String>,
}

type Flushes = Arc<Mutex<Vec<Flush>>>;

/// Sees what is flushed of `file` and of its folder. The folder's flush fails with `fails`.
fn watch(file: &str, fails: Option<&'static str>) -> (Flushes, Guard) {
    let flushes = Flushes::default();
    let (seen, file) = (flushes.clone(), file.to_owned());
    let folder = Path::new(&file).parent().unwrap().to_string_lossy().into_owned();
    let read = |path: &str| std::fs::read_to_string(path).ok();
    let guard = faults::on(move |call| {
        let is_folder = call.path == folder;
        // The locks have tests of their own.
        let of_file = call.path.starts_with(&file) && !call.path.contains(".lock");
        if call.syscall != "fsync" || !(is_folder || of_file) {
            return None;
        }
        seen.lock().unwrap().push(Flush {
            folder: is_folder,
            text: read(call.path),
            published: read(&file),
        });
        fails.filter(|_| is_folder).map(|code| NodeError::of(code, "fsync"))
    });
    (flushes, guard)
}

type Write = for<'a> fn(&'a str, &'a str) -> LocalBoxFuture<'a, Result<()>>;

const RULES: &str = r#"{
  "version": 1,
  "agents": {
    "a": {
      "rules": [
        {
          "match": {},
          "decision": "deny"
        }
      ]
    }
  }
}
"#;

fn rules<'a>(file: &'a str, _: &'a str) -> LocalBoxFuture<'a, Result<()>> {
    let rules = json!({ "version": 1, "agents": { "a": { "rules": [{ "match": {}, "decision": "deny" }] } } });
    Box::pin(async move {
        replace_permission_policy_file(file, &rules, ReplacePolicyOptions::default()).await?;
        Ok(())
    })
}

fn config<'a>(file: &'a str, text: &'a str) -> LocalBoxFuture<'a, Result<()>> {
    Box::pin(async move {
        let model = ConfigModel::new(ConfigModelOptions {
            config_dir: Path::new(file).parent().unwrap().to_string_lossy().into_owned(),
            ..ConfigModelOptions::default()
        });
        let revision = model.read(ConfigDocument::Config).await?.revision;
        let params = json!({ "document": "config", "text": text, "expectedRevision": revision });
        model.set(from_value(params).unwrap(), None, None).await?;
        Ok(())
    })
}

fn source<'a>(file: &'a str, text: &'a str) -> LocalBoxFuture<'a, Result<()>> {
    Box::pin(atomic_source(file, text, !Path::new(file).exists()))
}

const WRITERS: [(&str, Write, &str); 3] = [
    ("orrery.permissions.json", rules, RULES),
    ("orrery.config.yaml", config, "version: 1\n"),
    ("a.md", source, "new\n"),
];

#[test]
fn is_on_the_disk_before_it_gets_its_name_and_its_name_before_it_counts_as_saved() {
    local(async {
        for (name, write, text) in WRITERS {
            for before in [None, Some("{}\n")] {
                let work = TempWorkspace::new();
                if let Some(before) = before {
                    work.write(name, before);
                }
                let file = work.join(name).to_string_lossy().into_owned();
                let (flushes, watched) = watch(&file, None);
                write(&file, text).await.unwrap();
                drop(watched);
                assert_eq!(std::fs::read_to_string(&file).unwrap(), text, "{name}");
                let mut expected = vec![Flush {
                    folder: false,
                    text: Some(text.to_owned()),
                    published: before.map(str::to_owned),
                }];
                // Windows has no handle on a folder to flush.
                if cfg!(not(windows)) {
                    expected.push(Flush {
                        folder: true,
                        text: None,
                        published: Some(text.to_owned()),
                    });
                }
                assert_eq!(*flushes.lock().unwrap(), expected, "{name}");
                assert_eq!(work.list("."), [name]);
            }
        }
    });
}

#[test]
#[cfg(not(windows))]
fn is_saved_where_a_folder_cannot_be_flushed_and_says_so_when_the_disk_fails() {
    local(async {
        for (name, write, text) in WRITERS {
            let work = TempWorkspace::new();
            let file = work.join(name).to_string_lossy().into_owned();
            let (_, watched) = watch(&file, Some("EINVAL"));
            write(&file, text).await.unwrap();
            drop(watched);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text, "{name}");

            let work = TempWorkspace::new();
            let file = work.join(name).to_string_lossy().into_owned();
            let (_, watched) = watch(&file, Some("EIO"));
            let error = write(&file, text).await.unwrap_err();
            drop(watched);
            assert!(error.message().starts_with("EIO: "), "{name}: {error}");
        }
    });
}
