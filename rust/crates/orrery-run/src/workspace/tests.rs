//! packages/engine/test/local-workspace-branch.test.ts (#139): a work item's run gets
//! `orrery/<slug>` checked out and records the branch it replaced; outside git, or without a work
//! item, nothing changes. Then the ref rules that owned-root-worktree.test.ts checks through a
//! repository.

use std::process::Command;

use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::TempDir;

use super::*;

fn git(cwd: &str, args: &[&str]) -> String {
    let output = Command::new("git").args(args).current_dir(cwd).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn temp_dir() -> (TempDir, String) {
    let dir = TempDir::with_prefix("orrery-local-ws-").unwrap();
    let path = dir.path().to_str().unwrap().to_owned();
    (dir, path)
}

fn repo() -> (TempDir, String) {
    let (dir, path) = temp_dir();
    git(&path, &["init", "-q", "-b", "trunk"]);
    commit(&path);
    (dir, path)
}

fn commit(path: &str) {
    let author = ["-c", "user.name=t", "-c", "user.email=t@t"];
    git(
        path,
        &[&author[..], &["commit", "-q", "--allow-empty", "-m", "init"]].concat(),
    );
}

fn work_item(slug: &str) -> WorkItem {
    let at = "2026-01-01T00:00:00.000Z";
    let [id, request_id, slug, title] = ["wi_1", "req_1", slug, "t"].map(str::to_owned);
    WorkItem::new(id, request_id, slug, title, at.to_owned(), at.to_owned())
}

async fn provision(cwd: &str, slug: Option<&str>, parent: Option<Workspace>) -> Result<Workspace> {
    let input = ProvisionInput {
        run_id: "run_1".to_owned(),
        workflow_id: "w".to_owned(),
        work_item: slug.map(work_item),
        parent,
        ..Default::default()
    };
    tokio::task::LocalSet::new()
        .run_until(LocalWorkspaceProvider::new(cwd).provision(input))
        .await
}

fn shape(workspace: &Workspace) -> serde_json::Value {
    serde_json::to_value(workspace).unwrap()
}

#[tokio::test]
async fn checks_out_the_work_items_branch_and_records_the_branch_it_replaced() {
    let (_dir, path) = repo();
    let workspace = provision(&path, Some("add-login"), None).await.unwrap();
    assert_eq!(
        shape(&workspace),
        json!({
            "hostId": "local", "cwd": path, "branch": "orrery/add-login",
            "previousBranch": "trunk", "provider": "local",
        })
    );
    assert_eq!(git(&path, &["branch", "--show-current"]), "orrery/add-login");
}

#[tokio::test]
async fn reuses_an_existing_branch_and_leaves_an_already_checked_out_one_alone() {
    let (_dir, path) = repo();
    git(&path, &["branch", "orrery/add-login"]);
    let first = provision(&path, Some("add-login"), None).await.unwrap();
    assert_eq!(first.branch.as_deref(), Some("orrery/add-login"));
    assert_eq!(first.previous_branch.as_deref(), Some("trunk"));
    let again = provision(&path, Some("add-login"), None).await.unwrap();
    assert_eq!(again.branch.as_deref(), Some("orrery/add-login"));
    assert_eq!(again.previous_branch, None);
    assert_eq!(git(&path, &["branch", "--show-current"]), "orrery/add-login");
}

#[tokio::test]
async fn switches_the_parents_checkout_when_a_child_run_is_for_a_work_item() {
    let (_dir, path) = repo();
    let parent = provision(&path, None, None).await.unwrap();
    assert_eq!(
        shape(&parent),
        json!({ "hostId": "local", "cwd": path, "provider": "local" })
    );
    let child = provision("/elsewhere", Some("fix"), Some(parent)).await.unwrap();
    assert_eq!(child.cwd, path);
    assert_eq!(child.branch.as_deref(), Some("orrery/fix"));
    assert_eq!(child.previous_branch.as_deref(), Some("trunk"));
}

#[tokio::test]
async fn changes_nothing_without_a_work_item_or_outside_a_git_repository() {
    let (_dir, path) = repo();
    provision(&path, None, None).await.unwrap();
    assert_eq!(git(&path, &["branch", "--show-current"]), "trunk");
    let (_plain, plain) = temp_dir();
    assert_eq!(
        shape(&provision(&plain, Some("x"), None).await.unwrap()),
        json!({ "hostId": "local", "cwd": plain, "provider": "local" })
    );
}

#[tokio::test]
async fn records_a_detached_head_as_its_commit_and_says_what_git_refused() {
    let (_dir, path) = repo();
    git(&path, &["checkout", "-q", "--detach"]);
    let head = git(&path, &["rev-parse", "HEAD"]);
    let workspace = provision(&path, Some("one"), None).await.unwrap();
    assert_eq!(workspace.previous_branch, Some(head));
    let error = provision(&path, Some("not a branch"), None).await.unwrap_err();
    assert!(error.is(ErrorCode::Internal));
    let why = "fatal: 'orrery/not a branch' is not a valid branch name";
    let expected = format!("git checkout of orrery/not a branch failed: {why}");
    assert!(error.message().starts_with(&expected), "{error}");
    assert_eq!(error.detail("cmd"), Some(&json!("git checkout -b orrery/not a branch")));
}

#[test]
fn takes_only_a_fully_qualified_branch_or_tag_as_a_ref() {
    let long = format!("refs/heads/{}", "a".repeat(190));
    for allowed in [
        "refs/heads/feature",
        "refs/tags/v1.2+x",
        "refs/heads/team/a@b_c",
        "refs/heads/a.lockx",
        &long,
    ] {
        assert!(git_ref_pattern().test(allowed), "{allowed}");
    }
    for refused in [
        "",
        "-u",
        "a..b",
        "feature",
        "main",
        "0123456789012345678901234567890123456789",
        "refs/remotes/origin/feature",
        "refs/heads/",
        "refs/heads/-x",
        "refs/heads/.x",
        "refs/heads//x",
        "refs/heads/a..b",
        "refs/heads/feature@{1}",
        "refs/heads/x:y",
        "refs/heads/x^",
        "refs/heads/x~1",
        "refs/heads/x y",
        "refs/heads/x\n",
        "refs/heads/x.lock",
        "refs/heads/x.lock/y",
        "refs/heads/x/.y",
        "refs/heads/x.",
        "refs/heads/x/",
        "refs/heads/é",
        &format!("{long}a"),
    ] {
        assert!(!git_ref_pattern().test(refused), "{refused:?}");
    }
}

#[test]
fn admits_a_ref_by_exact_name_by_prefix_or_by_its_own_allowance() {
    let patterns = ["refs/heads/feature".to_owned(), "refs/heads/team/*".to_owned()];
    let allowed = |git_ref: &str| ref_allowed(git_ref, &patterns, None);
    assert!(allowed("refs/heads/feature") && allowed("refs/heads/team/a/b"));
    assert!(!allowed("refs/heads/feature2") && !allowed("refs/heads/team") && !allowed("refs/heads/other"));
    assert!(!ref_allowed("refs/heads/feature", &[], None));
    let allowance = |git_ref: &str, object: &str| GitRefAllowance {
        git_ref: git_ref.to_owned(),
        object: object.to_owned(),
    };
    let object = "a".repeat(40);
    let own = allowance("refs/heads/fix", &object);
    assert!(ref_allowed("refs/heads/fix", &[], Some(&own)));
    assert!(!ref_allowed("refs/heads/fix2", &[], Some(&own)));
    // An allowance is never a pattern, and a malformed one allows nothing.
    let pattern = allowance("refs/heads/team/*", &object);
    assert!(!ref_allowed("refs/heads/team/*", &[], Some(&pattern)));
    let short = allowance("refs/heads/fix", "abc123");
    assert!(!ref_allowed("refs/heads/fix", &[], Some(&short)));
}

#[test]
fn marks_a_ref_that_moved_and_cuts_a_long_name() {
    let refusal = git_ref_refusal(&"x".repeat(300), "why");
    assert_eq!(
        refusal.message(),
        format!("git ref '{}' cannot be used: why", "x".repeat(200))
    );
    assert!(!is_git_ref_moved(&refusal));
    let moved = git_ref_moved("refs/heads/a", "it moved");
    assert!(is_git_ref_moved(&moved) && moved.is(ErrorCode::NotSupported));
    assert_eq!(
        serde_json::Value::Object(moved.details().unwrap().clone()),
        json!({ "gitRef": "refs/heads/a", "moved": true })
    );
}
