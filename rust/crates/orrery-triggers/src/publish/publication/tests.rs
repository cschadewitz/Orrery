//! packages/engine/test/feedback-publication.test.ts: end to end against a real bare remote and a
//! scripted comment provider. Gates, push and summary comment once each; a lane completes only when
//! every effect is settled; calling again (the sweep) publishes nothing twice.

use std::cell::{Cell, RefCell};

use orrery_base::{OrreryError, system_clock};
use orrery_model::{FeedbackBindingState, FeedbackEffectOutcomeKind, FeedbackEffectOutcomePush, FeedbackEventKind};
use orrery_store::InboxWriteOptions;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::*;
use crate::publish::comment_publisher::{
    CommentCreateResult, CommentListResult, CommentTarget, FeedbackItemStatus, ListedComment,
};
use crate::publish::effect_tag::{EffectTagScope, verified_effect};
use crate::publish::gates::FeedbackRunCandidate;
use crate::publish::git_publisher::GitResult;
use crate::testing::lanes::digest;
use crate::testing::publishing::{OUTBOX, PublishFixture, SpyGit, enrolled, memory_outbox, pull_request, push_intent};

use FeedbackReasonCode as Reason;

const KEY: [u8; 32] = [5; 32];
const PUBLISHER: i64 = 6002;

type TokenReader = Rc<dyn Fn(&Source) -> Option<String>>;

/// The daemon around the publication.
struct Source {
    evidence: Option<FeedbackRunEvidence>,
    /// The binding as stored now: a test may disable, replace or remove it mid-publication.
    binding: RefCell<Option<FeedbackBinding>>,
    login: Cell<&'static str>,
    secrets: Result<Vec<String>>,
    secret_reads: Cell<usize>,
    /// The publish token for git; the stored binding may be changed while it is read.
    token: Option<TokenReader>,
    place: FeedbackPushPlace,
}

#[async_trait(?Send)]
impl FeedbackPublicationSource for Source {
    async fn binding(&self, _binding_id: &str) -> Result<Option<FeedbackBinding>> {
        Ok(self.binding.borrow().clone())
    }

    async fn profile_digest(&self, _binding: &FeedbackBinding) -> Result<String> {
        Ok(digest("d"))
    }

    async fn evidence(&self, _run_id: &str, _batch: &FeedbackBatch) -> Result<Option<FeedbackRunEvidence>> {
        Ok(self.evidence.clone())
    }

    async fn pull_request(&self, _repository_id: i64, _pr_number: i64) -> Result<FeedbackPullRequestFacts> {
        Ok(pull_request())
    }

    async fn reviewers(&self, _batch: &FeedbackBatch) -> Result<Vec<FeedbackCommentReviewer>> {
        Ok(vec![FeedbackCommentReviewer {
            id: 5001,
            login: self.login.get().to_owned(),
        }])
    }

    async fn secret_values(&self) -> Result<Vec<String>> {
        self.secret_reads.set(self.secret_reads.get() + 1);
        self.secrets.clone()
    }

    async fn publisher_token(&self, _binding: &FeedbackBinding, _remote_url: &str) -> Result<Option<String>> {
        Ok(self.token.clone().and_then(|token| token(self)))
    }

    async fn publisher_account_id(&self, _binding: &FeedbackBinding) -> Result<i64> {
        Ok(PUBLISHER)
    }

    async fn push_target(&self, _binding: &FeedbackBinding, _run_id: &str) -> Result<FeedbackPushPlace> {
        Ok(self.place.clone())
    }
}

/// The pull request's conversation. An answer to a post may be lost.
#[derive(Default)]
struct Comments {
    posted: RefCell<Vec<ListedComment>>,
    lose_next: Cell<bool>,
    lists: Cell<usize>,
}

impl Comments {
    fn bodies(&self) -> Vec<String> {
        self.posted
            .borrow()
            .iter()
            .map(|comment| comment.body.clone())
            .collect()
    }

    /// The one comment's text.
    fn body(&self) -> String {
        let [body] = <[String; 1]>::try_from(self.bodies()).unwrap();
        body
    }
}

#[async_trait(?Send)]
impl FeedbackCommentPort for Comments {
    async fn create(&self, _target: CommentTarget, body: &str) -> Result<CommentCreateResult> {
        let mut posted = self.posted.borrow_mut();
        let id = posted.len() as i64 + 1;
        posted.push(ListedComment {
            id,
            body: body.to_owned(),
            author_id: Some(PUBLISHER),
        });
        Ok(if self.lose_next.take() {
            CommentCreateResult::Unknown
        } else {
            CommentCreateResult::Created { comment_id: id }
        })
    }

    async fn list(&self, _target: CommentTarget) -> Result<CommentListResult> {
        self.lists.set(self.lists.get() + 1);
        Ok(CommentListResult::Listed {
            comments: self.posted.borrow().clone(),
            complete: true,
        })
    }
}

/// How a test's publication differs from the one that passes.
#[derive(Default)]
struct Setup {
    evidence: Option<fn(&PublishFixture) -> Option<FeedbackRunEvidence>>,
    unreadable_secrets: bool,
    /// The push remote the binding names (the fixture's `file:` one by default).
    remote_url: Option<&'static str>,
    token: Option<TokenReader>,
    /// What runs git, given the spy that runs it otherwise.
    git: Option<fn(&PublishFixture, GitRunner) -> GitRunner>,
}

struct World {
    f: PublishFixture,
    outbox: FeedbackEffectOutbox,
    publication: FeedbackPublication,
    comments: Rc<Comments>,
    source: Rc<Source>,
    spy: Rc<SpyGit>,
    end: FeedbackRunEnd,
    _scratch: TempDir,
}

fn item(status: FeedbackItemStatus, note: &str) -> FeedbackCommentItem {
    FeedbackCommentItem {
        kind: FeedbackEventKind::Review,
        native_id: 5_000_001,
        status,
        note: Some(note.to_owned()).filter(|note| !note.is_empty()),
    }
}

/// Evidence whose one check passed on `commit`, the candidate, from bound inputs.
fn bound(f: &PublishFixture, commit: &str) -> FeedbackRunEvidence {
    FeedbackRunEvidence {
        publication: FeedbackPublicationEvidence {
            verify: f.passed(&enrolled().verify, commit),
            candidate: Some(FeedbackRunCandidate {
                commit: commit.to_owned(),
                parent: f.head.clone(),
            }),
            inputs_bound: true,
        },
        verify_labels: vec!["test".to_owned()],
        items: vec![item(FeedbackItemStatus::Addressed, "done")],
        candidate_reason: None,
    }
}

/// The checkout path's evidence for exactly the candidate: passing, but provisional.
fn provisional(f: &PublishFixture) -> FeedbackRunEvidence {
    let mut evidence = bound(f, &f.candidate);
    evidence.publication.inputs_bound = false;
    evidence.publication.verify[0].assurance = Some("provisional".to_owned());
    evidence
}

/// A run whose verification failed, on a head it left as it was.
fn failed(f: &PublishFixture, inputs_bound: bool, note: &str) -> FeedbackRunEvidence {
    let mut evidence = bound(f, &f.head);
    evidence.publication.candidate = None;
    evidence.publication.inputs_bound = inputs_bound;
    evidence.publication.verify[0].exit_code = 1;
    evidence.items = vec![item(FeedbackItemStatus::Unaddressed, note)];
    evidence
}

impl World {
    fn new() -> Self {
        World::with(Setup::default())
    }

    fn of(evidence: fn(&PublishFixture) -> Option<FeedbackRunEvidence>) -> Self {
        World::with(Setup {
            evidence: Some(evidence),
            ..Setup::default()
        })
    }

    fn with(setup: Setup) -> Self {
        let f = PublishFixture::new();
        let scratch = TempDir::with_prefix("orrery-publication-").unwrap();
        let evidence = match setup.evidence {
            Some(evidence) => evidence(&f),
            None => Some(bound(&f, &f.candidate)),
        };
        let source = Rc::new(Source {
            evidence,
            binding: RefCell::new(Some(enrolled())),
            login: Cell::new("cal"),
            secrets: if setup.unreadable_secrets {
                Err(OrreryError::plain("a secret file that cannot be read"))
            } else {
                Ok(vec!["a-secret-value-nobody-wrote".to_owned()])
            },
            secret_reads: Cell::default(),
            token: setup.token,
            place: FeedbackPushPlace {
                remote_url: setup.remote_url.unwrap_or(&f.remote.url).to_owned(),
                objects_dir: f.objects_dir.clone(),
            },
        });
        let comments = Rc::new(Comments::default());
        let outbox = memory_outbox();
        let spy = SpyGit::new();
        let git = match setup.git {
            Some(git) => git(&f, spy.runner()),
            None => spy.runner(),
        };
        let publication = FeedbackPublication::new(FeedbackPublicationOptions {
            outbox: outbox.clone(),
            outbox_id: OUTBOX.to_owned(),
            source: source.clone(),
            comments: comments.clone(),
            effect_key: KEY.to_vec(),
            scratch_root: scratch.path().to_str().unwrap().to_owned(),
            write_options: None,
            git,
            gates: FeedbackGateLimits::default(),
            clock: system_clock(),
        });
        World {
            end: FeedbackRunEnd {
                batch: f.batch(),
                run_id: "run-1".to_owned(),
                status: FeedbackRunEndStatus::Completed,
            },
            f,
            outbox,
            publication,
            comments,
            source,
            spy,
            _scratch: scratch,
        }
    }

    async fn publish(&self) -> FeedbackPublicationResult {
        self.publication.publish(self.end.clone()).await.unwrap()
    }

    fn ids(&self) -> FeedbackEffectIds {
        feedback_effect_ids(&self.end.batch.batch_id)
    }

    fn feature(&self) -> String {
        self.f.feature().unwrap()
    }

    /// The effects in the outbox: whether each is a push, and its state.
    async fn effects(&self) -> Vec<(&'static str, EffectState)> {
        let views = self.outbox.list(OUTBOX).await.unwrap().into_iter();
        let kind = |intent: &FeedbackEffectIntent| match intent {
            FeedbackEffectIntent::Push(_) => "push",
            FeedbackEffectIntent::Comment(_) => "comment",
        };
        views.map(|view| (kind(&view.intent), view.state)).collect()
    }

    fn disable(&self) {
        self.source.binding.replace(Some(FeedbackBinding {
            revision: 2,
            state: FeedbackBindingState::Disabled,
            ..enrolled()
        }));
    }

    async fn open_batches(&self) -> Vec<FeedbackOpenBatch> {
        self.publication.open_batches().await.unwrap()
    }

    fn is_open(&self) -> Vec<FeedbackOpenBatch> {
        vec![FeedbackOpenBatch {
            batch_id: self.end.batch.batch_id.clone(),
            run_id: "run-1".to_owned(),
        }]
    }

    /// A push intent for this batch left in the outbox (a crash after `record_intent`), synthetic.
    async fn open_push(&self, is_uncertain: bool) {
        let intent = push_intent(&self.f.head, &self.f.candidate, &self.ids().push);
        let uncertain = FeedbackEffectOutcomePush {
            effect_id: intent.effect_id.clone(),
            outcome: FeedbackEffectOutcomeKind::Uncertain,
            reason: Some(Reason::EffectUncertain),
            at: "2026-12-10T00:00:01Z".to_owned(),
            remote_head: None,
        };
        let options = InboxWriteOptions::default;
        self.outbox
            .record_intent(OUTBOX, intent.into(), options())
            .await
            .unwrap();
        if is_uncertain {
            self.outbox
                .record_outcome(OUTBOX, uncertain.into(), options())
                .await
                .unwrap();
        }
    }
}

/// The states of the push and the comment, and why one is held, refused or left open.
fn states(effect: Option<&PublishResult>) -> Option<(EffectState, Option<Reason>)> {
    effect.map(|effect| {
        let reason = effect.outcome.as_ref().and_then(FeedbackEffectOutcome::reason);
        (effect.state, effect.blocked.or(reason))
    })
}

#[track_caller]
fn assert_push(result: &FeedbackPublicationResult, complete: bool, state: EffectState, reason: Option<Reason>) {
    assert_eq!(result.complete, complete);
    assert_eq!(states(result.push.as_ref()), Some((state, reason)));
}

#[track_caller]
fn assert_comment(result: &FeedbackPublicationResult, state: EffectState) {
    assert_eq!(result.comment.as_ref().map(|comment| comment.state), Some(state));
}

/// A git that failed and printed nothing.
fn lost(mut result: GitResult) -> GitResult {
    result.code = Some(128);
    result
}

const SUCCESS: EffectState = EffectState::Success;
const HELD: EffectState = EffectState::Held;
const PENDING: EffectState = EffectState::Pending;
const UNCERTAIN: EffectState = EffectState::Uncertain;

#[tokio::test(flavor = "local")]
async fn pushes_the_candidate_then_posts_one_comment_that_says_so_and_again_publishes_nothing_twice() {
    let t = World::new();
    let result = t.publish().await;
    assert_push(&result, true, SUCCESS, None);
    assert_comment(&result, SUCCESS);
    assert_eq!(result.reason, None);
    assert_eq!(t.feature(), t.f.candidate);
    let body = t.comments.body();
    assert!(body.contains(&format!("Pushed `{}` to `feature`.", t.f.candidate)));
    assert!(body.contains("Verification: test passed."));
    assert!(body.starts_with("@cal "));
    let scope = EffectTagScope {
        repository_id: 42,
        pr_number: 7,
    };
    assert_eq!(verified_effect(&KEY, scope, &body).unwrap(), Some(t.ids().comment));

    let pushes = t.spy.count("push");
    assert!(t.publish().await.complete);
    assert_eq!(t.spy.count("push"), pushes);
    assert_eq!(t.comments.bodies().len(), 1);
    assert_eq!(t.effects().await, [("push", SUCCESS), ("comment", SUCCESS)]);
    assert_eq!(t.open_batches().await, []);
}

#[tokio::test(flavor = "local")]
async fn holds_the_push_when_the_binding_changes_while_the_publish_token_is_read_and_git_never_pushes() {
    // A network remote, reached as the fixture's bare one: the token is asked for only there.
    const HTTPS: &str = "https://github.test/acme/widgets.git";
    let asked = Rc::new(Cell::new(0));
    let asking = asked.clone();
    let t = World::with(Setup {
        remote_url: Some(HTTPS),
        token: Some(Rc::new(move |source| {
            asking.set(asking.get() + 1);
            // An update lands while the secret is read: the push was authorized under revision 1.
            source.binding.replace(Some(FeedbackBinding {
                revision: 2,
                ..enrolled()
            }));
            Some("token-read-under-revision-1".to_owned())
        })),
        git: Some(|f, git| {
            let remote = f.remote.url.clone();
            Rc::new(move |mut call| {
                for value in call.env.values_mut().filter(|value| *value == HTTPS) {
                    remote.clone_into(value);
                }
                git(call)
            })
        }),
        ..Setup::default()
    });
    let result = t.publish().await;
    assert_eq!(asked.get(), 1);
    assert_eq!(
        states(result.push.as_ref()),
        Some((HELD, Some(Reason::BindingNotCurrent)))
    );
    assert_eq!(t.spy.count("push"), 0);
    assert!(t.spy.calls.borrow().iter().all(|call| call.credential.is_none()));
    assert_eq!(t.feature(), t.f.head);
    assert_eq!(t.comments.bodies().len(), 0);
}

#[tokio::test(flavor = "local")]
async fn holds_a_candidate_a_gate_refuses_pushes_nothing_and_says_why_in_the_comment() {
    let t = World::of(|f| Some(bound(f, &f.commit(&f.head, ".github/workflows/ci.yml"))));
    let result = t.publish().await;
    assert_push(&result, true, HELD, Some(Reason::ProtectedPath));
    assert_eq!(result.reason, Some(Reason::ProtectedPath));
    assert_eq!(t.feature(), t.f.head);
    let body = t.comments.body();
    assert!(body.contains("No commit was pushed (`protected-path`)."));
    assert_eq!(t.effects().await[0], ("push", HELD));
}

#[tokio::test(flavor = "local")]
async fn holds_a_candidate_whose_receipts_are_only_provisional_even_with_bound_inputs_claimed() {
    let t = World::of(|f| {
        let mut evidence = provisional(f);
        // Even a reader that claimed bound inputs: the receipts themselves say provisional.
        evidence.publication.inputs_bound = true;
        Some(evidence)
    });
    let result = t.publish().await;
    assert_push(&result, true, HELD, Some(Reason::VerifyFailed));
    assert_eq!(t.feature(), t.f.head);
    let body = t.comments.body();
    assert!(body.contains("No commit was pushed (`verify-failed`)."));
    assert_eq!(t.effects().await[0], ("push", HELD));
}

#[tokio::test(flavor = "local")]
async fn holds_a_provisional_candidate_with_a_comment_that_claims_no_verification() {
    let t = World::with(Setup {
        evidence: Some(|f| Some(provisional(f))),
        // A held push opens no secret: an unreadable one does not stop the hold being recorded.
        unreadable_secrets: true,
        ..Setup::default()
    });
    let result = t.publish().await;
    assert_push(&result, true, HELD, Some(Reason::VerifyProvisional));
    assert_comment(&result, SUCCESS);
    assert_eq!(result.reason, Some(Reason::VerifyProvisional));
    assert_eq!(t.spy.count("push"), 0);
    assert_eq!(t.feature(), t.f.head);
    // The held push is what raises the Attention item, with its reason.
    let held = t.outbox.get(OUTBOX, &t.ids().push).await.unwrap().unwrap();
    assert_eq!(held.outcome.unwrap().reason(), Some(Reason::VerifyProvisional));
    let body = t.comments.body();
    assert!(body.contains("No commit was pushed (`verify-provisional`)."));
    assert!(!body.contains("Verification") && !body.contains("passed"));
    assert_eq!(t.source.secret_reads.get(), 0);
}

#[tokio::test(flavor = "local")]
async fn holds_a_push_that_passed_every_other_gate_when_the_secret_values_cannot_be_read() {
    let t = World::with(Setup {
        unreadable_secrets: true,
        ..Setup::default()
    });
    let result = t.publish().await;
    assert_push(&result, true, HELD, Some(Reason::SecretInDiff));
    assert_eq!(result.reason, Some(Reason::SecretInDiff));
    assert_eq!(t.source.secret_reads.get(), 1);
    assert_eq!(t.feature(), t.f.head);
    assert_eq!(t.effects().await[0], ("push", HELD));
}

#[tokio::test(flavor = "local")]
async fn comments_without_a_push_when_verification_failed() {
    let t = World::of(|f| Some(failed(f, true, "tests fail")));
    let result = t.publish().await;
    assert_eq!((result.complete, result.reason), (true, Some(Reason::VerifyFailed)));
    let body = t.comments.body();
    assert!(body.contains("No commit was pushed (`verify-failed`)."));
    assert!(body.contains("test failed"));
    assert_eq!(t.effects().await, [("comment", SUCCESS)]);
}

#[tokio::test(flavor = "local")]
async fn publishes_nothing_for_a_run_that_did_not_complete() {
    let mut t = World::new();
    t.end.status = FeedbackRunEndStatus::Interrupted;
    let expected = FeedbackPublicationResult {
        complete: true,
        reason: Some(Reason::RunInterrupted),
        ..FeedbackPublicationResult::default()
    };
    assert_eq!(t.publish().await, expected);
    assert_eq!(t.comments.bodies().len(), 0);
    assert_eq!(t.effects().await, []);
}

#[tokio::test(flavor = "local")]
async fn keeps_the_lane_open_while_the_push_is_uncertain_and_comments_only_after_it_settles() {
    let t = World::new();
    let is_down = Rc::new(Cell::new(true));
    let down = is_down.clone();
    t.spy.after(move |subcommand, result| {
        if down.get() && (subcommand == "push" || subcommand == "ls-remote") {
            lost(result)
        } else {
            result
        }
    });
    let result = t.publish().await;
    assert!(!result.complete);
    assert_eq!(result.push.unwrap().state, UNCERTAIN);
    assert_eq!(t.comments.bodies().len(), 0);
    assert_eq!(t.open_batches().await, t.is_open());
    // The push did land (the answer was lost); the sweep reads it and goes on to the comment.
    assert_eq!(t.feature(), t.f.candidate);
    is_down.set(false);
    let result = t.publish().await;
    assert_push(&result, true, SUCCESS, None);
    assert_eq!(t.comments.bodies().len(), 1);
    assert_eq!(t.spy.count("push"), 1);
}

#[tokio::test(flavor = "local")]
async fn reports_a_branch_that_moved_under_the_push_without_overwriting_it() {
    let t = Rc::new(World::new());
    let moved = Rc::new(RefCell::new(None));
    let (world, moving) = (Rc::downgrade(&t), moved.clone());
    t.spy.before(move |subcommand| {
        if subcommand == "push" && moving.borrow().is_none() {
            let world = world.upgrade().unwrap();
            let theirs = world.f.remote.commit("feature", &[("theirs.txt", Some("x\n"))]);
            moving.replace(Some(theirs));
        }
        Box::pin(async { None })
    });
    let result = t.publish().await;
    assert_push(&result, true, EffectState::Failed, Some(Reason::HeadMoved));
    assert_eq!(result.reason, Some(Reason::HeadMoved));
    assert_eq!(Some(t.feature()), *moved.borrow());
    let body = t.comments.body();
    assert!(body.contains("No commit was pushed (`head-moved`)."));
}

// ------------------------------------------------------------------ a comment whose answer was lost

/// A publication whose push settled and whose comment's answer was lost.
async fn with_a_lost_comment() -> World {
    let t = World::new();
    t.comments.lose_next.set(true);
    let result = t.publish().await;
    assert!(!result.complete);
    assert_comment(&result, UNCERTAIN);
    assert_eq!(t.comments.bodies().len(), 1);
    t
}

#[tokio::test(flavor = "local")]
async fn settles_a_comment_whose_answer_was_lost_by_its_own_tagged_comment_never_posting_twice() {
    let t = with_a_lost_comment().await;
    let result = t.publish().await;
    assert!(result.complete);
    assert_comment(&result, SUCCESS);
    assert_eq!(t.comments.bodies().len(), 1);
}

#[tokio::test(flavor = "local")]
async fn settles_a_lost_comment_by_its_stored_intent_once_the_render_has_changed_posting_nothing_again() {
    let t = with_a_lost_comment().await;
    // The reviewer's login changed: today's render is not the stored intent's body.
    t.source.login.set("cal-renamed");
    let result = t.publish().await;
    assert!(result.complete);
    let Some(FeedbackEffectOutcome::Comment(outcome)) = result.comment.unwrap().outcome else {
        panic!("not a comment's outcome");
    };
    assert_eq!(outcome.comment_id, Some(1));
    assert!(t.comments.body().starts_with("@cal "));
    // Settled once: a later call returns the outcome and neither lists nor posts.
    let read = t.comments.lists.get();
    let result = t.publish().await;
    assert!(result.complete);
    assert_comment(&result, SUCCESS);
    assert_eq!(t.comments.lists.get(), read);
    assert_eq!(t.comments.bodies().len(), 1);
    assert_eq!(t.effects().await[1], ("comment", SUCCESS));
}

#[tokio::test(flavor = "local")]
async fn leaves_a_lost_comment_uncertain_when_it_is_not_listed_whether_the_render_changed_or_not() {
    for login in ["cal", "cal-renamed"] {
        let t = with_a_lost_comment().await;
        // The lost post did not land after all; the provider cannot say so.
        t.comments.posted.borrow_mut().clear();
        t.source.login.set(login);
        let result = t.publish().await;
        assert!(!result.complete);
        assert_comment(&result, UNCERTAIN);
        assert_eq!(t.comments.bodies().len(), 0);
    }
}

#[tokio::test(flavor = "local")]
async fn does_not_settle_a_changed_render_comment_by_a_copy_under_another_account() {
    let t = with_a_lost_comment().await;
    t.comments.posted.borrow_mut()[0].author_id = Some(9999);
    t.source.login.set("cal-renamed");
    let result = t.publish().await;
    assert!(!result.complete);
    assert_comment(&result, UNCERTAIN);
    assert_eq!(t.comments.bodies().len(), 1);
}

// ------------------------------------------------------------------ the authority after the intent

#[tokio::test(flavor = "local")]
async fn reconciles_an_uncertain_push_read_only_once_the_binding_was_disabled() {
    let t = World::new();
    let is_down = Rc::new(Cell::new(true));
    let down = is_down.clone();
    t.spy.after(move |subcommand, result| {
        if down.get() && subcommand == "ls-remote" {
            lost(result)
        } else {
            result
        }
    });
    // Every push is lost before it reaches the remote, and the remote cannot be read at first.
    t.spy.before(|subcommand| {
        let answer = (subcommand == "push").then(|| GitResult {
            code: Some(128),
            stdout: String::new(),
            raw: vec![],
            truncated: false,
            stderr: String::new(),
            timed_out: false,
        });
        Box::pin(async move { answer })
    });
    let result = t.publish().await;
    assert!(!result.complete);
    assert_eq!(result.push.unwrap().state, UNCERTAIN);
    assert_eq!(t.spy.count("push"), 1);
    t.disable();
    is_down.set(false);
    // The remote still names the head: not applied, and not retried without authority.
    let result = t.publish().await;
    assert_push(&result, false, UNCERTAIN, Some(Reason::BindingNotCurrent));
    assert_eq!(result.push.unwrap().blocked, Some(Reason::BindingNotCurrent));
    assert_eq!(t.spy.count("ls-remote"), 2);
    assert_eq!(t.spy.count("push"), 1);
    assert_eq!(t.feature(), t.f.head);
    assert_eq!(t.comments.bodies().len(), 0);
    // Enabled again at the batch's revision: the authority allows exactly this push now.
    t.source.binding.replace(Some(enrolled()));
    assert_eq!(t.publish().await.push.unwrap().state, UNCERTAIN);
    assert_eq!(t.spy.count("push"), 2);
}

/// What a run may say about its candidate that proves nothing: no report at all, or a report
/// without a candidate.
const LOST: [fn(&PublishFixture) -> Option<FeedbackRunEvidence>; 2] = [
    |_| None,
    |f| {
        let mut evidence = provisional(f);
        evidence.publication.candidate = None;
        Some(evidence)
    },
];

/// Two sweeps read the open push and leave it, saying why.
async fn assert_only_read(t: &World, state: EffectState, reason: Reason) {
    for _ in 0..2 {
        let result = t.publish().await;
        assert!(!result.complete);
        let push = result.push.unwrap();
        assert_eq!((push.state, push.blocked), (state, Some(reason)));
    }
    assert_eq!(t.spy.count("ls-remote"), 2);
    assert_eq!(t.spy.count("push"), 0);
    assert_eq!(t.feature(), t.f.head);
    // No summary saying nothing was pushed while that is unknown.
    assert_eq!(t.comments.bodies().len(), 0);
    assert_eq!(t.open_batches().await, t.is_open());
}

#[tokio::test(flavor = "local")]
async fn never_sends_an_open_push_whose_evidence_is_provisional_now() {
    for (is_uncertain, state) in [(false, PENDING), (true, UNCERTAIN)] {
        let t = World::of(|f| Some(provisional(f)));
        t.open_push(is_uncertain).await;
        // The remote still names the head (nothing was applied): a resend would be a new write.
        assert_only_read(&t, state, Reason::VerifyProvisional).await;
    }
}

#[tokio::test(flavor = "local")]
async fn reads_an_uncertain_push_read_only_when_the_report_or_its_candidate_is_missing() {
    for evidence in LOST {
        let t = World::of(evidence);
        t.open_push(true).await;
        assert_only_read(&t, UNCERTAIN, Reason::NoCandidate).await;
    }
}

/// Never sent, and the comment claims neither a push nor none (#454).
#[tokio::test(flavor = "local")]
async fn stops_an_open_push_for_a_person() {
    let t = World::of(|f| Some(provisional(f)));
    t.open_push(true).await;
    let (ids, key) = (t.ids(), &t.end.batch.lane);
    let stopped = t.publication.stop_effect(key, &ids.push).await.unwrap();
    let by_person = Some(Reason::SettledByPerson);
    assert!(matches!(stopped, FeedbackEffectOutcome::Push(_)), "{stopped:?}");
    assert_eq!(
        (stopped.outcome(), stopped.reason()),
        (FeedbackEffectOutcomeKind::Failed, by_person)
    );
    let asked_git = || t.spy.count("push") + t.spy.count("ls-remote");
    assert_eq!(asked_git(), 0);
    let result = t.publish().await;
    assert_push(&result, true, EffectState::Failed, by_person);
    assert_comment(&result, SUCCESS);
    assert_eq!(result.reason, by_person);
    assert_eq!(asked_git(), 0);
    let body = t.comments.body();
    assert!(
        body.contains("A push was stopped before Orrery could confirm it (`settled-by-person`)."),
        "{body}"
    );
    assert!(!body.contains("No commit was pushed"), "{body}");
    // A settled effect keeps its outcome, and one never recorded is refused.
    let comment = t.publication.stop_effect(key, &ids.comment).await.unwrap();
    assert_eq!(comment.outcome(), FeedbackEffectOutcomeKind::Success);
    let unknown = t.publication.stop_effect(key, "push-unknown").await.unwrap_err();
    assert!(unknown.is(ErrorCode::InboxInvalid), "{unknown}");
}

#[tokio::test(flavor = "local")]
async fn still_reports_an_earlier_push_that_did_land_by_reading_the_remote() {
    let t = World::of(|f| Some(provisional(f)));
    t.open_push(true).await;
    // Pushed before the crash; only the answer was lost.
    t.f.push_candidate();
    let result = t.publish().await;
    assert_push(&result, true, SUCCESS, None);
    let Some(FeedbackEffectOutcome::Push(outcome)) = result.push.unwrap().outcome else {
        panic!("not a push's outcome");
    };
    assert_eq!(outcome.remote_head, Some(t.f.candidate.clone()));
    assert_eq!(t.spy.count("push"), 0);
    assert_eq!(t.comments.bodies().len(), 1);
}

#[tokio::test(flavor = "local")]
async fn records_an_uncertain_push_that_did_land_when_the_report_or_its_candidate_is_missing() {
    for evidence in LOST {
        let t = World::of(evidence);
        t.open_push(true).await;
        t.f.push_candidate();
        let result = t.publish().await;
        assert_push(&result, true, SUCCESS, None);
        assert_eq!(result.reason, None);
        assert_eq!(t.spy.count("push"), 0);
        // It never says that nothing was pushed.
        assert!(!t.comments.bodies().concat().contains("No commit was pushed"));
    }
}

#[tokio::test(flavor = "local")]
async fn refuses_a_resend_when_the_evidence_names_another_candidate_even_if_it_passes() {
    let t = World::of(|f| Some(bound(f, &f.commit(&f.head, "other.txt"))));
    t.open_push(true).await;
    let push = t.publish().await.push.unwrap();
    assert_eq!((push.state, push.blocked), (UNCERTAIN, Some(Reason::CandidateMismatch)));
    assert_eq!(t.spy.count("push"), 0);
    assert_eq!(t.feature(), t.f.head);
}

#[tokio::test(flavor = "local")]
async fn reads_an_open_push_read_only_for_a_run_that_did_not_complete() {
    let mut t = World::new();
    t.end.status = FeedbackRunEndStatus::Interrupted;
    t.open_push(false).await;
    let result = t.publish().await;
    assert_push(&result, false, PENDING, Some(Reason::NoCandidate));
    assert_eq!(t.spy.count("push"), 0);
    assert_eq!(t.comments.bodies().len(), 0);
}

#[tokio::test(flavor = "local")]
async fn resends_once_the_current_evidence_for_exactly_that_candidate_is_input_bound() {
    let t = World::new();
    t.open_push(true).await;
    assert_push(&t.publish().await, true, SUCCESS, None);
    assert_eq!(t.spy.count("push"), 1);
    assert_eq!(t.feature(), t.f.candidate);
}

#[tokio::test(flavor = "local")]
async fn never_pushes_or_reads_for_an_open_push_once_the_binding_is_gone() {
    let t = World::new();
    t.spy.after(|subcommand, result| match subcommand {
        "push" | "ls-remote" => lost(result),
        _ => result,
    });
    assert_eq!(t.publish().await.push.unwrap().state, UNCERTAIN);
    let calls = t.spy.calls.borrow().len();
    t.source.binding.replace(None);
    let result = t.publish().await;
    assert!(!result.complete);
    let push = result.push.unwrap();
    assert_eq!((push.state, push.blocked), (UNCERTAIN, Some(Reason::BindingNotCurrent)));
    assert_eq!(t.spy.calls.borrow().len(), calls);
}

#[tokio::test(flavor = "local")]
async fn holds_the_push_and_the_comment_when_the_binding_is_replaced_between_the_gates_and_the_push() {
    let t = World::new();
    let (source, spy) = (t.source.clone(), Rc::downgrade(&t.spy));
    t.spy.before(move |subcommand| {
        // After the gates and the first authority read, before the push, the binding is re-enrolled.
        if subcommand == "update-ref" && spy.upgrade().unwrap().count("update-ref") == 3 {
            source.binding.replace(Some(FeedbackBinding {
                revision: 2,
                ..enrolled()
            }));
        }
        Box::pin(async { None })
    });
    let result = t.publish().await;
    assert_push(&result, true, HELD, Some(Reason::BindingNotCurrent));
    assert_eq!(t.spy.count("push"), 0);
    assert_eq!(t.feature(), t.f.head);
    // The comment is held too: the binding that authorized the batch is not the current one.
    assert_comment(&result, HELD);
    assert_eq!(t.comments.bodies().len(), 0);
}

#[tokio::test(flavor = "local")]
async fn holds_the_comment_on_the_no_candidate_path_when_the_binding_is_disabled() {
    let t = World::of(|f| Some(failed(f, false, "")));
    t.disable();
    let result = t.publish().await;
    assert!(result.complete);
    let held = Some((HELD, Some(Reason::BindingNotCurrent)));
    assert_eq!(states(result.comment.as_ref()), held);
    assert_eq!(t.comments.bodies().len(), 0);
    assert_eq!(t.effects().await, [("comment", HELD)]);
}
