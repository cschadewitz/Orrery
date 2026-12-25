//! packages/testing/test/bare-remote.test.ts: the bare-remote fixture's own tests (part of #1852). A
//! real bare repository whose branches a test can create and move, that a clone pushes to with an
//! exact lease, and whose head a fake GitHub pull request follows.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::process::Command;

use orrery_js::regexp;
use orrery_testkit::bare_remote::{BareRemote, open_pull_request_on_remote, sync_head};
use orrery_testkit::fake_github::{FakeGitHub, Pull};
use pretty_assertions::assert_eq;

#[track_caller]
fn refused(reason: &str, run: impl FnOnce()) {
    let panic = catch_unwind(AssertUnwindSafe(run)).expect_err("a refusal");
    let text = panic.downcast_ref::<String>().expect("a formatted message");
    assert!(text.contains(reason), "{text}");
}

#[test]
fn is_a_bare_repository_with_a_seeded_default_branch_and_the_same_commit_ids_on_every_run() {
    let remote = BareRemote::new();
    assert_eq!(remote.git(&["rev-parse", "--is-bare-repository"]), "true");
    assert_eq!(remote.head("main").as_ref(), Some(&remote.seed));
    assert_eq!(remote.head("missing"), None);
    let again = BareRemote::new();
    assert_eq!(again.seed, remote.seed);
    let files = [("a.txt", "a\n")];
    assert_eq!(
        again.branch("pr-1", &again.seed, &files),
        remote.branch("pr-1", &remote.seed, &files)
    );
}

#[test]
fn creates_and_moves_branches_adding_and_removing_files() {
    let remote = BareRemote::new();
    let first = remote.branch("pr-1", &remote.seed, &[("src/a.ts", "a\n")]);
    let second = remote.commit("pr-1", &[("src/a.ts", None), ("b.md", Some("b\n"))]);
    assert_eq!(remote.head("pr-1").as_ref(), Some(&second));
    assert_eq!(remote.git(&["rev-parse", &format!("{second}^")]), first);
    assert_eq!(
        remote.git(&["ls-tree", "-r", "--name-only", &second]),
        "README.md\nb.md"
    );
    let x = [("x", Some("x"))];
    refused("no commit to start it from", || drop(remote.commit("nowhere", &x)));
    // Nothing a caller passes can reach git as an option.
    refused("not a branch name", || {
        drop(remote.head("--upload-pack=touch pwned"));
    });
    refused("not a commit id", || {
        drop(remote.branch("pr-2", "--upload-pack=x", &[("x", "x")]));
    });
    refused("bad path", || drop(remote.commit("pr-1", &[("a\nb", Some("x"))])));
}

#[test]
fn resolves_a_branch_by_its_exact_name_never_by_a_nested_branch_under_it() {
    let remote = BareRemote::new();
    let x = remote.branch("feature/x", &remote.seed, &[("x.txt", "x\n")]);
    let y = remote.branch("feature/y", &remote.seed, &[("y.txt", "y\n")]);
    assert_eq!(remote.head("feature"), None);
    assert_eq!(remote.head("feature/x").as_ref(), Some(&x));
    assert_eq!(remote.head("feature/y"), Some(y));
    assert_eq!(remote.head("feature/x/deeper"), None);
    refused("no branch feature", || {
        drop(remote.commit("feature", &[("z", Some("z"))]));
    });
    // `branch` starts a new branch only; on an existing one it is a test author's mistake.
    refused("exists", || {
        drop(remote.branch("feature/x", &remote.seed, &[("z", "z")]));
    });
    assert_eq!(remote.head("feature/x"), Some(x));
}

#[test]
fn reports_a_pull_requests_branch_gone_even_when_a_nested_branch_is_left_under_its_name() {
    let (remote, gh) = (BareRemote::new(), FakeGitHub::start());
    let repo = gh.add_repository("octo", "widgets");
    open_pull_request_on_remote(&gh, &remote, repo.id, "topic", &[], Pull::default());
    remote.git(&["update-ref", "-d", "refs/heads/topic"]);
    remote.branch("topic/child", &remote.seed, &[("c.txt", "c\n")]);
    refused("is gone", || drop(sync_head(&gh, &remote, repo.id, 1)));
}

/// The exit and the output of a push from `clone`, whatever they are.
fn push(remote: &BareRemote, clone: &Path, lease: &str) -> (bool, String) {
    let output = Command::new("git")
        .args(["push", "--porcelain", lease, "origin", "HEAD:refs/heads/pr-1"])
        .current_dir(clone)
        .env_clear()
        .envs(&remote.env)
        .output()
        .unwrap();
    (output.status.success(), String::from_utf8(output.stdout).unwrap())
}

#[test]
fn takes_a_push_with_an_exact_lease_and_refuses_one_whose_branch_moved_underneath() {
    let remote = BareRemote::new();
    let start = remote.branch("pr-1", &remote.seed, &[("a.txt", "a\n")]);
    let clone = remote.clone_to_disk();
    let git = |args: &[&str]| remote.git_in(&clone, args);
    git(&["checkout", "-q", "pr-1"]);
    std::fs::write(clone.join("a.txt"), "fixed\n").unwrap();
    git(&["commit", "-q", "-am", "fix"]);
    let candidate = git(&["rev-parse", "HEAD"]);

    // Someone else moves the branch first: the lease on `start` must fail and change nothing.
    let moved = remote.commit("pr-1", &[("other.txt", Some("o\n"))]);
    let (pushed, said) = push(&remote, &clone, &format!("--force-with-lease=refs/heads/pr-1:{start}"));
    assert!(!pushed);
    let stale = regexp!(r"^!\t\S*refs\/heads\/pr-1\t\[rejected\] \(stale info\)$", "m");
    assert!(stale.test(&said), "{said}");
    assert_eq!(remote.head("pr-1").as_ref(), Some(&moved));

    // A lease on what the branch names now succeeds and the remote shows the candidate.
    git(&["fetch", "-q", "origin"]);
    git(&["rebase", "-q", "origin/pr-1"]);
    let rebased = git(&["rev-parse", "HEAD"]);
    assert_ne!(rebased, candidate);
    let (pushed, said) = push(&remote, &clone, &format!("--force-with-lease=refs/heads/pr-1:{moved}"));
    assert!(pushed, "{said}");
    assert_eq!(remote.head("pr-1"), Some(rebased));
}

#[test]
fn opens_a_pull_request_for_a_new_branch_and_follows_its_head_after_a_push() {
    let (remote, gh) = (BareRemote::new(), FakeGitHub::start());
    let repo = gh.add_repository("octo", "widgets");
    let titled = Pull {
        title: Some("X"),
        ..Default::default()
    };
    let pr = open_pull_request_on_remote(&gh, &remote, repo.id, "feature/x", &[], titled);
    assert_eq!((pr.number, pr.title.as_str()), (1, "X"));
    assert_eq!(
        (pr.head_ref.as_str(), pr.head_repository_id),
        ("feature/x", Some(repo.id))
    );
    assert_eq!(Some(&pr.head_sha), remote.head("feature/x").as_ref());
    refused("already exists", || {
        drop(open_pull_request_on_remote(
            &gh,
            &remote,
            repo.id,
            "feature/x",
            &[],
            Pull::default(),
        ));
    });

    let pushed = remote.commit("feature/x", &[("y.txt", Some("y\n"))]);
    assert_eq!(gh.pull_request(repo.id, 1).head_sha, pr.head_sha);
    assert_eq!(sync_head(&gh, &remote, repo.id, 1).head_sha, pushed);
}
