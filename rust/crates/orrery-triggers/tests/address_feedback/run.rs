//! packages/engine/test/address-feedback-e2e-1852.test.ts: the run alone, end to end. An owned root
//! worktree of a pull request's branch, allowed for this run only and pinned to the batch's head; the
//! binding's prepare and verify vectors as command steps; a stand-in agent that edits; and the
//! trusted candidate commit. Real git, a real bare upstream, nothing pushed.

use std::cell::Cell;
use std::fs;
use std::path::Path;
use std::rc::Rc;

use orrery_base::json;
use orrery_testkit::{assert_includes, local};
use orrery_triggers::address_feedback::FEEDBACK_VERIFY_KIND;
use orrery_triggers::address_feedback_candidate::{
    FEEDBACK_CANDIDATE_KIND, FEEDBACK_COMMIT_EMAIL, FEEDBACK_COMMIT_NAME, feedback_candidate_ref,
};
use pretty_assertions::assert_eq;

use crate::run_fixture::*;
use crate::support::*;

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[test]
fn prepares_lets_the_agent_edit_verifies_and_commits_the_tested_change_as_trusted_code_on_the_batchs_head() {
    local(async {
        let f = fixture(Options::default());
        let ended = f.run().await;
        ended.assert_status("completed");
        assert_includes(
            &ended.state.run.workspace.root_provisioning,
            json!({ "ref": PR_REF, "refObject": f.head, "baseCommit": f.head }),
        );
        // The binding's prepare vector in the run's checkout; then, in a fresh checkout of the
        // snapshot beside it, prepare again and the verify vector, as command steps.
        f.assert_commands(&[prepare(), prepare(), verify()]);
        let cwd = &ended.cwd;
        let beside = format!("{cwd}.verify");
        assert_eq!(*f.ran.cwds.borrow(), [cwd.clone(), beside.clone(), beside]);
        assert_includes(
            &ended.report,
            json!({ "verifyPassed": true, "verify": [{ "name": "verify-1", "exitCode": 0 }] }),
        );
        // Provisional, never proof (#2041 review): the candidate says so, at v2.
        assert_includes(
            &ended.candidate,
            json!({ "v": 2, "parent": f.head, "assurance": "provisional" }),
        );
        // The receipt names the exact argv and the tree it checked, which is the candidate's.
        let tree = &ended.candidate.as_ref().unwrap()["tree"];
        assert_includes(
            &ended.receipt(),
            json!({
                "argv": verify(),
                "tree": tree,
                "treeAfter": tree,
                "exitCode": 0,
                "assurance": "provisional",
            }),
        );
        // The verify checkout is gone, and so is its registration.
        assert!(!Path::new(&format!("{cwd}.verify")).exists());
        assert!(!git(cwd, &["worktree", "list", "--porcelain"]).contains(".verify"));
        let commit = ended.commit();
        // Made from the snapshot and pinned under the run's own ref; the checkout's HEAD never moves.
        assert_eq!(git(cwd, &["rev-parse", "HEAD"]), f.head);
        assert_eq!(ended.pinned().unwrap(), commit);
        assert_eq!(json!(git(cwd, &["rev-parse", &format!("{commit}^{{tree}}")])), *tree);
        assert_eq!(
            git(cwd, &["rev-list", "--parents", "-n", "1", commit]),
            format!("{commit} {}", f.head)
        );
        let who = format!("{FEEDBACK_COMMIT_NAME} <{FEEDBACK_COMMIT_EMAIL}>");
        assert_eq!(
            git(cwd, &["log", "-1", "--format=%an <%ae>|%cn <%ce>", commit]),
            format!("{who}|{who}")
        );
        assert_eq!(
            git(cwd, &["log", "-1", "--format=%(trailers:only,unfold)", commit]),
            format!(
                "Orrery-Feedback-Batch: {}\nOrrery-Run: {}",
                digest("c"),
                ended.state.run.id
            )
        );
        // Only the agent's edit: not its answer file, not what prepare left in an ignored directory.
        assert_eq!(
            git(cwd, &["diff-tree", "--no-commit-id", "--name-only", "-r", commit]),
            "src.txt"
        );
        // Nothing is pushed: the pull request's branch on the remote is where it was.
        assert_eq!(git(&f.upstream, &["rev-parse", PR_REF]), f.head);
    });
}

#[test]
fn is_refused_before_anything_is_provisioned_without_the_allowance_for_the_branch() {
    local(async {
        let f = fixture(Options::default());
        let refused = f.admit(false).await.unwrap_err();
        assert_eq!(refused.code().as_str(), "NOT_SUPPORTED");
        assert_includes(refused.details().unwrap(), json!({ "gitRef": PR_REF }));
        f.assert_commands(&[]);
    });
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[test]
fn records_no_candidate_when_verify_fails_and_the_report_says_why() {
    local(async {
        let f = fixture(Options {
            agent: Rc::new(|_, prompt| answer_all(prompt, "unaddressed")),
            ..Options::default()
        });
        let ended = f.run().await;
        ended.assert_status("completed");
        assert_includes(
            &ended.report,
            json!({ "verifyPassed": false, "verify": [{ "name": "verify-1", "exitCode": 3 }] }),
        );
        assert_includes(
            &ended.candidate,
            json!({
                "v": 2,
                "candidate": null,
                "reason": "verify-failed",
                "parent": f.head,
                "assurance": "provisional",
            }),
        );
        assert_eq!(git(&ended.cwd, &["rev-parse", "HEAD"]), f.head);
    });
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[test]
fn keeps_a_passing_verify_provisional_no_reader_of_the_earlier_candidate_shape_takes_it_for_publishable() {
    local(async {
        let f = fixture(Options::default());
        let ended = f.run().await;
        ended.assert_status("completed");
        // Every receipt, the verify step's result and the candidate say "provisional": a fresh
        // checkout of the snapshot is isolation from the agent, not read-only inputs, so a passing
        // check is not proof of what it read.
        assert_includes(&ended.receipt(), json!({ "assurance": "provisional" }));
        let verify = ended
            .state
            .steps
            .values()
            .find(|step| step.node_id == "verify")
            .unwrap();
        assert_includes(
            &verify.result.as_ref().unwrap().data,
            json!({ "passed": true, "assurance": "provisional" }),
        );
        // A reader that knows only the v1 candidate (the shape publication read before) refuses it,
        // so it holds the push rather than publishing a provisional candidate.
        assert_includes(&ended.candidate, json!({ "v": 2, "assurance": "provisional" }));
        ended.commit();
    });
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[test]
fn records_no_candidate_from_a_receipt_that_does_not_say_it_is_provisional() {
    local(async {
        let f = fixture(Options {
            candidate_node: CandidateNode::UnmarkedReceipts,
            ..Options::default()
        });
        let ended = f.run().await;
        ended.assert_status("completed");
        assert_includes(&ended.report, json!({ "verifyPassed": true }));
        assert_includes(
            &ended.candidate,
            json!({ "candidate": null, "reason": "candidate-mismatch", "assurance": "provisional" }),
        );
        ended.pinned().unwrap_err();
    });
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[test]
fn refuses_a_moved_head_nothing_an_agent_committed_itself_is_snapshotted_verified_or_published() {
    local(async {
        let f = fixture(Options {
            agent: Rc::new(|cwd, prompt| {
                edits(cwd, prompt);
                git(cwd, &["commit", "-qam", "the agent's own commit"]);
            }),
            ..Options::default()
        });
        let ended = f.run().await;
        ended.assert_status("failed");
        ended.assert_failed_at("snapshot", "RUN_STATE", "HEAD");
        f.assert_commands(&[prepare()]);
        assert_eq!(ended.candidate, None);
    });
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[test]
fn commits_the_verified_tree_never_a_change_made_after_verify() {
    local(async {
        let f = fixture(Options {
            after_verify: Some(Rc::new(|cwd, _| {
                fs::write(cwd.join("src.txt"), "parseArgs()\nprocess.exit(1)\n").unwrap();
                fs::write(cwd.join("late.txt"), "untested\n").unwrap();
            })),
            ..Options::default()
        });
        let ended = f.run().await;
        ended.assert_status("completed");
        // The candidate holds exactly the snapshot verify checked: the tested edit, nothing later.
        let (cwd, commit) = (&ended.cwd, ended.commit());
        assert_eq!(git(cwd, &["show", &format!("{commit}:src.txt")]), "parseArgs()");
        try_git(cwd, &["show", &format!("{commit}:late.txt")]).unwrap_err();
        let tree = git(cwd, &["rev-parse", &format!("{commit}^{{tree}}")]);
        assert_eq!(ended.candidate.as_ref().unwrap()["tree"], json!(tree));
    });
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[test]
fn never_takes_a_temporary_change_in_the_runs_checkout_for_a_passing_snapshot_receipt() {
    local(async {
        // The agent's change fails verify. While verify runs, the run's checkout briefly holds a
        // passing file, put back before the command ends: a comparison before and after sees no change.
        let f = fixture(Options {
            agent: Rc::new(|cwd, prompt| {
                fs::write(cwd.join("src.txt"), "helper()\n// renamed nothing\n").unwrap();
                answer_all(prompt, "addressed");
            }),
            around_verify: Some(Rc::new(|run_checkout, is_after| {
                let (file, saved) = (run_checkout.join("src.txt"), run_checkout.join(".saved"));
                if is_after {
                    fs::copy(saved, file).unwrap();
                } else {
                    fs::copy(&file, saved).unwrap();
                    fs::write(file, "parseArgs()\n").unwrap();
                }
            })),
            ..Options::default()
        });
        let ended = f.run().await;
        ended.assert_status("completed");
        assert!(Path::new(&ended.cwd).join(".saved").exists(), "the file was changed");
        // Verify ran on the snapshot in its own checkout, so it failed, and its receipt says on what.
        assert_eq!(f.ran.cwds.borrow().last(), Some(&format!("{}.verify", ended.cwd)));
        assert_includes(
            &ended.report,
            json!({ "verifyPassed": false, "verify": [{ "name": "verify-1", "exitCode": 3 }] }),
        );
        let tree = &ended.candidate.as_ref().unwrap()["tree"];
        assert_includes(
            &ended.receipt(),
            json!({ "argv": verify(), "tree": tree, "exitCode": 3 }),
        );
        assert_includes(
            &ended.candidate,
            json!({ "candidate": null, "reason": "verify-failed", "parent": f.head }),
        );
        ended.pinned().unwrap_err();
    });
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[test]
fn fails_verify_and_records_no_candidate_when_a_check_changed_the_snapshot_it_checked() {
    local(async {
        let f = fixture(Options {
            during_verify: Some(Rc::new(|cwd| {
                fs::write(cwd.join("late.txt"), "written during verify\n").unwrap();
            })),
            ..Options::default()
        });
        let ended = f.run().await;
        ended.assert_status("failed");
        ended.assert_failed_at("verify", "RUN_STATE", "changed the snapshot");
        // Its receipt still says what it ran on and what it left.
        let receipt = data_of(&ended.state, FEEDBACK_VERIFY_KIND).unwrap();
        assert_includes(&receipt, json!({ "argv": verify(), "exitCode": 0 }));
        assert!(receipt["tree"].is_string() && receipt["treeAfter"].is_string());
        assert_ne!(receipt["treeAfter"], receipt["tree"]);
        assert_eq!(ended.report, None);
        assert_eq!(ended.candidate, None);
        ended.pinned().unwrap_err();
    });
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[test]
fn makes_the_same_candidate_again_after_an_interrupted_attempt_from_the_runs_own_record() {
    local(async {
        let f = fixture(Options {
            candidate_node: CandidateNode::Interrupted,
            ..Options::default()
        });
        let ended = f.run().await;
        ended.assert_status("completed");
        assert_eq!(ended.pinned().unwrap(), ended.commit());
        let artifacts = ended.state.artifacts.values();
        let candidates = artifacts.filter(|artifact| artifact.kind == FEEDBACK_CANDIDATE_KIND);
        assert_eq!(candidates.count(), 1);
    });
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[test]
fn never_adopts_a_commit_pinned_under_the_runs_candidate_ref_by_anyone_else_however_it_is_labelled() {
    local(async {
        let forged: Rc<Cell<bool>> = Rc::default();
        let forge = {
            let forged = forged.clone();
            move |cwd: &Path, run_id: &str| {
                // A look-alike: same tree, parent, identity and trailers, another time.
                let tree = git(cwd, &["write-tree"]);
                let trailers = format!("Orrery-Feedback-Batch: {}\nOrrery-Run: {run_id}", digest("c"));
                let args = [
                    "commit-tree",
                    &tree,
                    "-p",
                    "HEAD",
                    "-m",
                    "Address review feedback",
                    "-m",
                    &trailers,
                ];
                let env = [
                    ("GIT_AUTHOR_NAME", FEEDBACK_COMMIT_NAME),
                    ("GIT_AUTHOR_EMAIL", FEEDBACK_COMMIT_EMAIL),
                    ("GIT_COMMITTER_NAME", FEEDBACK_COMMIT_NAME),
                    ("GIT_COMMITTER_EMAIL", FEEDBACK_COMMIT_EMAIL),
                    ("GIT_AUTHOR_DATE", "1700000000 +0000"),
                    ("GIT_COMMITTER_DATE", "1700000000 +0000"),
                ];
                let commit = git_with(cwd, &args, &env).unwrap();
                git(cwd, &["update-ref", &feedback_candidate_ref(run_id), &commit]);
                forged.set(true);
            }
        };
        let f = fixture(Options {
            after_verify: Some(Rc::new(forge)),
            ..Options::default()
        });
        let ended = f.run().await;
        assert!(forged.get());
        ended.assert_status("failed");
        ended.assert_failed_at("candidate", "RUN_STATE", "pinned");
        assert_eq!(ended.candidate, None);
    });
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[test]
fn runs_no_command_whose_grant_no_longer_holds_even_for_the_bindings_own_argv() {
    local(async {
        let f = fixture(Options {
            revised_before_grant: true,
            ..Options::default()
        });
        let ended = f.run().await;
        ended.assert_status("failed");
        ended.assert_failed_at("prepare", "COMMAND_DENIED", "");
        assert_eq!(*f.ran.cwds.borrow(), Vec::<String>::new());
        assert_eq!(ended.candidate, None);
    });
}

// A run on a checkout of its own is for Linux only.
#[cfg(target_os = "linux")]
#[test]
fn fails_the_run_when_a_vector_is_not_allowed_to_run_and_commits_nothing() {
    local(async {
        let f = fixture(Options {
            denied: true,
            ..Options::default()
        });
        let ended = f.run().await;
        ended.assert_status("failed");
        ended.assert_failed_at("prepare", "COMMAND_DENIED", "");
        assert_eq!(ended.candidate, None);
        assert_eq!(git(&ended.cwd, &["rev-parse", "HEAD"]), f.head);
    });
}
