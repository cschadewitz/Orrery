//! From packages/agents/test/owned-fs-703.test.ts: Orrery's own file executor is held to the policy
//! (#703).
//!
//! An agent that is given `fs/*` asks Orrery to read and write its files. Each request is decided by the
//! policy just before the I/O: a deny refuses, an ask needs a one-time allow, and that allow is good once.
//! The authorization is recorded before the I/O, and the I/O goes to the very file that was authorized.
//!
//! The cases that need no agent are in `orrery-guards` (`tests/owned_fs_gate.rs`) and `orrery-hosts`
//! (`tests/it/local_host.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{OrreryError, SpawnError, node_path};
use orrery_contracts::agents::model::PermissionRuleLayer;
use orrery_contracts::agents::{
    FsAccess, FsIoMode, FsOutcomeRecorder, OwnedFsFailedWithoutEffect, PermissionRuleRecord,
};
use orrery_guards::permissions::permission_policy_path;
use orrery_model::permission::PermissionBasis;
use orrery_testkit::{TempWorkspace, local};
use serde_json::{Value, json};

use setup::{
    Files, Probe, Record, Records, SOURCE, absent, ask, at, for_someone_else, link, read, refused, remote, root,
    workspace, write,
};

pub mod setup;
#[cfg(unix)]
mod ssh;

const CHANGED: &str = "the path changed before the file I/O started";

fn rule(kind: &str, path: &str, decision: &str) -> Value {
    json!({ "match": { "kind": kind, "path": path }, "decision": decision })
}

/// A policy whose one rule allows every read in the workspace.
fn reads_allowed() -> Value {
    json!({ "rules": [{ "match": { "kind": "read", "scope": "workspace" }, "decision": "allow" }] })
}

/// A permissions sidecar with these rules for the agent.
fn sidecar(rules: Value) -> String {
    json!({ "version": 1, "agents": { "prober": { "rules": rules } } }).to_string()
}

#[test]
fn refuses_a_write_the_policy_denies_though_the_agent_never_asked() {
    local(async {
        let dir = workspace();
        let policy = json!({ "rules": [rule("edit", "src/a.ts", "deny")] });
        let ops = [write(&at(&dir, "src/a.ts"), "pwned")];
        let turn = Probe::new(policy).turn(&root(&dir), ops).await;
        assert_eq!(refused(&turn.outcomes[0]), "not allowed: deny");
        assert_eq!(turn.decisions, ["fs:deny"]);
        assert_eq!(dir.read("src/a.ts"), SOURCE);
    });
}

#[test]
fn refuses_an_ask_nobody_can_answer_before_any_io() {
    local(async {
        let dir = workspace();
        let file = at(&dir, "src/a.ts");
        let probe = Probe::new(json!({ "default": "ask" }));
        let turn = probe.turn(&root(&dir), [write(&file, "x"), read(&file)]).await;
        assert_eq!(refused(&turn.outcomes[0]), "not allowed: ask:no-answerer");
        assert_eq!(refused(&turn.outcomes[1]), "not allowed: ask:no-answerer");
        assert_eq!(turn.decisions, ["fs:ask:no-answerer", "fs:ask:no-answerer"]);
        assert_eq!(dir.read("src/a.ts"), SOURCE);
    });
}

#[test]
fn asks_on_the_agents_behalf_when_it_did_not_and_a_one_time_allow_covers_that_one_call() {
    local(async {
        let dir = workspace();
        let file = at(&dir, "src/b.ts");
        let answered = Cell::new(0);
        let probe = Probe::new(json!({ "default": "ask" })).answered(move |_| {
            answered.set(answered.get() + 1);
            if answered.get() == 1 { "allow" } else { "reject" }
        });
        let turn = probe
            .turn(&root(&dir), [write(&file, "one"), write(&file, "two")])
            .await;
        // The first is allowed once; the second is asked again and refused.
        assert_eq!(turn.outcomes[0], Ok(json!({})));
        assert_eq!(refused(&turn.outcomes[1]), "not allowed: ask:reject_once");
        assert_eq!(turn.asked.len(), 2);
        for asked in &turn.asked {
            assert_eq!(asked.tool_call.kind(), Some("edit"));
            assert_eq!(asked.tool_call.title(), Some(&*format!("Write {file}")));
            assert!(
                asked
                    .options
                    .iter()
                    .all(|option| option.kind.as_str() != "allow_always")
            );
        }
        assert_eq!(turn.decisions, ["fs:ask:allow_once", "fs:ask:reject_once"]);
        assert_eq!(dir.read("src/b.ts"), "one");
    });
}

#[test]
fn does_not_reuse_the_answer_to_the_agents_own_ask_one_answer_covers_one_operation() {
    local(async {
        let dir = workspace();
        let file = at(&dir, "src/c.ts");
        let probe = Probe::new(json!({ "default": "ask" })).answered(|request| {
            let own = request.tool_call.title() == Some("Edit c.ts");
            if own { "allow" } else { "reject" }
        });
        let ops = [ask("edit", "Edit c.ts", &[&file]), write(&file, "first")];
        let turn = probe.turn(&root(&dir), ops).await;
        let selected = json!({ "outcome": { "outcome": "selected", "optionId": "allow" } });
        assert_eq!(turn.outcomes[0], Ok(selected));
        // The write is its own operation, put to a person, and refused here.
        assert_eq!(refused(&turn.outcomes[1]), "not allowed: ask:reject_once");
        let titles: Vec<_> = turn
            .asked
            .iter()
            .map(|asked| asked.tool_call.title().unwrap())
            .collect();
        assert_eq!(titles, ["Edit c.ts", &format!("Write {file}")]);
        assert_eq!(turn.decisions, ["ask:allow_once", "fs:ask:reject_once"]);
        absent(&file);
    });
}

#[test]
fn reads_the_policy_again_after_a_person_answers_and_a_deny_that_appeared_meanwhile_wins() {
    local(async {
        let dir = workspace();
        let file = at(&dir, "src/d.ts");
        let saved = permission_policy_path(&root(&dir));
        let sidecar_file = saved.clone();
        let mut probe = Probe::new(json!({ "default": "ask" })).answered(move |_| {
            // While the person was deciding, a deny for this file was saved.
            std::fs::write(&sidecar_file, sidecar(json!([rule("edit", "src/d.ts", "deny")]))).unwrap();
            "allow"
        });
        probe.permission_files = Some(vec![saved]);
        let turn = probe.turn(&root(&dir), [write(&file, "late")]).await;
        assert_eq!(refused(&turn.outcomes[0]), "not allowed: the policy denies it now");
        assert_eq!(turn.decisions, ["fs:ask:allow_once:denied-since"]);
        absent(&file);
    });
}

#[test]
fn serves_only_this_sessions_own_acp_session() {
    local(async {
        let dir = workspace();
        let file = at(&dir, "src/a.ts");
        let ops = [write(&file, "x"), read(&file)].map(for_someone_else);
        let turn = Probe::allowed().turn(&root(&dir), ops).await;
        assert_eq!(refused(&turn.outcomes[0]), "not this session");
        assert_eq!(refused(&turn.outcomes[1]), "not this session");
        assert_eq!(turn.decisions, [""; 0]);
        assert_eq!(dir.read("src/a.ts"), SOURCE);
    });
}

#[test]
fn lets_what_the_policy_allows_through_without_asking() {
    local(async {
        let dir = workspace();
        let file = at(&dir, "src/a.ts");
        let reads = json!({ "match": { "kind": "read", "scope": "workspace" }, "decision": "allow" });
        let policy = json!({ "default": "ask", "rules": [rule("edit", "src/a.ts", "allow"), reads] });
        let probe = Probe::new(policy).answered(|_| "reject");
        let turn = probe.turn(&root(&dir), [write(&file, "ok"), read(&file)]).await;
        assert_eq!(turn.outcomes, [Ok(json!({})), Ok(json!({ "content": "ok" }))]);
        assert_eq!(turn.asked, []);
        assert_eq!(turn.decisions, ["fs:allow", "fs:allow"]);
    });
}

#[test]
fn a_failed_read_is_an_error_not_missing_when_the_host_cannot_classify_it() {
    local(async {
        let dir = workspace();
        // A host whose I/O goes through its own file system (any but the local one, whose operations
        // Orrery binds itself), standing in for an SSH host's `cat` fallback.
        let failure = SpawnError {
            code: "ENOENT",
            file: "ssh".to_owned(),
        };
        assert_eq!(failure.to_string(), "spawn ssh ENOENT");
        let mut probe = Probe::new(reads_allowed());
        probe.spec = remote();
        probe.fs = Rc::new(Files {
            read_file: Some(failure.into()),
            ..Files::default()
        });
        let turn = probe.turn(&root(&dir), [read(&at(&dir, "src/new.ts"))]).await;
        let error = turn.outcomes[0].as_ref().unwrap_err();
        assert_eq!(error["code"], -32603);
        assert!(
            !error["message"].as_str().unwrap().contains("Resource not found"),
            "{error}"
        );
    });
}

#[test]
fn a_missing_file_is_answered_resource_not_found_once_the_policy_allows_the_read() {
    local(async {
        let dir = workspace();
        let missing = at(&dir, "src/new.ts");
        let turn = Probe::new(reads_allowed()).turn(&root(&dir), [read(&missing)]).await;
        let error = json!({
            "code": -32002,
            "message": format!("Resource not found: {missing}"),
            "data": { "uri": missing },
        });
        assert_eq!(turn.outcomes, [Err(error)]);
        assert_eq!(turn.decisions, ["fs:allow"]);
    });
}

#[test]
fn a_missing_file_is_refused_by_the_policy_exactly_as_an_existing_one_before_anything_is_looked_up() {
    local(async {
        let dir = workspace();
        let policy = json!({ "rules": [{ "match": { "kind": "read" }, "decision": "deny" }] });
        let ops = [read(&at(&dir, "src/new.ts")), read(&at(&dir, "src/a.ts"))];
        let turn = Probe::new(policy).turn(&root(&dir), ops).await;
        let code = |n: usize| &turn.outcomes[n].as_ref().unwrap_err()["code"];
        assert_eq!(code(0), code(1));
        assert_eq!(refused(&turn.outcomes[0]), "not allowed: deny");
        assert_eq!(refused(&turn.outcomes[1]), "not allowed: deny");
    });
}

/// #702.
#[test]
fn each_decision_names_the_config_rule_the_sidecar_rule_by_its_place_in_the_file_or_the_fallthrough() {
    local(async {
        let dir = workspace();
        let saved = permission_policy_path(&root(&dir));
        let rules = json!([rule("edit", "src/x.ts", "ask"), rule("edit", "src/b.ts", "deny")]);
        std::fs::write(&saved, sidecar(rules)).unwrap();
        let mut policy = reads_allowed();
        policy["default"] = "deny".into();
        let mut probe = Probe::new(policy).answered(|_| "allow");
        probe.permission_files = Some(vec![saved]);
        let ops = [
            read(&at(&dir, "src/a.ts")),
            write(&at(&dir, "src/b.ts"), "no"),
            ask("fetch", "Fetch https://example.test", &[]),
        ];
        let turn = probe.turn(&root(&dir), ops).await;
        assert_eq!(turn.decisions, ["fs:allow", "fs:deny", "deny"]);
        let ruled = |layer, index, file| PermissionRuleRecord {
            layer: Some(layer),
            index: Some(index),
            file,
            ..PermissionRuleRecord::new(PermissionBasis::Rule)
        };
        assert_eq!(
            turn.rules,
            [
                Some(ruled(PermissionRuleLayer::Config, 0, None)),
                // No revision: the file's digest stays out of the public run log (#702 review).
                Some(ruled(PermissionRuleLayer::Sidecar, 1, Some(0))),
                Some(PermissionRuleRecord::new(PermissionBasis::Default)),
            ]
        );
    });
}

// A local request is decided by the file it reaches (#703).

#[test]
fn refuses_a_link_inside_the_roots_that_leads_outside_them_existing_target_or_not() {
    local(async {
        let (dir, outside) = (workspace(), TempWorkspace::new());
        outside.write("victim.txt", "safe");
        link(&at(&outside, "victim.txt"), &at(&dir, "src/link.txt"));
        link(&at(&outside, "created.txt"), &at(&dir, "src/dangling.txt"));
        link(&root(&outside), &at(&dir, "out"));
        let ops = [
            write(&at(&dir, "src/link.txt"), "pwned"),
            write(&at(&dir, "src/dangling.txt"), "pwned"),
            write(&at(&dir, "out/new.txt"), "pwned"),
            read(&at(&dir, "src/link.txt")),
        ];
        let turn = Probe::allowed().turn(&root(&dir), ops).await;
        for outcome in &turn.outcomes {
            assert_eq!(refused(outcome), "outside session roots once links are followed");
        }
        assert_eq!(outside.read("victim.txt"), "safe");
        absent(&at(&outside, "created.txt"));
        absent(&at(&outside, "new.txt"));
    });
}

#[test]
fn holds_a_link_to_a_file_inside_the_roots_to_the_rules_for_that_file_the_stricter_answer_stands() {
    local(async {
        let dir = workspace();
        std::fs::create_dir(dir.join("docs")).unwrap();
        let notes = at(&dir, "docs/notes.md");
        link(&at(&dir, "src/a.ts"), &notes);
        let rules = [rule("edit", "docs/notes.md", "allow"), rule("edit", "src/a.ts", "deny")];
        let probe = Probe::new(json!({ "default": "allow", "rules": rules }));
        let turn = probe.turn(&root(&dir), [write(&notes, "x")]).await;
        assert_eq!(refused(&turn.outcomes[0]), "not allowed: deny");
        assert_eq!(turn.decisions, ["fs:deny"]);
        let decided = turn.rules[0].as_ref().unwrap();
        assert_eq!((decided.basis, decided.index), (PermissionBasis::Rule, Some(1)));
        assert_eq!(dir.read("src/a.ts"), SOURCE);
    });
}

#[test]
fn asks_about_the_file_the_link_reaches_and_a_one_time_allow_writes_that_file() {
    local(async {
        let dir = workspace();
        let (target, alias) = (at(&dir, "src/a.ts"), at(&dir, "alias.ts"));
        link(&target, &alias);
        let probe = Probe::new(json!({ "default": "ask" })).answered(|_| "allow");
        let turn = probe.turn(&root(&dir), [write(&alias, "changed")]).await;
        assert_eq!(turn.outcomes, [Ok(json!({}))]);
        let locations = turn.asked[0].tool_call.locations().unwrap();
        assert_eq!(*locations, [json!({ "path": target })]);
        assert_eq!(dir.read("src/a.ts"), "changed");
    });
}

#[test]
fn reads_and_writes_through_links_that_stay_inside_the_roots() {
    local(async {
        let dir = workspace();
        link(&at(&dir, "src"), &at(&dir, "lib"));
        let ops = [read(&at(&dir, "lib/a.ts")), write(&at(&dir, "lib/b.ts"), "b")];
        let turn = Probe::allowed().turn(&root(&dir), ops).await;
        assert_eq!(turn.outcomes[0], Ok(json!({ "content": SOURCE })));
        assert_eq!(dir.read("src/b.ts"), "b");
    });
}

#[test]
fn matches_the_workspaces_own_rules_when_it_is_reached_through_a_linked_directory() {
    local(async {
        let (real, links) = (workspace(), TempWorkspace::new());
        let via = at(&links, "ws");
        link(&root(&real), &via);
        let policy = json!({ "default": "ask", "rules": [rule("edit", "src/a.ts", "allow")] });
        let ops = [write(&at(&links, "ws/src/a.ts"), "ok")];
        let turn = Probe::new(policy).turn(&via, ops).await;
        assert_eq!(turn.outcomes, [Ok(json!({}))]);
        assert_eq!(turn.decisions, ["fs:allow"]);
        assert_eq!(real.read("src/a.ts"), "ok");
    });
}

// Each operation is recorded before its I/O (#703).

#[test]
fn records_the_authorization_before_the_write_starts_and_the_outcome_after_it() {
    local(async {
        let dir = workspace();
        let file = at(&dir, "src/a.ts");
        let records = Records::default();
        let seen: Rc<RefCell<Vec<String>>> = Rc::default();
        let look = {
            let (file, seen) = (file.clone(), seen.clone());
            move || seen.borrow_mut().push(std::fs::read_to_string(&file).unwrap())
        };
        let mut probe = Probe::allowed();
        let record = records.keep().unwrap();
        probe.record = Some(Rc::new(move |authorization| {
            let (record, look) = (record.clone(), look.clone());
            Box::pin(async move {
                let recorded = record(authorization).await?;
                look();
                let outcome: FsOutcomeRecorder = Rc::new(move |outcome| {
                    look();
                    recorded(outcome)
                });
                Ok(outcome)
            })
        }));
        let turn = probe.turn(&root(&dir), [write(&file, "new")]).await;
        assert_eq!(turn.outcomes, [Ok(json!({}))]);
        assert_eq!(records.phases(), ["authorized", "completed"]);
        let records = records.0.borrow();
        let [Record::Authorized(authorized), Record::Completed { operation_id, .. }] = &records[..] else {
            panic!("{records:?}");
        };
        assert_eq!(authorized.access, FsAccess::Write);
        assert_eq!(authorized.display, node_path::join(&["src", "a.ts"]));
        assert_eq!(authorized.io, FsIoMode::Bound);
        assert_eq!(authorized.decision, "allow");
        let default = PermissionRuleRecord::new(PermissionBasis::Default);
        assert_eq!(authorized.rule, Some(default));
        assert_eq!(*seen.borrow(), [SOURCE, "new"]);
        // Neither the absolute path nor anything resolved from it is in the record.
        assert!(!format!("{records:?}").contains(&root(&dir)), "{records:?}");
        assert_eq!(authorized.operation_id, *operation_id);
    });
}

#[test]
fn refuses_the_operation_when_its_authorization_cannot_be_recorded() {
    local(async {
        let dir = workspace();
        let records = Records::default();
        let mut probe = Probe::allowed();
        probe.record = records.recorder(|| Err(OrreryError::plain("store refused")));
        let turn = probe.turn(&root(&dir), [write(&at(&dir, "src/a.ts"), "new")]).await;
        assert_eq!(
            refused(&turn.outcomes[0]),
            "the authorization could not be recorded, so the file I/O did not start"
        );
        assert_eq!(records.phases(), ["authorized"]);
        assert_eq!(dir.read("src/a.ts"), SOURCE);
    });
}

#[test]
fn records_not_dispatched_when_the_path_changes_while_the_authorization_is_written() {
    local(async {
        let dir = workspace();
        dir.write("src/b.ts", "b\n");
        let (other, alias) = (at(&dir, "src/b.ts"), at(&dir, "alias.ts"));
        link(&at(&dir, "src/a.ts"), &alias);
        let records = Records::default();
        let mut probe = Probe::allowed();
        let ops = [write(&alias, "new")];
        probe.record = records.recorder(move || {
            std::fs::remove_file(&alias).unwrap();
            link(&other, &alias);
            Ok(())
        });
        let turn = probe.turn(&root(&dir), ops).await;
        assert_eq!(refused(&turn.outcomes[0]), CHANGED);
        assert_eq!(records.phases(), ["authorized", "not-dispatched"]);
        assert_eq!(dir.read("src/a.ts"), SOURCE);
        assert_eq!(dir.read("src/b.ts"), "b\n");
    });
}

#[test]
fn records_a_read_of_a_missing_file_as_failed_and_still_answers_resource_not_found() {
    local(async {
        let dir = workspace();
        let records = Records::default();
        let mut probe = Probe::allowed();
        probe.record = records.keep();
        let turn = probe.turn(&root(&dir), [read(&at(&dir, "src/gone.ts"))]).await;
        assert_eq!(turn.outcomes[0].as_ref().unwrap_err()["code"], -32002);
        assert_eq!(records.phases(), ["authorized", "failed"]);
    });
}

// Authority and identity survive the wait for the record (#703 review).

#[test]
fn reads_the_policy_again_after_recording_and_a_deny_that_appeared_meanwhile_refuses_the_io() {
    local(async {
        let dir = workspace();
        let saved = permission_policy_path(&root(&dir));
        let records = Records::default();
        let mut probe = Probe::allowed();
        probe.permission_files = Some(vec![saved.clone()]);
        probe.record = records.recorder(move || {
            std::fs::write(&saved, sidecar(json!([rule("edit", "src/a.ts", "deny")]))).unwrap();
            Ok(())
        });
        let turn = probe.turn(&root(&dir), [write(&at(&dir, "src/a.ts"), "new")]).await;
        assert_eq!(
            refused(&turn.outcomes[0]),
            "not allowed now: the policy changed before the file I/O"
        );
        assert_eq!(records.phases(), ["authorized", "not-dispatched"]);
        assert_eq!(dir.read("src/a.ts"), SOURCE);
    });
}

#[test]
fn writes_only_the_very_file_authorized_one_put_in_its_place_is_left_alone() {
    local(async {
        let dir = workspace();
        let file = at(&dir, "src/a.ts");
        let records = Records::default();
        let mut probe = Probe::allowed();
        let ops = [write(&file, "new")];
        let swap = at(&dir, "src/swap.ts");
        probe.record = records.recorder(move || {
            std::fs::write(&swap, "swapped").unwrap();
            std::fs::rename(&swap, &file).unwrap();
            Ok(())
        });
        let turn = probe.turn(&root(&dir), ops).await;
        assert_eq!(refused(&turn.outcomes[0]), CHANGED);
        assert_eq!(records.phases(), ["authorized", "not-dispatched"]);
        assert_eq!(dir.read("src/a.ts"), "swapped");
    });
}

#[test]
fn creates_a_new_file_only_where_it_was_authorized_not_where_a_file_appeared_meanwhile() {
    local(async {
        let dir = workspace();
        let file = at(&dir, "src/new.ts");
        let records = Records::default();
        let mut probe = Probe::allowed();
        let ops = [write(&file, "new")];
        probe.record = records.recorder(move || {
            std::fs::write(&file, "someone else's").unwrap();
            Ok(())
        });
        let turn = probe.turn(&root(&dir), ops).await;
        assert_eq!(refused(&turn.outcomes[0]), CHANGED);
        assert_eq!(records.phases(), ["authorized", "not-dispatched"]);
        assert_eq!(dir.read("src/new.ts"), "someone else's");
    });
}

/// #1034.
#[test]
fn creates_a_new_file_needing_directories_recorded_as_compatibility_never_bound() {
    local(async {
        let dir = workspace();
        let records = Records::default();
        let mut probe = Probe::allowed();
        probe.record = records.keep();
        let ops = [write(&at(&dir, "src/deep/er/new.ts"), "new")];
        let turn = probe.turn(&root(&dir), ops).await;
        assert_eq!(turn.outcomes, [Ok(json!({}))]);
        assert_eq!(dir.read("src/deep/er/new.ts"), "new");
        assert_eq!(records.io(), [FsIoMode::Compatibility]);
    });
}

#[cfg(target_os = "linux")]
#[test]
fn creates_a_new_file_in_an_existing_directory_by_the_bound_path_recorded_as_such() {
    local(async {
        let dir = workspace();
        let records = Records::default();
        let mut probe = Probe::allowed();
        probe.record = records.keep();
        let turn = probe.turn(&root(&dir), [write(&at(&dir, "src/new.ts"), "new")]).await;
        assert_eq!(turn.outcomes, [Ok(json!({}))]);
        assert_eq!(records.io(), [FsIoMode::Bound]);
    });
}

#[test]
fn refuses_a_local_request_on_a_host_that_cannot_bind_its_io_to_the_file_and_leaves_the_file_alone() {
    local(async {
        let dir = workspace();
        let mut probe = Probe::allowed();
        probe.fs = Rc::new(Files {
            unbound: true,
            ..Files::default()
        });
        let turn = probe.turn(&root(&dir), [write(&at(&dir, "src/a.ts"), "x")]).await;
        assert_eq!(refused(&turn.outcomes[0]), "the file's identity cannot be established");
        assert_eq!(dir.read("src/a.ts"), SOURCE);
    });
}

/// One write to `src/a.ts` with these files behind it, which fails: what the agent is told, and what is
/// recorded.
async fn failed_write(change: impl FnOnce(&mut Probe)) -> (Value, Vec<&'static str>) {
    let dir = workspace();
    let records = Records::default();
    let mut probe = Probe::allowed();
    probe.record = records.keep();
    change(&mut probe);
    let ops = [write(&at(&dir, "src/a.ts"), "new")];
    let mut turn = probe.turn(&root(&dir), ops).await;
    (turn.outcomes.remove(0).unwrap_err(), records.phases())
}

#[test]
fn records_a_write_that_failed_after_it_may_have_started_as_effect_unknown_and_tells_the_agent_so() {
    local(async {
        let (error, phases) = failed_write(|probe| {
            probe.fs = Rc::new(Files {
                bound_write: Some(OrreryError::plain("no space left on device")),
                ..Files::default()
            });
        })
        .await;
        assert_eq!(phases, ["authorized", "effect-unknown"]);
        let reason = error["data"]["reason"].as_str().unwrap();
        let unsafe_to_retry = "whether the file changed is unknown, so it is not safe to retry";
        assert!(reason.contains(unsafe_to_retry), "{reason}");
    });
}

#[test]
fn records_a_write_that_failed_before_changing_anything_as_failed() {
    local(async {
        let (_, phases) = failed_write(|probe| {
            let original = OrreryError::plain("permission denied");
            probe.fs = Rc::new(Files {
                bound_write: Some(OwnedFsFailedWithoutEffect { original }.into()),
                ..Files::default()
            });
        })
        .await;
        assert_eq!(phases, ["authorized", "failed"]);
    });
}

#[test]
fn records_a_remote_write_that_failed_as_effect_unknown_the_host_cannot_show_it_changed_nothing() {
    local(async {
        let (_, phases) = failed_write(|probe| {
            probe.spec = remote();
            probe.fs = Rc::new(Files {
                write_file: Some(OrreryError::plain("connection reset")),
                ..Files::default()
            });
        })
        .await;
        assert_eq!(phases, ["authorized", "effect-unknown"]);
    });
}

#[test]
fn records_the_file_by_a_bounded_reference_relative_to_its_root() {
    local(async {
        let dir = workspace();
        let below: Vec<_> = (0..30).map(|n| format!("directory-{n}")).collect();
        let deep = at(&dir, &format!("src/{}/new.ts", below.join("/")));
        let records = Records::default();
        let mut probe = Probe::allowed();
        probe.record = records.keep();
        probe.turn(&root(&dir), [write(&deep, "x")]).await;
        let display = &records.authorized()[0].display;
        assert_eq!(display.encode_utf16().count(), 200);
        assert!(display.starts_with('…'), "{display}");
        assert!(
            display.ends_with(&node_path::join(&["directory-29", "new.ts"])),
            "{display}"
        );
        assert!(!display.contains(&root(&dir)), "{display}");
    });
}
