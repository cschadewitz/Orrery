//! packages/engine/test/feedback-git-publisher-fixture.ts: a bare remote with a pull request's
//! branch, a clone that holds a candidate commit on top of the branch's head, and a push intent.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use orrery_base::LocalBoxFuture;
use orrery_model::{
    FeedbackBatch, FeedbackBatchEvent, FeedbackBinding, FeedbackBindingReviewers, FeedbackEventKind, FeedbackLaneKey,
};
use orrery_store::{EffectOutbox, FeedbackEffectOutbox, InMemoryDurableInbox, feedback_effect_record_schema};

use super::bare_remote::BareRemote;
use super::lanes::{binding, digest};
use crate::github::read_client::GitHubPullRequestState;
use crate::publish::gates::{FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE, FeedbackVerifyReceipt};
use crate::publish::git_publisher::{
    FeedbackPushAuthority, FeedbackPushIntent, GitInvocation, GitPushTarget, GitResult, GitRunner, spawn_git,
};

use crate::router::FeedbackPullRequestFacts;

pub const OUTBOX: &str = "github-42";
pub const FEATURE: &str = "refs/heads/feature";

pub struct PublishFixture {
    pub remote: BareRemote,
    /// The clone that holds the candidate; its object directory is the publisher's source.
    pub clone: PathBuf,
    pub objects_dir: String,
    pub head: String,
    pub candidate: String,
    pub intent: FeedbackPushIntent,
}

impl PublishFixture {
    pub fn new() -> Self {
        let remote = BareRemote::new();
        let head = remote.branch("feature", &remote.seed, &[("feature.txt", "one\n")]);
        let clone = remote.clone_to_disk();
        let candidate = commit_in(&remote, &clone, &head, "fix.txt", &format!("fix.txt {head}\n"));
        PublishFixture {
            objects_dir: clone.join(".git/objects").to_str().unwrap().to_owned(),
            intent: push_intent(&head, &candidate, "push-1"),
            remote,
            clone,
            head,
            candidate,
        }
    }

    /// What the pull request's branch names on the remote.
    pub fn feature(&self) -> Option<String> {
        self.remote.head("feature")
    }

    /// A commit on top of `parent` that changes `file`.
    pub fn commit(&self, parent: &str, file: &str) -> String {
        commit_in(&self.remote, &self.clone, parent, file, &format!("{file} {parent}\n"))
    }

    /// The tree of `commit`, which the clone holds.
    pub fn tree_of(&self, commit: &str) -> String {
        let tree = format!("{commit}^{{tree}}");
        self.remote.git_in(&self.clone, &["rev-parse", "--verify", &tree])
    }

    /// Passing receipts for `verify`'s vectors, run against `commit`'s tree. Synthetic: they claim the
    /// `input-bound` assurance, so that a test can exercise what comes after it.
    pub fn passed(&self, verify: &[Vec<String>], commit: &str) -> Vec<FeedbackVerifyReceipt> {
        let tree = self.tree_of(commit);
        let passed = verify.iter().map(|argv| FeedbackVerifyReceipt {
            argv: argv.clone(),
            tree: tree.clone(),
            exit_code: 0,
            assurance: Some(FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE.to_owned()),
            inputs: Some(digest("9")),
        });
        passed.collect()
    }

    /// The batch sealed on the branch's head, for `enrolled()`.
    pub fn batch(&self) -> FeedbackBatch {
        FeedbackBatch {
            batch_id: digest("b"),
            lane: lane(),
            sequence: 1,
            head_sha: self.head.clone(),
            binding_id: "fb_1".to_owned(),
            binding_revision: 1,
            profile_digest: digest("d"),
            rule_version: 1,
            events: vec![FeedbackBatchEvent {
                event_id: "fev_1".to_owned(),
                kind: FeedbackEventKind::Review,
                native_id: 5_000_001,
                content_digest: digest("e"),
            }],
            sealed_at: "2026-12-10T00:00:00Z".to_owned(),
        }
    }

    /// Push the candidate to the branch as someone else would.
    pub fn push_candidate(&self) {
        let refspec = format!("{}:{FEATURE}", self.candidate);
        let args = ["push", "-q", &self.remote.url, &refspec];
        self.remote.git_in(&self.clone, &args);
    }

    /// The branch's own remote as the binding names it.
    pub fn target(&self) -> GitPushTarget {
        self.target_under(|granted| Some(granted))
    }

    /// The same, with the authority `now` makes of the granted one at each read.
    pub fn target_under(
        &self,
        now: impl Fn(FeedbackPushAuthority) -> Option<FeedbackPushAuthority> + 'static,
    ) -> GitPushTarget {
        push_target(&self.remote.url, &self.objects_dir, now)
    }
}

/// A commit in `clone` on top of `parent` that writes `file`.
pub fn commit_in(remote: &BareRemote, clone: &Path, parent: &str, file: &str, content: &str) -> String {
    remote.git_in(clone, &["checkout", "-q", "--detach", parent]);
    let path = clone.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
    commit_file(remote, clone, file)
}

/// Commit `file` as it is in `clone`'s working tree.
pub fn commit_file(remote: &BareRemote, clone: &Path, file: &str) -> String {
    remote.git_in(clone, &["add", "--", file]);
    remote.git_in(clone, &["commit", "-q", "-m", &format!("edit {file}")]);
    remote.git_in(clone, &["rev-parse", "HEAD"])
}

pub fn lane() -> FeedbackLaneKey {
    FeedbackLaneKey {
        workspace_id: "ws".to_owned(),
        repository_id: 42,
        pr_number: 7,
    }
}

/// The binding of repository 42, at revision 1.
pub fn enrolled() -> FeedbackBinding {
    FeedbackBinding {
        binding_id: "fb_1".to_owned(),
        revision: 1,
        repository_id: 42,
        workspace_id: "ws".to_owned(),
        reviewers: vec![FeedbackBindingReviewers {
            id: 5001,
            login: "cal".to_owned(),
        }],
        principal: None,
        ..binding()
    }
}

/// `PublishFixture`'s pull request, as the provider reports it.
pub fn pull_request() -> FeedbackPullRequestFacts {
    FeedbackPullRequestFacts {
        repository_id: 42,
        pr_number: 7,
        pr_node_id: "PR_7".to_owned(),
        state: GitHubPullRequestState::Open,
        draft: false,
        head_repository_id: Some(42),
        head_branch: "feature".to_owned(),
        default_branch: "main".to_owned(),
        label_ids: vec![],
    }
}

pub fn push_intent(expected_head: &str, candidate: &str, effect_id: &str) -> FeedbackPushIntent {
    FeedbackPushIntent {
        effect_id: effect_id.to_owned(),
        batch_id: format!("sha256:{}", "b".repeat(64)),
        run_id: "run-1".to_owned(),
        lane: lane(),
        created_at: "2026-12-10T00:00:00.000Z".to_owned(),
        r#ref: FEATURE.to_owned(),
        expected_head: expected_head.to_owned(),
        candidate: candidate.to_owned(),
    }
}

/// The authority the binding of `PublishFixture` grants: repository 42, revision 1, its branch.
pub fn granted_authority(remote_url: &str) -> FeedbackPushAuthority {
    FeedbackPushAuthority {
        repository_id: 42,
        binding_revision: 1,
        remote_url: remote_url.to_owned(),
        r#ref: Some(FEATURE.to_owned()),
        refusal: None,
    }
}

/// A push target under binding revision 1, with the authority `now` makes of the granted one.
pub fn push_target(
    remote_url: &str,
    objects_dir: &str,
    now: impl Fn(FeedbackPushAuthority) -> Option<FeedbackPushAuthority> + 'static,
) -> GitPushTarget {
    let granted = granted_authority(remote_url);
    GitPushTarget {
        objects_dir: objects_dir.to_owned(),
        binding_revision: 1,
        authority: Rc::new(move |_| {
            let now = now(granted.clone());
            Box::pin(async move { Ok(now) })
        }),
        credential: None,
    }
}

/// `change`, from the second time on.
pub fn from_the_second_read<T>(change: impl Fn(T) -> T) -> impl Fn(T) -> Option<T> {
    let reads = Cell::new(0);
    move |granted| {
        reads.set(reads.get() + 1);
        Some(if reads.get() == 1 { granted } else { change(granted) })
    }
}

pub fn memory_inbox() -> Rc<InMemoryDurableInbox<orrery_store::FeedbackEffectRecord>> {
    Rc::new(InMemoryDurableInbox::new(feedback_effect_record_schema, None))
}

pub fn memory_outbox() -> FeedbackEffectOutbox {
    EffectOutbox::new(memory_inbox())
}

type Before = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Option<GitResult>>>;
type After = Rc<dyn Fn(&str, GitResult) -> GitResult>;

/// A runner that records every call and lets a test act before or after a git subcommand.
#[derive(Default)]
pub struct SpyGit {
    pub calls: RefCell<Vec<GitInvocation>>,
    before: RefCell<Option<Before>>,
    after: RefCell<Option<After>>,
}

impl SpyGit {
    pub fn new() -> Rc<Self> {
        Rc::default()
    }

    /// Run `hook` with the subcommand before git starts. A result it gives is the answer, and git
    /// does not run.
    pub fn before(&self, hook: impl Fn(String) -> LocalBoxFuture<'static, Option<GitResult>> + 'static) {
        *self.before.borrow_mut() = Some(Rc::new(hook));
    }

    /// Change what git answered.
    pub fn after(&self, hook: impl Fn(&str, GitResult) -> GitResult + 'static) {
        *self.after.borrow_mut() = Some(Rc::new(hook));
    }

    pub fn runner(self: &Rc<Self>) -> GitRunner {
        let spy = self.clone();
        Rc::new(move |call| {
            let spy = spy.clone();
            Box::pin(async move {
                spy.calls.borrow_mut().push(call.clone());
                let subcommand = call.args[0].clone();
                let before = spy.before.borrow().clone();
                if let Some(before) = before
                    && let Some(answer) = before(subcommand.clone()).await
                {
                    return answer;
                }
                let result = spawn_git()(call).await;
                let after = spy.after.borrow().clone();
                match after {
                    Some(after) => after(&subcommand, result),
                    None => result,
                }
            })
        })
    }

    pub fn count(&self, subcommand: &str) -> usize {
        self.subcommands().iter().filter(|name| *name == subcommand).count()
    }

    pub fn subcommands(&self) -> Vec<String> {
        self.calls.borrow().iter().map(|call| call.args[0].clone()).collect()
    }
}
