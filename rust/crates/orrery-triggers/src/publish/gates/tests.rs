//! packages/engine/test/feedback-publication-gates.test.ts: real git objects, one passing candidate,
//! then each gate refused on its own with its reason, and a refusal held in the outbox with nothing
//! pushed.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{ErrorCode, OrreryError};
use orrery_store::{EffectState, InboxWriteOptions};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::*;
use crate::github::read_client::GitHubPullRequestState;
use crate::publish::git_publisher::{GitPublisher, GitPublisherOptions, spawn_git};
use crate::testing::lanes::digest;
#[cfg(unix)]
use crate::testing::publishing::commit_file;
use crate::testing::publishing::{
    OUTBOX, PublishFixture, SpyGit, commit_in, enrolled, memory_outbox, pull_request, push_intent,
};

use FeedbackReasonCode::*;

const SECRET: &str = "ghp_theDaemonsPublisherSecret42";

fn argv(words: &[&str]) -> FeedbackArgv {
    words.iter().map(|word| (*word).to_owned()).collect()
}

fn binding() -> FeedbackBinding {
    FeedbackBinding {
        verify: vec![argv(&["pnpm", "lint"]), argv(&["pnpm", "test"])],
        protected_paths: vec!["docs/secret-plans/**".to_owned()],
        ..enrolled()
    }
}

struct World {
    f: PublishFixture,
    scratch: TempDir,
}

/// `FeedbackGateInput` with its values owned, so that a test can change one of them.
#[derive(Clone)]
struct Given {
    intent: FeedbackPushIntent,
    batch: FeedbackBatch,
    binding: FeedbackBinding,
    profile_digest: String,
    pr: FeedbackPullRequestFacts,
    evidence: FeedbackPublicationEvidence,
}

impl Given {
    /// Its candidate, as the run recorded it on `parent`.
    fn on(mut self, parent: &str) -> Self {
        parent.clone_into(&mut self.evidence.candidate.as_mut().unwrap().parent);
        self
    }

    fn with(mut self, change: impl FnOnce(&mut Given)) -> Self {
        change(&mut self);
        self
    }
}

impl World {
    fn new() -> Self {
        World {
            f: PublishFixture::new(),
            scratch: TempDir::with_prefix("orrery-gates-").unwrap(),
        }
    }

    fn scratch_root(&self) -> &str {
        self.scratch.path().to_str().unwrap()
    }

    /// What passes for `candidate`, when its content does.
    fn given(&self, candidate: &str) -> Given {
        let binding = binding();
        Given {
            intent: push_intent(&self.f.head, candidate, "push-1"),
            batch: self.f.batch(),
            profile_digest: digest("d"),
            pr: pull_request(),
            evidence: FeedbackPublicationEvidence {
                verify: self.f.passed(&binding.verify, candidate),
                candidate: Some(FeedbackRunCandidate {
                    commit: candidate.to_owned(),
                    parent: self.f.head.clone(),
                }),
                inputs_bound: true,
            },
            binding,
        }
    }

    fn passing(&self) -> Given {
        self.given(&self.f.candidate)
    }

    /// The candidate that changes `file`.
    fn changing(&self, file: &str) -> Given {
        self.given(&self.f.commit(&self.f.head, file))
    }

    fn writing(&self, file: &str, content: &str) -> Given {
        let f = &self.f;
        self.given(&commit_in(&f.remote, &f.clone, &f.head, file, content))
    }

    async fn check<'a>(
        &'a self,
        given: &'a Given,
        limits: FeedbackGateLimits,
        git: GitRunner,
        secrets: FeedbackSecretReader<'a>,
    ) -> Option<FeedbackReasonCode> {
        let input = FeedbackGateInput {
            intent: &given.intent,
            batch: &given.batch,
            binding: &given.binding,
            profile_digest: &given.profile_digest,
            pr: &given.pr,
            evidence: &given.evidence,
            secrets,
            objects_dir: &self.f.objects_dir,
        };
        let options = FeedbackGateOptions {
            scratch_root: self.scratch_root(),
            git,
            limits,
        };
        check_feedback_publication_gates(&input, &options).await.unwrap()
    }

    async fn gate(&self, given: &Given) -> Option<FeedbackReasonCode> {
        self.gate_within(given, FeedbackGateLimits::default()).await
    }

    async fn gate_within(&self, given: &Given, limits: FeedbackGateLimits) -> Option<FeedbackReasonCode> {
        self.check(given, limits, spawn_git(), &secrets).await
    }

    /// The gates over receipts that `change` makes of the passing ones.
    async fn with_receipts(&self, change: impl FnOnce(&mut Vec<FeedbackVerifyReceipt>)) -> Option<FeedbackReasonCode> {
        let given = self.passing().with(|given| change(&mut given.evidence.verify));
        self.gate(&given).await
    }
}

type Values<'a> = LocalBoxFuture<'a, Result<Vec<String>>>;

fn secrets<'a>() -> Values<'a> {
    Box::pin(async { Ok(vec![SECRET.to_owned(), String::new()]) })
}

fn no_secrets<'a>() -> Values<'a> {
    Box::pin(async { Ok(vec![]) })
}

fn unreadable<'a>() -> Values<'a> {
    Box::pin(async { Err(OrreryError::plain("unreadable")) })
}

#[tokio::test(flavor = "local")]
async fn pass_a_tested_candidate_on_the_pull_requests_own_branch() {
    let t = World::new();
    assert_eq!(t.gate(&t.passing()).await, None);
}

#[tokio::test(flavor = "local")]
async fn hold_unless_each_approved_check_has_a_passing_receipt_by_its_exact_argv() {
    let t = World::new();
    // A failed check, a missing one, an extra one, two swapped, and two that ran something else.
    let changes: [fn(&mut Vec<FeedbackVerifyReceipt>); 6] = [
        |verify| verify[1].exit_code = 1,
        |verify| verify.truncate(1),
        |verify| {
            let extra = FeedbackVerifyReceipt {
                argv: argv(&["true"]),
                ..verify[1].clone()
            };
            verify.push(extra);
        },
        |verify| verify.reverse(),
        |verify| verify[1].argv = argv(&["pnpm", "test", "--", "--bail"]),
        |verify| verify[0].argv = argv(&["true"]),
    ];
    for change in changes {
        assert_eq!(t.with_receipts(change).await, Some(VerifyFailed));
    }
}

#[tokio::test(flavor = "local")]
async fn hold_receipts_whose_assurance_is_missing_unknown_or_provisional_even_when_every_check_passed() {
    let t = World::new();
    // What the checkout path records: provisional, which never authorizes publication.
    let provisional = |verify: &mut Vec<FeedbackVerifyReceipt>| {
        for receipt in verify {
            receipt.assurance = Some("provisional".to_owned());
        }
    };
    assert_eq!(t.with_receipts(provisional).await, Some(VerifyFailed));
    for assurance in [Some("provisional"), None, Some("Input-Bound"), Some("")] {
        let held = t
            .with_receipts(|verify| verify[1].assurance = assurance.map(str::to_owned))
            .await;
        assert_eq!(held, Some(VerifyFailed), "{assurance:?}");
    }
    // Nor one that does not name its inputs, or names other ones.
    for inputs in [None, Some(String::new()), Some(digest("8"))] {
        let held = t.with_receipts(|verify| verify[1].inputs = inputs).await;
        assert_eq!(held, Some(VerifyFailed));
    }
}

#[tokio::test(flavor = "local")]
async fn hold_a_candidate_whose_verify_inputs_are_not_bound_whatever_else_would_pass() {
    let t = World::new();
    let provisional = t.passing().with(|given| given.evidence.inputs_bound = false);
    assert_eq!(t.gate(&provisional).await, Some(VerifyProvisional));
    // A failed or unapproved check is still named as such first.
    let failed = provisional.with(|given| given.evidence.verify[1].exit_code = 1);
    assert_eq!(t.gate(&failed).await, Some(VerifyFailed));
}

#[tokio::test(flavor = "local")]
async fn hold_a_candidate_whose_content_is_not_what_was_verified() {
    let t = World::new();
    let other = t.f.commit(&t.f.head, "untested.txt");
    // The checks ran against another tree than the candidate's: a wrong candidate.
    let tree = t.f.tree_of(&other);
    assert_eq!(
        t.with_receipts(|verify| verify[1].tree = tree).await,
        Some(CandidateMismatch)
    );
    let tested = t.passing().evidence.verify;
    let untested = t.given(&other).with(|given| given.evidence.verify = tested);
    assert_eq!(t.gate(&untested).await, Some(CandidateMismatch));
}

#[tokio::test(flavor = "local")]
async fn hold_without_a_recorded_candidate_or_for_any_other_commit_or_head() {
    let t = World::new();
    let none = t.passing().with(|given| given.evidence.candidate = None);
    assert_eq!(t.gate(&none).await, Some(NoCandidate));
    // The intent names a commit the run did not record.
    let other = t.f.commit(&t.f.head, "other.txt");
    let unrecorded = t
        .passing()
        .with(|given| given.intent = push_intent(&t.f.head, &other, "push-1"));
    assert_eq!(t.gate(&unrecorded).await, Some(CandidateMismatch));
    // The run's candidate was made on another parent than the batch's head.
    let seed = &t.f.remote.seed;
    let on_seed = t.given(&t.f.commit(seed, "seeded.txt"));
    assert_eq!(t.gate(&on_seed.clone().on(seed)).await, Some(CandidateMismatch));
    // The record claims the head as parent, but git says otherwise.
    assert_eq!(t.gate(&on_seed).await, Some(CandidateMismatch));
    // A commit the source does not hold.
    let missing = t.passing().with(|given| {
        given.intent.candidate = "e".repeat(40);
        given.evidence.candidate.as_mut().unwrap().commit = "e".repeat(40);
    });
    assert_eq!(t.gate(&missing).await, Some(CandidateMismatch));
}

#[tokio::test(flavor = "local")]
async fn hold_a_push_to_anything_but_the_pull_requests_own_unprotected_head_branch() {
    let t = World::new();
    for branch in ["main", "other"] {
        let elsewhere = t
            .passing()
            .with(|given| given.intent.r#ref = format!("refs/heads/{branch}"));
        assert_eq!(t.gate(&elsewhere).await, Some(ProtectedRef), "{branch}");
    }
    let on_release = t.passing().with(|given| {
        given.intent.r#ref = "refs/heads/release/1.0".to_owned();
        given.pr.head_branch = "release/1.0".to_owned();
    });
    assert_eq!(t.gate(&on_release).await, Some(ProtectedRef));
}

#[tokio::test(flavor = "local")]
async fn hold_a_diff_that_touches_a_protected_path() {
    let t = World::new();
    for file in [
        ".github/workflows/ci.yml",
        ".GitHub/workflows/x.yml",
        "sub/orrery.config.yaml",
        ".orrery/feedback/out.md",
        "pkg/.gitattributes",
        "docs/secret-plans/a.md",
    ] {
        assert_eq!(t.gate(&t.changing(file)).await, Some(ProtectedPath), "{file}");
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "local")]
async fn hold_a_diff_that_makes_a_symbolic_link() {
    let t = World::new();
    t.f.remote
        .git_in(&t.f.clone, &["checkout", "-q", "--detach", &t.f.head]);
    std::os::unix::fs::symlink("/etc/passwd", t.f.clone.join("link")).unwrap();
    let linked = commit_file(&t.f.remote, &t.f.clone, "link");
    assert_eq!(t.gate(&t.given(&linked)).await, Some(ProtectedPath));
}

#[tokio::test(flavor = "local")]
async fn hold_a_diff_over_the_file_or_byte_bound() {
    let t = World::new();
    let big = t.writing("big.txt", &"x".repeat(10_000));
    let within = |max_files, max_bytes| FeedbackGateLimits {
        max_files,
        max_bytes,
        ..FeedbackGateLimits::default()
    };
    assert_eq!(t.gate_within(&big, within(300, 5_000)).await, Some(DiffTooLarge));
    assert_eq!(t.gate_within(&big, within(0, 1 << 22)).await, Some(DiffTooLarge));
    assert_eq!(t.gate_within(&big, within(300, 20_000)).await, None);
}

#[tokio::test(flavor = "local")]
async fn hold_a_diff_or_commit_that_carries_a_secrets_value() {
    let t = World::new();
    let in_file = t.writing("config.ts", &format!("export const token = \"{SECRET}\";\n"));
    assert_eq!(t.gate(&in_file).await, Some(SecretInDiff));
    let in_path = t.changing(&format!("notes/{SECRET}.txt"));
    assert_eq!(t.gate(&in_path).await, Some(SecretInDiff));
    let limits = FeedbackGateLimits::default();
    assert_eq!(t.check(&in_file, limits, spawn_git(), &no_secrets).await, None);
    // The values are read only for this gate; a read that fails holds the push.
    let held = t.check(&t.passing(), limits, spawn_git(), &unreadable).await;
    assert_eq!(held, Some(SecretInDiff));
}

#[tokio::test(flavor = "local")]
async fn read_no_secret_value_for_a_push_an_earlier_gate_holds() {
    let t = World::new();
    let reads = Cell::new(0);
    let counted = || {
        reads.set(reads.get() + 1);
        secrets()
    };
    let limits = FeedbackGateLimits::default();
    let provisional = t.passing().with(|given| given.evidence.inputs_bound = false);
    let held = t.check(&provisional, limits, spawn_git(), &counted).await;
    assert_eq!(held, Some(VerifyProvisional));
    let touched = t.changing(".github/workflows/x.yml");
    let held = t.check(&touched, limits, spawn_git(), &counted).await;
    assert_eq!(held, Some(ProtectedPath));
    assert_eq!(reads.get(), 0);
    assert_eq!(t.check(&t.passing(), limits, spawn_git(), &counted).await, None);
    assert_eq!(reads.get(), 1);
}

#[tokio::test(flavor = "local")]
async fn hold_when_the_binding_or_the_pull_request_is_no_longer_what_the_batch_was_made_for() {
    let t = World::new();
    let changes: [(fn(&mut Given), FeedbackReasonCode); 10] = [
        (
            |given| given.binding.state = FeedbackBindingState::Disabled,
            BindingNotCurrent,
        ),
        (
            |given| {
                given.binding.state = FeedbackBindingState::Suspended;
                given.binding.reason = Some(ProfileChanged);
            },
            BindingNotCurrent,
        ),
        (|given| given.profile_digest = digest("e"), BindingNotCurrent),
        (|given| given.binding.profile_digest = digest("e"), BindingNotCurrent),
        (|given| given.binding.binding_id = "fb_2".to_owned(), BindingNotCurrent),
        // A binding changed since the batch was sealed (another revision), even with the same digest.
        (|given| given.binding.revision = 4, BindingNotCurrent),
        (|given| given.pr.pr_number = 8, BindingNotCurrent),
        (|given| given.pr.state = GitHubPullRequestState::Closed, PrNotOpen),
        (|given| given.pr.draft = true, PrDraft),
        (|given| given.pr.head_repository_id = Some(99), PrFork),
    ];
    for (change, reason) in changes {
        assert_eq!(t.gate(&t.passing().with(change)).await, Some(reason));
    }
}

#[tokio::test(flavor = "local")]
async fn fails_closed_when_git_cannot_answer_whole() {
    let t = World::new();
    let limits = FeedbackGateLimits::default();
    let failing = SpyGit::new();
    failing.after(|subcommand, mut result| {
        if subcommand == "diff-tree" {
            result.code = Some(128);
        }
        result
    });
    let held = t.check(&t.passing(), limits, failing.runner(), &secrets).await;
    assert_eq!(held, Some(CandidateMismatch));

    let git = spawn_git();
    let truncating: GitRunner = Rc::new(move |call| {
        let is_blob = call.args[1] == "blob";
        let answer = git(call);
        Box::pin(async move {
            let mut result = answer.await;
            result.truncated |= is_blob;
            result
        })
    });
    let long = t.writing("long.txt", &"y".repeat(5_000));
    let held = t.check(&long, limits, truncating, &secrets).await;
    assert_eq!(held, Some(SecretInDiff));
}

#[test]
fn matches_protected_patterns_by_segment_case_insensitively() {
    assert!(FEEDBACK_PROTECTED_PATHS.contains(&".github/**"));
    for (path, pattern, expected) in [
        (".github", ".github/**", true),
        ("a/b/orrery.config.json", "**/orrery.config.json", true),
        ("orrery.config.json", "**/orrery.config.json", true),
        ("not.github/x", ".github/**", false),
        // Only letters that JavaScript joins count as the same: not a dotless i, nor a long s.
        (".gıthub/x", ".github/**", false),
        (".gitmoduleſ", ".gitmodules", false),
        ("src/a.ts", "src/*.ts", true),
        ("src/a/b.ts", "src/*.ts", false),
        // The rest is taken literally, and a pattern matches the whole path.
        ("src/a+b(1).ts", "SRC/?+?(1).ts", true),
        ("src/axb.ts", "src/a.b.ts", false),
        ("a/x/y/b", "a/**/b", true),
        ("a/b", "a/**/b", true),
        ("abc/d", "a**d", true),
        ("a\nb/.gitmodules", "**/.gitmodules", true),
    ] {
        assert_eq!(protected_path_matches(path, pattern), expected, "{path} {pattern}");
    }
}

#[tokio::test(flavor = "local")]
async fn holds_a_refused_candidate_in_the_outbox_and_pushes_nothing() {
    let t = World::new();
    let outbox = memory_outbox();
    let spy = SpyGit::new();
    let publisher = GitPublisher::new(GitPublisherOptions {
        git: spy.runner(),
        ..GitPublisherOptions::new(outbox.clone(), OUTBOX, t.scratch_root())
    });
    let reason = t.gate(&t.changing(".github/workflows/steal.yml")).await.unwrap();
    let intent = |id: &str| push_intent(&t.f.head, &t.f.candidate, id);
    let held = publisher.hold(&intent("push-held"), reason).await.unwrap();
    assert_eq!(held.state, EffectState::Held);
    assert_eq!(held.outcome.unwrap().reason(), Some(ProtectedPath));
    assert_eq!(spy.subcommands(), [""; 0]);
    let stored = outbox.get(OUTBOX, "push-held").await.unwrap().unwrap();
    assert_eq!(stored.state, EffectState::Held);
    // An intent already recorded and unsettled may have been pushed: it is not held blindly.
    let open = intent("push-open");
    outbox
        .record_intent(OUTBOX, open.clone().into(), InboxWriteOptions::default())
        .await
        .unwrap();
    let refused = publisher.hold(&open, ProtectedPath).await.unwrap_err();
    assert!(refused.is(ErrorCode::RevisionStale));
}
