//! Saved plain-language rules (#701, item 3b): the app's save method writes a judged rule to the sidecar, which
//! becomes version 4; the loader carries it in `policy.judged` after every hand-written rule; and the judged lane can
//! allow one call by it, exactly as by a configured one.
//!
//! Ported from packages/agents/test/saved-judged-rules-701.test.ts.

use std::cell::Cell;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError};
use orrery_contracts::acp::RequestPermissionRequest;
use orrery_contracts::agents::ProtectedPaths;
use orrery_guards::judged_lane::{JudgedLaneOptions, ReloadPolicy, judged_lane};
use orrery_guards::permissions::{
    AlwaysDecision, PermissionEvalContext, PolicyLoad, RecordAlwaysOptions, RecordAlwaysResult, ReplacePolicyOptions,
    SaveJudgedRuleOptions, SaveJudgedRuleOutcome, SaveJudgedRuleResult, SidecarLock, decide_permission,
    read_permission_policy_file, record_always_decision, replace_permission_policy_file, save_judged_rule,
};
use orrery_guards::policy_call::policy_call_from_acp;
use orrery_model::permission::{PermissionBasis, PermissionExplanation, PermissionPolicy};
use orrery_model::{PERMISSION_POLICY_FILE_SCHEMA, PermissionRuleMatch, SidecarPermissionRule};
use orrery_sys::fs::sync;

use crate::common::*;
use crate::judges::*;

type Saved = orrery_base::Result<SaveJudgedRuleResult>;

const NOW: &str = "2026-11-23T12:00:00.000Z";

struct World {
    dir: Dir,
    /// The workspace, every link followed.
    ws: String,
    file: String,
}

fn reads() -> Value {
    json!({ "kind": "read", "scope": "workspace" })
}

fn matching(value: Value) -> PermissionRuleMatch {
    orrery_js::json::from_value(value).expect("a match")
}

fn call(kind: &str, path: &str) -> RequestPermissionRequest {
    acp(json!({
        "sessionId": "s",
        "toolCall": { "toolCallId": "t", "kind": kind, "title": kind, "locations": [{ "path": path }] },
        "options": [
            { "optionId": "once", "name": "Allow once", "kind": "allow_once" },
            { "optionId": "no", "name": "Reject", "kind": "reject_once" },
        ],
    }))
}

fn within_ms(timeout_ms: u64) -> SidecarLock {
    SidecarLock {
        timeout_ms: Some(timeout_ms),
    }
}

#[track_caller]
fn refused<T: std::fmt::Debug>(result: orrery_base::Result<T>, code: ErrorCode) {
    let error = result.expect_err("a refusal");
    assert!(error.is(code), "{error:?}");
}

impl World {
    fn new() -> Self {
        let dir = Dir::new();
        dir.write("src/a.ts", "export {};\n");
        let ws = sync::realpath_native(dir.path()).expect("a real path");
        let file = format!("{ws}/orrery.permissions.json");
        World { dir, ws, file }
    }

    fn ctx(&self) -> PermissionEvalContext {
        PermissionEvalContext {
            workspace_cwd: Some(self.ws.clone()),
            protected_paths: Some(ProtectedPaths {
                read_only: vec![self.file.clone()],
                ..Default::default()
            }),
        }
    }

    /// The save every test starts from.
    fn saving(&self) -> SaveJudgedRuleOptions {
        SaveJudgedRuleOptions {
            file: self.file.clone(),
            agent_id: "a".into(),
            r#match: matching(reads()),
            criterion: "Reading source.".into(),
            expires_at: None,
            authorize: None,
            now: Some(at(NOW)),
            lock: SidecarLock::default(),
        }
    }

    async fn save(&self) -> SaveJudgedRuleResult {
        save_judged_rule(self.saving()).await.expect("saved")
    }

    async fn save_until(&self, expires_at: &str) -> Saved {
        save_judged_rule(SaveJudgedRuleOptions {
            expires_at: Some(expires_at.into()),
            ..self.saving()
        })
        .await
    }

    async fn save_as(&self, criterion: &str, lock: SidecarLock) -> Saved {
        save_judged_rule(SaveJudgedRuleOptions {
            criterion: criterion.into(),
            lock,
            ..self.saving()
        })
        .await
    }

    /// A save that gives the lock this long.
    async fn save_waiting(&self, timeout_ms: u64) -> Saved {
        self.save_as("Reading source.", within_ms(timeout_ms)).await
    }

    fn read_of_a(&self) -> RequestPermissionRequest {
        call("read", &format!("{}/src/a.ts", self.ws))
    }

    /// A person's `reject_always` about the one file.
    async fn deny_always(&self, lock: SidecarLock) -> orrery_base::Result<RecordAlwaysResult> {
        record_always_decision(RecordAlwaysOptions {
            file: self.file.clone(),
            agent_id: "a".into(),
            request: policy_call_from_acp(&self.read_of_a()),
            decision: AlwaysDecision::Deny,
            workspace_cwd: Some(self.ws.clone()),
            expires_at: None,
            rules: None,
            now: None,
            lock,
        })
        .await
    }

    async fn replace(&self, doc: &Value, lock: SidecarLock) -> orrery_base::Result<()> {
        let options = ReplacePolicyOptions {
            lock,
            ..Default::default()
        };
        replace_permission_policy_file(&self.file, doc, options).await.map(drop)
    }

    async fn on_file(&self) -> Vec<SidecarPermissionRule> {
        let doc = read_permission_policy_file(&self.file).await.expect("a sidecar");
        doc.agents["a"].rules.clone()
    }

    fn json(&self) -> Value {
        orrery_js::json::parse(&read(&self.file)).expect("JSON")
    }

    fn written(&self) -> bool {
        Path::new(&self.file).exists()
    }

    async fn policy(&self) -> PermissionPolicy {
        load("a", json!({ "default": "ask", "rules": [] }), &[&self.file]).await
    }

    /// What the judged lane says of the read, reading the sidecar again after the verdict.
    async fn decide(&self, judge: &Rc<FakeJudge>) -> PermissionExplanation {
        let file = self.file.clone();
        let reload: ReloadPolicy = Rc::new(move || {
            let file = file.clone();
            Box::pin(async move {
                let rules = json!({ "default": "ask", "rules": [] });
                try_load("a", rules, &[&file], PolicyLoad::default()).await
            })
        });
        let lane = judged_lane(JudgedLaneOptions {
            judge: judge.judge(),
            command: None,
            reload,
            reads: true,
            local_host: true,
            io: None,
            redact: same(),
        });
        let request = policy_call_from_acp(&self.read_of_a());
        lane.decide(&self.policy().await, &request, Some(&self.ctx()), &signal(), None)
            .await
            .expect("an explanation")
    }

    fn lock(&self) -> String {
        format!("{}.lock", self.file)
    }

    fn in_lock(&self) -> Vec<String> {
        names(&self.lock())
    }
}

fn names(dir: &str) -> Vec<String> {
    std::fs::read_dir(dir)
        .expect("a directory")
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

fn criterion(rule: &SidecarPermissionRule) -> Option<&str> {
    match rule {
        SidecarPermissionRule::SidecarJudgedPermissionRule(rule) => Some(&rule.judge.criterion),
        SidecarPermissionRule::GrantedFor(_) => None,
    }
}

/* ------------------------------- saving a judged rule ------------------------------- */

#[tokio::test]
async fn appends_it_with_provenance_and_makes_the_file_version_4() {
    local(async {
        let world = World::new();
        let saved = world.save().await;
        assert_eq!(
            (saved.agent_id.as_str(), saved.rule_id.as_str(), saved.outcome),
            ("a", "sidecar:0", SaveJudgedRuleOutcome::Added)
        );
        let rule = json!({ "match": reads(), "judge": { "criterion": "Reading source." }, "addedAt": NOW });
        assert_eq!(
            world.json(),
            json!({ "version": 4, "agents": { "a": { "rules": [rule] } } })
        );
        // The reader takes what the writer wrote.
        let doc = read_permission_policy_file(&world.file).await.expect("a sidecar");
        assert_eq!(doc.version, 4);
    })
    .await;
}

#[tokio::test]
async fn goes_after_the_typed_rules_already_there_and_is_named_by_its_place_as_written() {
    local(async {
        let world = World::new();
        world.deny_always(SidecarLock::default()).await.expect("recorded");
        assert_eq!(world.save().await.rule_id, "sidecar:1");
        let rules = world.on_file().await;
        let judged: Vec<_> = rules.iter().map(|rule| criterion(rule).is_some()).collect();
        assert_eq!(judged, [false, true]);
    })
    .await;
}

#[tokio::test]
async fn never_appends_the_same_rule_twice_and_extends_one_that_ends_sooner_in_place() {
    local(async {
        let world = World::new();
        let later = "2026-12-01T00:00:00.000Z";
        let first = world.save_until("2026-11-24T00:00:00.000Z").await.unwrap();
        assert_eq!(first.outcome, SaveJudgedRuleOutcome::Added);
        let shorter = world.save_until("2026-11-23T18:00:00.000Z").await.unwrap();
        assert_eq!(shorter.outcome, SaveJudgedRuleOutcome::AlreadyPresent);
        let extended = world.save_until(later).await.unwrap();
        assert_eq!(
            (extended.outcome, extended.rule_id.as_str()),
            (SaveJudgedRuleOutcome::Extended, "sidecar:0")
        );
        assert_eq!(extended.rule.expires_at.as_deref(), Some(later));
        // A different criterion over the same match is a different rule.
        let other = world.save_as("Reading docs.", SidecarLock::default()).await.unwrap();
        assert_eq!(other.rule_id, "sidecar:1");
        assert_eq!(world.on_file().await.len(), 2);
    })
    .await;
}

#[tokio::test]
async fn refuses_what_the_lane_could_never_use_and_writes_nothing() {
    local(async {
        let world = World::new();
        for (what, wrong) in [
            ("no kind", json!({ "scope": "workspace" })),
            (
                "a kind the lane never opens for",
                json!({ "kind": "edit", "scope": "workspace" }),
            ),
            ("execute", json!({ "kind": "execute" })),
            ("a command", json!({ "kind": "read", "command": "git status" })),
            ("an absolute path", json!({ "kind": "read", "path": "/etc/passwd" })),
            (
                "a path out of the workspace",
                json!({ "kind": "read", "pathPrefix": "src/../../x" }),
            ),
            ("a home path", json!({ "kind": "read", "pathPrefix": "~/.ssh" })),
            ("a drive path", json!({ "kind": "read", "path": "C:secrets" })),
            (
                "a title pattern that does not compile",
                json!({ "kind": "read", "titlePattern": "[" }),
            ),
        ] {
            let saved = save_judged_rule(SaveJudgedRuleOptions {
                r#match: matching(wrong),
                ..world.saving()
            })
            .await;
            let error = saved.expect_err(what);
            assert!(error.is(ErrorCode::ConfigInvalid), "{what}: {error:?}");
            assert!(!world.written(), "{what}");
        }
        refused(
            world.save_as("   ", SidecarLock::default()).await,
            ErrorCode::ConfigInvalid,
        );
        // An expiry that is not after now.
        refused(world.save_until(NOW).await, ErrorCode::ConfigInvalid);
        assert!(!world.written());
    })
    .await;
}

#[tokio::test]
async fn checks_authority_under_the_lock_and_writes_nothing_when_it_fails() {
    local(async {
        let world = World::new();
        let calls = Rc::new(Cell::new(0));
        let counted = calls.clone();
        let saved = save_judged_rule(SaveJudgedRuleOptions {
            authorize: Some(Rc::new(move || {
                counted.set(counted.get() + 1);
                Box::pin(async { Err(OrreryError::plain("revoked")) })
            })),
            ..world.saving()
        })
        .await;
        assert_eq!(saved.expect_err("a refusal").message(), "revoked");
        assert_eq!(calls.get(), 1);
        assert!(!world.written());
    })
    .await;
}

#[tokio::test]
async fn refuses_to_write_over_a_sidecar_this_build_cannot_read() {
    local(async {
        let world = World::new();
        let bytes = "{\"version\":2,\"agents\":{},\"scopedRules\":{\"version\":1,\"records\":[]}}\n";
        std::fs::write(&world.file, bytes).unwrap();
        refused(save_judged_rule(world.saving()).await, ErrorCode::ConfigInvalid);
        assert_eq!(read(&world.file), bytes);
    })
    .await;
}

/* -------------------------------- sidecar ownership -------------------------------- */

#[tokio::test]
async fn never_takes_over_a_lock_by_age_from_a_writer_of_this_release_or_a_legacy_lock_file() {
    local(async {
        let world = World::new();
        world.save().await;
        let before = read(&world.file);
        let lock = world.lock();
        let soon = within_ms(40);
        for legacy in [false, true] {
            if legacy {
                std::fs::write(&lock, r#"{"pid":1,"at":"2020-01-01T00:00:00.000Z"}"#).unwrap();
            } else {
                std::fs::create_dir(&lock).unwrap();
            }
            sync::utimes(&lock, 0.0, 0.0).unwrap();
            refused(world.save_as("Reading docs.", soon).await, ErrorCode::StoreLockTimeout);
            let empty = json!({ "version": 1, "agents": {} });
            refused(world.replace(&empty, soon).await, ErrorCode::StoreLockTimeout);
            refused(world.deny_always(soon).await, ErrorCode::StoreLockTimeout);
            assert_eq!(read(&world.file), before);
            if legacy {
                std::fs::remove_file(&lock).unwrap();
            } else {
                std::fs::remove_dir(&lock).unwrap();
            }
        }
    })
    .await;
}

#[tokio::test]
async fn commits_nothing_once_its_ownership_is_gone_and_leaves_the_successors_lock_and_edit() {
    local(async {
        let world = World::new();
        world.save().await;
        let meanwhile = read(&world.file).replace("Reading source.", "Edited meanwhile.");
        let (lock, file) = (world.lock(), world.file.clone());
        let called = Cell::new(false);
        // Unsupported interference standing in for a lost lock: the guarantee is that no
        // supported writer takes one over; this checks the final ownership check as well.
        let saved = save_judged_rule(SaveJudgedRuleOptions {
            criterion: "Reading docs.".into(),
            authorize: Some(Rc::new(move || {
                if !called.replace(true) {
                    std::fs::rename(&lock, format!("{lock}.retired")).unwrap();
                    std::fs::create_dir(&lock).unwrap();
                    std::fs::write(&file, &meanwhile).unwrap();
                }
                Box::pin(async { Ok(()) })
            })),
            ..world.saving()
        })
        .await;
        refused(saved, ErrorCode::StoreLockTimeout);
        assert!(Path::new(&world.lock()).is_dir());
        let now = read(&world.file);
        assert!(now.contains("Edited meanwhile.") && !now.contains("Reading docs."));
    })
    .await;
}

/* ------------------- a lock left by a sidecar writer that is gone ------------------- */

/// Another process that holds the lock until it is told to go on, killed with the test.
struct Writer {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl Writer {
    /// One that has taken the lock.
    fn holding(world: &World) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sidecar-writer-test-program"))
            .arg(&world.file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("a writer");
        let mut writer = Writer {
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        };
        assert_eq!(writer.says(), "locked");
        writer
    }

    fn says(&mut self) -> String {
        let mut line = String::new();
        self.stdout.read_line(&mut line).expect("a line");
        line.trim_end().to_owned()
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test]
async fn a_lock_is_kept_while_its_process_is_running_however_long_it_waits() {
    local(async {
        let world = World::new();
        let mut writer = Writer::holding(&world);
        sync::utimes(world.lock(), 0.0, 0.0).unwrap();
        refused(world.save_waiting(100).await, ErrorCode::StoreLockTimeout);
        writer.stdin.write_all(b"continue\n").unwrap();
        assert_eq!(writer.says(), "saved");
        assert_eq!(criterion(&world.on_file().await[0]), Some("Written by the child."));
    })
    .await;
}

/// Above the default pid range, so no process has it.
const DEAD: u32 = (1 << 22) + 12345;
const NONCE: &str = "0f0f0f0f-0000-4000-8000-000000000000";
const OTHER_NONCE: &str = "1f0f0f0f-0000-4000-8000-000000000000";

fn token_name(pid: u32, nonce: &str) -> String {
    format!("owner.{pid}.{nonce}.json")
}

/// This process's liveness domain, computed as the lock does; null where there is none.
fn domain() -> Value {
    if !cfg!(target_os = "linux") {
        return Value::Null;
    }
    let boot = read("/proc/sys/kernel/random/boot_id");
    let pid = std::fs::read_link("/proc/self/ns/pid").expect("a pid namespace");
    json!(format!("linux:{}:{}", boot.trim(), pid.display()))
}

fn token() -> Value {
    json!({ "version": 1, "kind": "sidecar", "pid": DEAD, "domain": domain(), "nonce": NONCE })
}

fn token_with(key: &str, value: Value) -> String {
    let mut token = token();
    token[key] = value;
    token.to_string()
}

impl World {
    /// A lock directory holding this one file, both private to this user.
    fn leave(&self, name: &str, text: &str) {
        sync::mkdir_mode(self.lock(), 0o700).unwrap();
        let path = format!("{}/{name}", self.lock());
        std::fs::write(&path, text).unwrap();
        sync::chmod(&path, 0o600).unwrap();
    }

    fn unlock(&self) {
        std::fs::remove_dir_all(self.lock()).unwrap();
    }
}

#[tokio::test]
async fn is_never_removed_for_another_owner_another_domain_or_a_token_it_cannot_fully_read() {
    local(async {
        let world = World::new();
        let valid = token().to_string();
        let name = token_name(DEAD, NONCE);
        for (entry, text) in [
            // A typed or budget owner: no kind.
            (&name, json!({ "version": 1, "pid": DEAD, "nonce": NONCE }).to_string()),
            (&name, token_with("domain", json!("linux:another-boot:pid:[1]"))),
            // No liveness domain was known.
            (&name, token_with("domain", Value::Null)),
            // The name and the token disagree.
            (&token_name(DEAD + 1, NONCE), valid.clone()),
            (&token_name(DEAD, "not-a-uuid"), valid.clone()),
            (&token_name(DEAD, OTHER_NONCE), valid.clone()),
            (&name, token_with("nonce", json!("n"))),
            (&name, token_with("version", json!(2))),
            (&name, token_with("extra", json!(true))),
            (&name, token_with("pid", json!(DEAD.to_string()))),
            (&name, "{not json".into()),
            (&name, "[]".into()),
        ] {
            world.leave(entry, &text);
            let error = world.save_waiting(60).await.expect_err(&text);
            assert!(error.is(ErrorCode::StoreLockTimeout), "{entry} {text}: {error:?}");
            assert_eq!(world.in_lock(), [entry.as_str()]);
            world.unlock();
        }
        // Nor an empty directory (a crash between taking the lock and writing its token), nor two tokens.
        std::fs::create_dir(world.lock()).unwrap();
        refused(world.save_waiting(60).await, ErrorCode::StoreLockTimeout);
        assert!(world.in_lock().is_empty());
        for nonce in [NONCE, OTHER_NONCE] {
            std::fs::write(format!("{}/{}", world.lock(), token_name(DEAD, nonce)), &valid).unwrap();
        }
        refused(world.save_waiting(60).await, ErrorCode::StoreLockTimeout);
        assert_eq!(world.in_lock().len(), 2);
    })
    .await;
}

/// Only Linux can say that a process is gone, so only there is a lock ever removed.
#[cfg(target_os = "linux")]
mod recovery {
    use super::*;

    #[tokio::test]
    async fn is_removed_without_a_person_once_its_process_is_dead_and_the_next_save_goes_through() {
        local(async {
            let world = World::new();
            let mut writer = Writer::holding(&world);
            writer.child.kill().unwrap();
            writer.child.wait().unwrap();
            let now = orrery_js::date::now() as f64 / 1000.0;
            sync::utimes(world.lock(), now, now).unwrap();
            assert_eq!(
                world.save_waiting(2_000).await.unwrap().outcome,
                SaveJudgedRuleOutcome::Added
            );
            assert!(!Path::new(&world.lock()).exists());
            assert_eq!(world.on_file().await.len(), 1);
        })
        .await;
    }

    #[tokio::test]
    async fn is_removed_for_a_well_formed_token_of_this_liveness_domain() {
        local(async {
            let world = World::new();
            world.leave(&token_name(DEAD, NONCE), &token().to_string());
            assert_eq!(
                world.save_waiting(2_000).await.unwrap().outcome,
                SaveJudgedRuleOutcome::Added
            );
        })
        .await;
    }

    #[tokio::test]
    async fn is_recovered_once_while_ordinary_writers_contend_for_it_and_every_one_of_them_commits() {
        local(async {
            let world = World::new();
            world.leave(&token_name(DEAD, NONCE), &token().to_string());
            let criteria: Vec<_> = (0..6).map(|part| format!("Reading part {part}.")).collect();
            let saves = criteria.iter().map(|one| world.save_as(one, within_ms(5_000)));
            for saved in futures_util::future::join_all(saves).await {
                assert_eq!(saved.unwrap().outcome, SaveJudgedRuleOutcome::Added);
            }
            let rules = world.on_file().await;
            let mut kept: Vec<_> = rules.iter().filter_map(criterion).collect();
            kept.sort_unstable();
            assert_eq!(kept, criteria);
            assert_eq!(rules.len(), criteria.len());
            assert!(!Path::new(&world.lock()).exists());
        })
        .await;
    }

    #[tokio::test]
    async fn is_left_for_a_person_outside_a_private_workspace_a_shared_directory_lock_or_token() {
        local(async {
            let world = World::new();
            let name = token_name(DEAD, NONCE);
            for (path, mode) in [
                (world.ws.clone(), 0o775),
                (world.lock(), 0o770),
                (format!("{}/{name}", world.lock()), 0o660),
            ] {
                world.leave(&name, &token().to_string());
                sync::chmod(&path, mode).unwrap();
                refused(world.save_waiting(60).await, ErrorCode::StoreLockTimeout);
                assert_eq!(world.in_lock(), [name.as_str()], "{path}");
                sync::chmod(&world.ws, 0o700).unwrap();
                world.unlock();
            }
            // Nothing else kept it: the same lock, private again, is removed.
            world.leave(&name, &token().to_string());
            world.save_waiting(2_000).await.expect("saved");
        })
        .await;
    }

    #[tokio::test]
    async fn is_never_removed_through_a_link_for_the_lock_or_its_token() {
        local(async {
            let world = World::new();
            let name = token_name(DEAD, NONCE);
            // The lock is a symbolic link to a directory holding a dead, well-formed token.
            let kept = world.dir.write(&format!("elsewhere/{name}"), token().to_string());
            let elsewhere = world.dir.at("elsewhere");
            for (path, mode) in [(&elsewhere, 0o700), (&kept, 0o600)] {
                sync::chmod(path, mode).unwrap();
            }
            std::os::unix::fs::symlink(&elsewhere, world.lock()).unwrap();
            refused(world.save_waiting(60).await, ErrorCode::StoreLockTimeout);
            assert_eq!(names(&elsewhere), [name.as_str()]);
            assert!(Path::new(&world.lock()).is_symlink());
            std::fs::remove_file(world.lock()).unwrap();
            // The token is a second link to a file that lives elsewhere too.
            sync::mkdir_mode(world.lock(), 0o700).unwrap();
            std::fs::hard_link(&kept, format!("{}/{name}", world.lock())).unwrap();
            refused(world.save_waiting(60).await, ErrorCode::StoreLockTimeout);
            assert_eq!(world.in_lock(), [name.as_str()]);
        })
        .await;
    }
}

/* ------------------------------- the version-4 sidecar ------------------------------- */

fn version_4(rule: Value) -> Value {
    json!({ "version": 4, "agents": { "a": { "rules": [rule] } } })
}

fn parses(doc: &Value) -> bool {
    PERMISSION_POLICY_FILE_SCHEMA.read::<Value>(doc).is_ok()
}

#[tokio::test]
async fn refuses_an_invalid_saved_rule_wherever_it_comes_from_the_reader_and_a_whole_file_replace() {
    local(async {
        let world = World::new();
        for wrong in [
            json!({ "kind": "read", "path": "/etc/passwd" }),
            json!({ "kind": "read", "pathPrefix": "../x" }),
            json!({ "kind": "read", "titlePattern": "(" }),
            json!({ "kind": "read", "titlePattern": "a".repeat(257) }),
        ] {
            let doc = version_4(json!({ "match": wrong, "judge": { "criterion": "x" } }));
            assert!(!parses(&doc), "{doc}");
            std::fs::write(&world.file, doc.to_string()).unwrap();
            refused(read_permission_policy_file(&world.file).await, ErrorCode::ConfigInvalid);
            refused(
                world.replace(&doc, SidecarLock::default()).await,
                ErrorCode::ConfigInvalid,
            );
        }
    })
    .await;
}

#[test]
fn fails_closed_on_a_title_pattern_that_does_not_compile_no_allow_and_a_deny_still_denies() {
    let world = World::new();
    let request = policy_call_from_acp(&world.read_of_a());
    let decides = |decision: &str| {
        let rule = json!({ "match": { "kind": "read", "titlePattern": "(" }, "decision": decision });
        decide_permission(&policy(Ask, json!([rule])), &request, Some(&world.ctx()))
    };
    assert_eq!(decides("allow"), Ask);
    assert_eq!(decides("deny"), Deny);
}

#[test]
fn refuses_a_judged_row_in_a_version_1_or_3_file_rather_than_read_it() {
    let mut doc = version_4(json!({ "match": reads(), "judge": { "criterion": "Reading source." } }));
    assert!(parses(&doc));
    for version in [1, 3] {
        doc["version"] = json!(version);
        assert!(!parses(&doc), "{version}");
    }
}

#[test]
fn refuses_a_row_with_both_a_decision_and_a_judge_or_a_saved_judged_rule_with_no_kind() {
    let row = |rule: Value| parses(&version_4(rule));
    let judge = json!({ "criterion": "x" });
    assert!(!row(json!({ "match": reads(), "judge": judge, "decision": "allow" })));
    assert!(!row(json!({ "match": { "scope": "workspace" }, "judge": judge })));
    assert!(row(json!({ "match": reads(), "decision": "allow" })));
}

#[tokio::test]
async fn keeps_a_saved_rule_through_an_always_answer_and_stays_version_4() {
    local(async {
        let world = World::new();
        world.save().await;
        world.deny_always(SidecarLock::default()).await.expect("recorded");
        assert_eq!(world.json()["version"], json!(4));
        let rules = world.on_file().await;
        assert_eq!(rules.len(), 2);
        assert_eq!(criterion(&rules[0]), Some("Reading source."));
    })
    .await;
}

#[tokio::test]
async fn is_replaced_by_a_config_edit_and_removing_the_last_judged_rule_moves_it_back_to_version_1() {
    local(async {
        let world = World::new();
        world.save().await;
        let doc = read_permission_policy_file(&world.file).await.expect("a sidecar");
        let doc = orrery_js::json::to_value(&doc);
        world.replace(&doc, SidecarLock::default()).await.expect("replaced");
        assert_eq!(world.json()["version"], json!(4));
        let none = json!({ "version": 4, "agents": { "a": { "rules": [] } } });
        world.replace(&none, SidecarLock::default()).await.expect("replaced");
        assert_eq!(world.json()["version"], json!(1));
    })
    .await;
}

/* ----------------------------- loading saved judged rules ----------------------------- */

#[tokio::test]
async fn carries_them_in_policy_judged_after_the_configured_ones_and_leaves_the_typed_rules_alone() {
    local(async {
        let world = World::new();
        world.save().await;
        let typed_only = load("a", json!({ "default": "ask", "rules": [] }), &[]).await;
        let searching = json!({
            "match": { "kind": "search", "scope": "workspace" },
            "judge": { "criterion": "Searching." },
        });
        let policy = load("a", json!({ "default": "ask", "rules": [searching] }), &[&world.file]).await;
        let judged: Vec<_> = policy
            .judged
            .iter()
            .map(|rule| (rule.rule_id.as_str(), rule.criterion.as_str()))
            .collect();
        assert_eq!(judged, [("config:0", "Searching."), ("sidecar:0", "Reading source.")]);
        assert_eq!(policy.rules, typed_only.rules);
        assert_eq!(policy.default, Ask);
    })
    .await;
}

#[tokio::test]
async fn skips_one_whose_lifetime_has_ended() {
    local(async {
        let world = World::new();
        world.save_until("2026-11-23T13:00:00.000Z").await.expect("saved");
        let clock = Hand::default();
        let judged_at = async |iso: &str| {
            clock.0.set(at(iso));
            let load = PolicyLoad {
                clock: Some(&clock),
                ..Default::default()
            };
            let rules = json!({ "default": "ask", "rules": [] });
            let policy = try_load("a", rules, &[&world.file], load).await.expect("a policy");
            policy.judged.into_iter().map(|rule| rule.rule_id).collect::<Vec<_>>()
        };
        assert_eq!(judged_at("2026-11-23T12:30:00Z").await, ["sidecar:0"]);
        assert!(judged_at("2026-11-23T13:00:00Z").await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn drops_every_judged_rule_when_a_sidecar_cannot_be_read() {
    local(async {
        let world = World::new();
        world.save().await;
        let broken = world.dir.write("broken.json", "{");
        let configured = json!({
            "default": "ask",
            "rules": [{ "match": reads(), "judge": { "criterion": "Reading source." } }],
        });
        let load = PolicyLoad {
            on_unreadable: Some(&|_, _| {}),
            ..Default::default()
        };
        let policy = try_load("a", configured, &[&world.file, &broken], load)
            .await
            .expect("a policy");
        assert!(policy.judged.is_empty());
        assert!(policy.commands_restricted);
    })
    .await;
}

#[tokio::test]
async fn lets_the_judged_lane_allow_one_read_by_a_saved_rule_and_names_it() {
    local(async {
        let world = World::new();
        world.save().await;
        let judge = FakeJudge::covering();
        let answer = world.decide(&judge).await;
        assert_eq!((answer.decision, answer.basis), (Allow, PermissionBasis::Judged));
        assert_eq!(answer.judged.unwrap().rule_id.as_deref(), Some("sidecar:0"));
        let asked = judge.asked.borrow();
        let criteria: Vec<_> = asked[0].rules.iter().map(|rule| rule.criterion.as_str()).collect();
        assert_eq!(criteria, ["Reading source."]);
    })
    .await;
}

#[tokio::test]
async fn closes_the_lane_for_a_saved_rule_when_a_typed_restriction_matches_wherever_it_is() {
    local(async {
        let world = World::new();
        world.save().await;
        world.deny_always(SidecarLock::default()).await.expect("recorded");
        let judge = FakeJudge::covering();
        assert_eq!(world.decide(&judge).await.decision, Deny);
        assert_eq!(judge.calls(), 0);
    })
    .await;
}

#[tokio::test]
async fn refuses_a_file_that_is_no_json_with_empty_details() {
    local(async {
        let world = World::new();
        sync::write_file(&world.file, "{ broken").unwrap();
        let refused = read_permission_policy_file(&world.file).await.unwrap_err();
        assert_eq!(refused.code(), &ErrorCode::ConfigInvalid);
        assert!(refused.details().expect("details").is_empty());
    })
    .await;
}
