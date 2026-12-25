//! What a script of config-model.rec.mjs cannot show of a write: a disk that fails, writers at the same
//! time, a caller that goes away, and input that has no answer to compare.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

use orrery_base::{ErrorCode, FakeClock, Json, OrreryError, Result, Subscription, json};
use orrery_config::{Check, ConfigModel, ConfigModelOptions};
use orrery_guards::permissions::{
    AlwaysDecision, RecordAlwaysOptions, SidecarLock, read_permission_policy_file, record_always_decision,
};
use orrery_guards::policy_call::PolicyCall;
use orrery_js::json::from_value;
use orrery_model::features::only_features;
use orrery_protocol::{ConfigDocument, ConfigSetParams, ConfigSetResult, PermissionsSaveJudgedRuleParams};
use orrery_sys::NodeError;
use orrery_sys::file_lock::{CONFIG_FILE_LOCK, with_file_lock};
use orrery_sys::fs::faults;
use orrery_testkit::{TempWorkspace, local, settle};
use pretty_assertions::assert_eq;
use tokio::sync::oneshot;

use crate::workspace::failure;

const CONFIG: &str = "orrery.config.yaml";
const SIDECAR: &str = "orrery.permissions.json";
const TEXT: &str = "version: 1
storeDir: .orrery # where runs live

agents:
  - id: claude
    command: example
";
const RULES: &str = r#"{"version":1,"agents":{"claude":{"rules":[]}}}"#;

struct Desk {
    work: TempWorkspace,
    model: Rc<ConfigModel>,
    heard: Rc<RefCell<Vec<ConfigDocument>>>,
    _hears: Subscription,
}

impl Desk {
    fn new(files: &[(&str, &str)]) -> Self {
        let work = TempWorkspace::new();
        for (name, text) in files {
            work.write(name, text);
        }
        let model = ConfigModel::new(ConfigModelOptions {
            config_dir: work.path().to_string_lossy().into_owned(),
            clock: Some(Rc::new(FakeClock::new())),
            ..ConfigModelOptions::default()
        });
        let heard = Rc::new(RefCell::new(Vec::new()));
        let hears = model.on_change({
            let heard = heard.clone();
            move |change| heard.borrow_mut().push(change.document)
        });
        Self {
            work,
            model,
            heard,
            _hears: hears,
        }
    }

    fn at(&self, name: &str) -> String {
        self.work.join(name).to_string_lossy().into_owned()
    }

    async fn revision(&self, document: ConfigDocument) -> String {
        self.model.read(document).await.unwrap().revision
    }

    /// Writes `change` over what is there now.
    async fn set(&self, document: ConfigDocument, change: Json) -> Result<ConfigSetResult> {
        self.set_with(document, change, None).await
    }

    async fn set_with(&self, document: ConfigDocument, change: Json, check: Option<Check>) -> Result<ConfigSetResult> {
        let params = params(document, &self.revision(document).await, change);
        self.model.set(params, check.clone(), check).await
    }

    /// Everything in the folder: no half-written file and no lock stays behind.
    fn files(&self) -> Vec<String> {
        let mut names = self.work.list(".");
        names.sort();
        names
    }
}

fn params(document: ConfigDocument, revision: &str, mut change: Json) -> ConfigSetParams {
    change["document"] = json!(document);
    change["expectedRevision"] = json!(revision);
    from_value(change).expect("params")
}

/// The code of a refusal, whichever program it is from.
fn code_of(error: &OrreryError) -> Option<String> {
    failure(error)["code"].as_str().map(str::to_owned)
}

fn refusal<T>(result: Result<T>) -> OrreryError {
    match result {
        Ok(_) => panic!("it was not refused"),
        Err(error) => error,
    }
}

/// The TypeScript gives this one empty `details`, which orrery-guards leaves out; no script has it for that.
#[test]
fn a_judged_rule_is_not_saved_over_a_sidecar_that_is_no_json() {
    local(async {
        for (text, told) in [
            (
                "{ \"version\": 1,",
                "Expected double-quoted property name in JSON at position 15 (line 1 column 16)",
            ),
            ("no", "Unexpected token 'o', \"no\" is not valid JSON"),
        ] {
            let desk = Desk::new(&[(CONFIG, TEXT), (SIDECAR, text)]);
            let params: PermissionsSaveJudgedRuleParams = from_value(json!({
                "agentId": "claude",
                "match": { "kind": "read" },
                "criterion": "Reading the docs.",
            }))
            .unwrap();
            let error = refusal(desk.model.save_judged_rule(params, None).await);
            assert!(error.is(ErrorCode::ConfigInvalid));
            assert_eq!(error.message(), format!("{}: {told}", desk.at(SIDECAR)));
            assert_eq!(desk.work.read(SIDECAR), text);
            assert_eq!(desk.files(), [CONFIG, SIDECAR]);
            assert!(desk.heard.borrow().is_empty());
        }
    });
}

#[test]
fn a_write_that_the_disk_refuses_leaves_the_document_and_nothing_beside_it() {
    local(async {
        for (document, name, before, after) in [
            (ConfigDocument::Config, CONFIG, TEXT, "version: 1\n"),
            (
                ConfigDocument::Permissions,
                SIDECAR,
                RULES,
                r#"{"version":1,"agents":{}}"#,
            ),
        ] {
            for (syscall, code) in [
                ("open", "EACCES"),
                ("write", "ENOSPC"),
                ("close", "EIO"),
                ("rename", "EPERM"),
            ] {
                let desk = Desk::new(&[(CONFIG, TEXT), (SIDECAR, RULES)]);
                let half = format!("{}.{}.tmp", desk.at(name), std::process::id());
                let guard = faults::on(move |call| {
                    (call.syscall == syscall && Path::new(call.path) == Path::new(&half))
                        .then(|| NodeError::of(code, syscall))
                });
                let error = refusal(desk.set(document, json!({ "text": after })).await);
                assert_eq!(code_of(&error).as_deref(), Some(code), "{syscall} of {name}: {error}");
                assert_eq!(desk.work.read(name), before, "{syscall} of {name}");
                assert_eq!(desk.files(), [CONFIG, SIDECAR], "{syscall} of {name}");
                assert!(desk.heard.borrow().is_empty());
                drop(guard);

                // Nothing of the failure is in the way of the next write.
                assert!(desk.set(document, json!({ "text": after })).await.unwrap().written);
                assert_ne!(desk.work.read(name), before);
                assert_eq!(*desk.heard.borrow(), [document]);
            }
        }
    });
}

/// As in the TypeScript's `finally`, what goes wrong last is what is told.
#[test]
fn a_half_written_file_that_cannot_be_removed_is_what_the_writer_is_told_of() {
    local(async {
        let desk = Desk::new(&[(CONFIG, TEXT)]);
        let half = format!("{}.{}.tmp", desk.at(CONFIG), std::process::id());
        let guard = faults::on({
            let half = half.clone();
            move |call| match call.syscall {
                _ if Path::new(call.path) != Path::new(&half) => None,
                "rename" => Some(NodeError::of("EPERM", "rename")),
                "unlink" => Some(NodeError::of("EBUSY", "unlink")),
                _ => None,
            }
        });
        let error = refusal(
            desk.set(ConfigDocument::Config, json!({ "text": "version: 1\n" }))
                .await,
        );
        assert_eq!(code_of(&error).as_deref(), Some("EBUSY"));
        assert_eq!(desk.work.read(CONFIG), TEXT);
        assert!(Path::new(&half).exists());
        drop(guard);

        // The next write is made over it.
        desk.set(ConfigDocument::Config, json!({ "text": "version: 1\n" }))
            .await
            .unwrap();
        assert_eq!(desk.work.read(CONFIG), "version: 1\n");
        assert_eq!(desk.files(), [CONFIG]);
    });
}

/// The document is written and announced, and only the answer is refused.
#[test]
fn a_disk_that_fails_after_the_rename_does_not_undo_the_write() {
    local(async {
        let desk = Desk::new(&[(CONFIG, TEXT), (SIDECAR, RULES)]);
        let config = desk.at(CONFIG);
        let reads = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let guard = faults::on({
            let reads = reads.clone();
            move |call| {
                (call.syscall == "open"
                    && Path::new(call.path) == Path::new(&config)
                    && reads.load(std::sync::atomic::Ordering::SeqCst))
                .then(|| NodeError::of("EIO", "open"))
            }
        });
        let _hears = desk
            .model
            .on_change(move |_| reads.store(true, std::sync::atomic::Ordering::SeqCst));
        let changed = json!({ "text": r#"{"version":1,"agents":{}}"# });
        let error = refusal(desk.set(ConfigDocument::Permissions, changed).await);
        assert_eq!(code_of(&error).as_deref(), Some("EIO"));
        drop(guard);
        assert_eq!(*desk.heard.borrow(), [ConfigDocument::Permissions]);
        assert!(!desk.work.read(SIDECAR).contains("claude"));
        assert_eq!(desk.files(), [CONFIG, SIDECAR]);
    });
}

#[test]
fn of_writers_at_the_same_time_one_is_let_through_and_the_others_are_stale() {
    local(async {
        for (document, name) in [(ConfigDocument::Config, CONFIG), (ConfigDocument::Permissions, SIDECAR)] {
            let desk = Desk::new(&[(CONFIG, TEXT), (SIDECAR, RULES)]);
            let revision = desk.revision(document).await;
            let writes = (0..6).map(|writer| {
                let change = match document {
                    ConfigDocument::Config => {
                        json!({ "patch": [{ "path": "storeDir", "value": format!("at-{writer}") }] })
                    }
                    ConfigDocument::Permissions => json!({ "text": json!({
                        "version": 1,
                        "agents": { (format!("writer-{writer}")): { "rules": [] } },
                    }).to_string() }),
                };
                let (model, params) = (desk.model.clone(), params(document, &revision, change));
                tokio::task::spawn_local(async move { model.set(params, None, None).await })
            });
            let mut written = Vec::new();
            for (writer, write) in writes.collect::<Vec<_>>().into_iter().enumerate() {
                match write.await.unwrap() {
                    Ok(done) => written.push((writer, done.document.revision)),
                    Err(error) => {
                        let told = failure(&error);
                        assert_eq!(told["code"], "CONFIG_STALE", "{told}");
                        assert_eq!(told["details"]["expectedRevision"], json!(revision));
                        assert_ne!(told["details"]["actualRevision"], json!(revision));
                    }
                }
            }
            let [(writer, revision)] = written.as_slice() else {
                panic!("{written:?} were let through");
            };
            assert_eq!(*revision, desk.revision(document).await);
            let text = desk.work.read(name);
            match document {
                // One whole text, not two half ones, with the comment that the patch went round.
                ConfigDocument::Config => {
                    assert_eq!(text, TEXT.replace(".orrery #", &format!("at-{writer} #")));
                }
                ConfigDocument::Permissions => assert!(text.contains(&format!("writer-{writer}"))),
            }
            assert_eq!(desk.files(), [CONFIG, SIDECAR]);
            assert_eq!(*desk.heard.borrow(), [document]);
        }
    });
}

/// A run's "always", as the engine records it.
async fn grant(file: String) -> usize {
    let recorded = record_always_decision(RecordAlwaysOptions {
        file,
        agent_id: "codex".to_owned(),
        request: PolicyCall {
            title: "Edit lib/a.ts".to_owned(),
            kind: "edit".to_owned(),
            locations: vec!["/work/lib/a.ts".to_owned()],
            ..PolicyCall::default()
        },
        decision: AlwaysDecision::Allow,
        workspace_cwd: Some("/work".to_owned()),
        expires_at: None,
        rules: None,
        now: None,
        lock: SidecarLock::default(),
    });
    recorded.await.unwrap().added.len()
}

/// The operator's save that a grant meets, made against no file.
fn operators() -> ConfigSetParams {
    let rule = json!({ "match": { "kind": "read", "pathPrefix": "docs" }, "decision": "allow" });
    let text = json!({ "version": 1, "agents": { "claude": { "rules": [rule] } } });
    params(ConfigDocument::Permissions, "", json!({ "text": text.to_string() }))
}

async fn agents_of(file: &str) -> Vec<String> {
    let doc = read_permission_policy_file(file).await.unwrap();
    let mut agents: Vec<String> = doc.agents.keys().cloned().collect();
    agents.sort_unstable();
    agents
}

#[test]
fn a_save_and_a_grant_at_the_same_time_never_lose_the_grant() {
    local(async {
        for round in 0..24 {
            let desk = Desk::new(&[]);
            let file = desk.at(SIDECAR);
            let granted = tokio::task::spawn_local({
                let file = file.clone();
                async move {
                    tokio::time::sleep(Duration::from_micros(round % 8 * 250)).await;
                    grant(file).await
                }
            });
            let saved = desk.model.set(operators(), None, None).await;
            assert_eq!(granted.await.unwrap(), 1);
            match saved {
                Ok(_) => assert_eq!(agents_of(&file).await, ["claude", "codex"]),
                Err(error) => {
                    assert_eq!(code_of(&error).as_deref(), Some("CONFIG_STALE"), "{error}");
                    assert_eq!(agents_of(&file).await, ["codex"]);
                }
            }
        }
    });
}

/// The two orders that the race above ends in, one after the other.
#[test]
fn a_grant_goes_onto_a_save_that_has_the_lock_and_refuses_one_that_has_not() {
    local(async {
        for (before_the_lock, agents) in [(true, vec!["codex"]), (false, vec!["claude", "codex"])] {
            let desk = Desk::new(&[]);
            let file = desk.at(SIDECAR);
            let asked = Rc::new(Cell::new(0));
            let grants = Rc::new(RefCell::new(None));
            let check: Check = Rc::new({
                let (asked, grants, file) = (asked.clone(), grants.clone(), file.clone());
                move || {
                    asked.set(asked.get() + 1);
                    let (file, asked, grants) = (file.clone(), asked.get(), grants.clone());
                    Box::pin(async move {
                        // The second is made after the read and before the lock, the fourth before the rename.
                        match (before_the_lock, asked) {
                            (true, 2) => assert_eq!(grant(file).await, 1),
                            (false, 4) => {
                                let waits = tokio::task::spawn_local(grant(file));
                                tokio::time::sleep(Duration::from_millis(20)).await;
                                assert!(!waits.is_finished());
                                *grants.borrow_mut() = Some(waits);
                            }
                            _ => {}
                        }
                        Ok(())
                    })
                }
            });
            let saved = desk.model.set(operators(), Some(check), None).await;
            assert_eq!(saved.is_err(), before_the_lock);
            let waits = grants.borrow_mut().take();
            if let Some(waits) = waits {
                assert_eq!(waits.await.unwrap(), 1);
            }
            assert_eq!(agents_of(&file).await, agents);
        }
    });
}

#[test]
fn a_writer_waits_for_the_lock_that_every_writer_of_the_file_takes() {
    local(async {
        let desk = Desk::new(&[(CONFIG, TEXT)]);
        let (let_go, held) = oneshot::channel::<()>();
        let (taken, has_it) = oneshot::channel::<()>();
        let lock = format!("{}.lock", desk.at(CONFIG));
        let other = tokio::task::spawn_local(async move {
            with_file_lock(lock, &CONFIG_FILE_LOCK, async |_| {
                taken.send(()).unwrap();
                held.await.unwrap();
                Ok(())
            })
            .await
        });
        has_it.await.unwrap();

        let done = Rc::new(Cell::new(false));
        let params = params(
            ConfigDocument::Config,
            &desk.revision(ConfigDocument::Config).await,
            json!({ "text": "version: 1\n" }),
        );
        let write = tokio::task::spawn_local({
            let (model, done) = (desk.model.clone(), done.clone());
            async move {
                let written = model.set(params, None, None).await;
                done.set(true);
                written
            }
        });
        settle().await;
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert!(!done.get());
        assert_eq!(desk.work.read(CONFIG), TEXT);

        // Neither a preview nor a read waits for a writer, and the other document has a lock of its own.
        let preview = json!({ "text": "version: 1\n", "validateOnly": true });
        assert!(!desk.set(ConfigDocument::Config, preview).await.unwrap().written);
        assert!(desk.model.get(None, false).await.unwrap().config.exists);
        assert!(
            desk.set(ConfigDocument::Permissions, json!({ "text": RULES }))
                .await
                .unwrap()
                .written
        );
        assert!(!done.get());

        let_go.send(()).unwrap();
        other.await.unwrap().unwrap();
        assert!(write.await.unwrap().unwrap().written);
        assert_eq!(desk.work.read(CONFIG), "version: 1\n");
    });
}

/// In JavaScript a call that has begun runs to its end, whoever still waits for it. Here a request whose client
/// has gone is dropped, and a write that is dropped half way would leave its lock.
#[test]
fn a_write_is_finished_when_its_caller_is_gone() {
    local(async {
        for (document, name) in [(ConfigDocument::Config, CONFIG), (ConfigDocument::Permissions, SIDECAR)] {
            let desk = Desk::new(&[(CONFIG, TEXT), (SIDECAR, RULES)]);
            let (at_the_rename, reached) = oneshot::channel::<()>();
            let (go_on, waits) = oneshot::channel::<()>();
            let (at_the_rename, waits) = (Cell::new(Some(at_the_rename)), Cell::new(Some(waits)));
            let half = desk.work.join(&format!("{name}.{}.tmp", std::process::id()));
            // The check that is made when the new text is beside the old one.
            let check: Check = Rc::new(move || {
                let waits = half.exists().then(|| (at_the_rename.take(), waits.take()));
                Box::pin(async move {
                    if let Some((Some(at_the_rename), Some(waits))) = waits {
                        at_the_rename.send(()).unwrap();
                        waits.await.unwrap();
                    }
                    Ok(())
                })
            });
            let params = params(
                document,
                &desk.revision(document).await,
                json!({ "text": if document == ConfigDocument::Config { "version: 1\n" } else { "{}" } }),
            );
            let caller = tokio::task::spawn_local({
                let model = desk.model.clone();
                async move { model.set(params, Some(check), None).await }
            });
            reached.await.unwrap();
            caller.abort();
            assert!(caller.await.unwrap_err().is_cancelled());
            assert!(desk.heard.borrow().is_empty());

            go_on.send(()).unwrap();
            let heard = desk.heard.clone();
            orrery_testkit::until(move || !heard.borrow().is_empty()).await;
            assert!(!desk.work.read(name).contains("claude"));
            assert_eq!(desk.files(), [CONFIG, SIDECAR]);
        }
    });
}

/// JavaScript makes an object that holds itself. The TypeScript saves such a text where its schema does not look,
/// and then has no answer to send: `JSON.stringify` fails for it, now and at every later `config.get`.
#[test]
fn a_text_with_a_collection_inside_itself_is_no_configuration() {
    local(async {
        const CIRCLE: &str = "agents: []\nextra: &x\n  again: *x\n";
        const TOLD: &str = "Converting circular structure to JSON";
        let desk = Desk::new(&[(CONFIG, CIRCLE)]);
        let read = desk.model.get(None, false).await.unwrap();
        assert_eq!((read.config.text.as_str(), read.config.parsed), (CIRCLE, None));

        let preview = json!({ "text": format!("{CIRCLE}# more\n"), "validateOnly": true });
        let errors = desk
            .set(ConfigDocument::Config, preview)
            .await
            .unwrap()
            .validation
            .unwrap()
            .errors;
        assert_eq!(
            (errors.len(), errors[0].path.as_str(), errors[0].message.as_str()),
            (1, "", TOLD)
        );

        let error = refusal(
            desk.set(ConfigDocument::Config, json!({ "text": format!("{CIRCLE}# more\n") }))
                .await,
        );
        assert!(error.is(ErrorCode::ConfigInvalid));
        assert_eq!(error.message(), format!("{}: {TOLD}", desk.at(CONFIG)));
        assert_eq!(desk.work.read(CONFIG), CIRCLE);

        // And it can be repaired.
        assert!(
            desk.set(ConfigDocument::Config, json!({ "text": TEXT }))
                .await
                .unwrap()
                .written
        );
    });
}

const HOOKS: &str = "version: 3\nhooks: {}\n";

/// Hooks are experimental: a saved file must start a daemon on its own (#1950).
#[test]
fn a_file_with_hooks_opts_in_itself_whatever_this_daemon_started_with() {
    local(async {
        let _started_with = only_features(&["hooks"]);
        let desk = Desk::new(&[]);
        let error = refusal(desk.set(ConfigDocument::Config, json!({ "text": HOOKS })).await);
        assert!(error.is(ErrorCode::ConfigInvalid));
        assert!(
            error.message().contains("hooks are experimental and off here"),
            "{error}"
        );
        assert_eq!(desk.files(), [""; 0]);

        let opted_in = json!({ "text": format!("experimental: {{ hooks: true }}\n{HOOKS}") });
        assert!(desk.set(ConfigDocument::Config, opted_in).await.unwrap().written);
    });
}

/// The environment belongs to the whole process, so the write is made in one of its own.
#[test]
fn a_file_with_hooks_is_taken_when_the_environment_opts_in() {
    const NAMES: &str = "ORRERY_EXPERIMENTAL";
    if std::env::var(NAMES).as_deref() == Ok("hooks") {
        let written = local(async {
            let desk = Desk::new(&[]);
            desk.set(ConfigDocument::Config, json!({ "text": HOOKS }))
                .await
                .map(|done| done.written)
        });
        assert!(written.unwrap());
        return;
    }
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "config_model_writes::a_file_with_hooks_is_taken_when_the_environment_opts_in",
        ])
        .env(NAMES, "hooks")
        .status();
    assert!(status.unwrap().success());
}

/// Deeper than this the TypeScript says the same, at a depth of its own that goes by the size of its stack. Here
/// the process would end, for a preview as for a write.
#[test]
fn a_patch_that_goes_too_deep_is_refused_and_does_not_end_the_process() {
    // As the daemon's own thread: what is left of a limit in depth is a stack that holds it.
    let daemon = std::thread::Builder::new().stack_size(16 << 20);
    let test = daemon.spawn(|| {
        local(async {
            let nested = |depth: usize| {
                let text = format!("{}1{}", r#"{"a":"#.repeat(depth), "}".repeat(depth));
                orrery_js::json::parse(&text).unwrap()
            };
            for (files, document, deepest) in [
                (vec![], ConfigDocument::Config, 800),
                (vec![(CONFIG, TEXT)], ConfigDocument::Config, 800),
                (vec![(SIDECAR, RULES)], ConfigDocument::Permissions, 1000),
            ] {
                let desk = Desk::new(&files);
                let patch = async |entry: Json| {
                    let preview = json!({ "patch": [entry], "validateOnly": true });
                    desk.set(document, preview)
                        .await
                        .map(|done| done.validation.unwrap().errors)
                };
                for (path, value) in [
                    ("a.".repeat(deepest), json!(1)),
                    ("a[0]".repeat(deepest / 2), json!(1)),
                    ("a".to_owned(), nested(deepest - 1)),
                    ("a.".repeat(deepest - 100), nested(100)),
                ] {
                    assert_eq!(patch(json!({ "path": path, "value": value })).await.unwrap(), []);
                }
                for (path, value) in [
                    ("a.".repeat(deepest + 1), json!(1)),
                    ("a.".repeat(1_000_000), json!(1)),
                    ("a[0]".repeat(1_000_000), json!([])),
                    ("a".to_owned(), nested(deepest)),
                    ("a.".repeat(deepest - 99), nested(100)),
                ] {
                    let error = refusal(patch(json!({ "path": path, "value": value })).await);
                    assert_eq!(error.message(), "Maximum call stack size exceeded");
                }
            }
        });
    });
    test.unwrap().join().unwrap();
}
