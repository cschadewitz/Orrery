//! Publication of a finished feedback run (#1852, experimental flag `feedback-triggers`; design 9.1,
//! 9.3 to 9.5): the gates, then the push, then the summary comment, each once, through the outbox.
//!
//! `FeedbackPublication::publish` takes one batch whose run is terminal and moves its effects as far
//! as they can go now. It is idempotent: every effect id is derived from the batch id, every
//! intent replays, and a settled effect is returned as it is, so calling it again for the same
//! batch (after a crash, or from the reconcile sweep) never publishes twice.
//!
//! - A push already in the outbox for the batch is decided first, whatever the run's evidence says
//!   now (none, no candidate, another one, or a run that did not complete): it is reconciled by
//!   reading, sent again only as below, and until it settles the lane stays occupied and no
//!   comment is posted. Once settled, the comment (if any) reports it as it happened.
//! - A run that did not complete publishes nothing and posts nothing; the lane ends it.
//! - A completed run with a candidate: the gates decide. Passing, the push is published (C2);
//!   refused, the push is held with the gate's reason and nothing is sent.
//! - Without a candidate, or with failed verification, there is no push.
//! - A provisional candidate (`inputs_bound` false: see `feedback_run_evidence`) is held by the gates
//!   with `verify-provisional`, and the comment makes no verification claim: it lists no check as
//!   passed or failed.
//! - Then one summary comment, whatever happened to the push, but only once the push is settled:
//!   the comment says what was published, so it waits while the push is pending or uncertain.
//!
//! Every write is authorized again at its boundary, by the binding and pull request as they are
//! then (gate 7, `feedback_publication_refusal`), never by what was true when the run finished: the
//! push target's and the comment scope's `authority` read them fresh before the provider is
//! contacted and again right before each write. A new effect they refuse is `held`, the comment
//! included (no candidate, a held push): nothing is posted for a binding that is gone, disabled or
//! changed. An effect already in flight is never gated again and never retried without that
//! authority: it is reconciled by reading only, and left open (`blocked`) when the authority fails.
//! An open push is also never sent again unless the run's current evidence names exactly its
//! candidate and passes the verify gate (`feedback_verify_refusal`: input-bound); otherwise it is
//! read, an earlier push is recorded as it happened, and a push never applied is left open,
//! `blocked` with the gate's reason (`verify-provisional`, say).
//!
//! The batch is `complete` only when every effect it needs has a settled outcome. A pending or
//! uncertain effect keeps the lane occupied (`complete: false`); no timeout frees it, and
//! `sweep` retries the reads later. Whether a run finished is never reported as "published".
//!
//! Everything outside the publisher comes through `FeedbackPublicationSource`: the binding and
//! batch as stored, the run's evidence, the pull request as the provider says now, and the
//! secret values and token at the moment of use.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{Clock, ErrorCode, OrreryError, Result, json};
use orrery_model::{
    FeedbackBatch, FeedbackBinding, FeedbackEffectIntent, FeedbackEffectOutcome, FeedbackEffectOutcomeComment,
    FeedbackEffectOutcomeKind, FeedbackEffectOutcomePush, FeedbackReasonCode,
};
use orrery_store::{EffectState, FeedbackEffectOutbox, FeedbackEffectView};

use super::comment_publisher::{
    CommentPublisher, CommentPublisherOptions, CommentScope, FeedbackCommentAuthority, FeedbackCommentEffect,
    FeedbackCommentItem, FeedbackCommentPort, FeedbackCommentPublication, FeedbackCommentReport,
    FeedbackCommentReviewer, FeedbackCommentVerify, render_feedback_comment,
};
use super::gates::{
    FeedbackGateInput, FeedbackGateLimits, FeedbackGateOptions, FeedbackPublicationEvidence,
    check_feedback_publication_gates, feedback_publication_refusal, feedback_verify_refusal,
};
use super::git_publisher::{
    EffectWriteOptions, FeedbackPushAuthority, FeedbackPushIntent, GitPublisher, GitPublisherOptions, GitPushTarget,
    GitRunner, PublishResult,
};
use super::refused;
use crate::dispatcher::is_stale;
use crate::router::FeedbackPullRequestFacts;

/// What a finished run recorded, read from its artifacts (the report, the candidate node).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackRunEvidence {
    /// What the gates read.
    pub publication: FeedbackPublicationEvidence,
    /// One per batch item, from the report node, which checked them against the batch.
    pub items: Vec<FeedbackCommentItem>,
    /// Display labels of the verify steps, in the order of `verify`.
    pub verify_labels: Vec<String>,
    /// Why there is no candidate, as the run recorded it: `no-candidate`, `verify-failed` or
    /// `candidate-mismatch`.
    pub candidate_reason: Option<FeedbackReasonCode>,
}

/// Where a binding's pushes go, and the object directory that holds the run's candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackPushPlace {
    pub remote_url: String,
    pub objects_dir: String,
}

#[async_trait(?Send)]
pub trait FeedbackPublicationSource {
    /// The binding as stored now; `None` when it is gone.
    async fn binding(&self, binding_id: &str) -> Result<Option<FeedbackBinding>>;
    /// The execution profile's digest, recomputed now.
    async fn profile_digest(&self, binding: &FeedbackBinding) -> Result<String>;
    /// What the run recorded for the batch (`feedback_run_evidence` over the run's artifacts);
    /// `None` when its report is missing (nothing is then published).
    async fn evidence(&self, run_id: &str, batch: &FeedbackBatch) -> Result<Option<FeedbackRunEvidence>>;
    /// The pull request as the provider reports it now.
    async fn pull_request(&self, repository_id: i64, pr_number: i64) -> Result<FeedbackPullRequestFacts>;
    /// The reviewers whose events are in the batch, by id, with the login observed for that id.
    async fn reviewers(&self, batch: &FeedbackBatch) -> Result<Vec<FeedbackCommentReviewer>>;
    /// Values of the secrets the daemon can read, now, for the secret-value gate. Read only when a
    /// push has passed every gate before it, never for one already held.
    async fn secret_values(&self) -> Result<Vec<String>>;
    /// The publisher token for git to send to `remote_url`, read at the moment of use
    /// (`GitPushTarget`'s `credential`); `None` when there is none for that remote (not granted, not
    /// readable, or a remote the token's pinned destination does not serve).
    async fn publisher_token(&self, binding: &FeedbackBinding, remote_url: &str) -> Result<Option<String>>;
    /// The publisher token's own account, by numeric id, verified from the provider (the
    /// authenticated-user endpoint). Fails when it cannot be read.
    async fn publisher_account_id(&self, binding: &FeedbackBinding) -> Result<i64>;
    /// Where the binding's pushes go (resolved for its repository), and the object directory holding
    /// the run's candidate.
    async fn push_target(&self, binding: &FeedbackBinding, run_id: &str) -> Result<FeedbackPushPlace>;
}

pub struct FeedbackPublicationOptions {
    pub outbox: FeedbackEffectOutbox,
    pub outbox_id: String,
    pub source: Rc<dyn FeedbackPublicationSource>,
    pub comments: Rc<dyn FeedbackCommentPort>,
    pub effect_key: Vec<u8>,
    pub scratch_root: String,
    pub write_options: Option<EffectWriteOptions>,
    pub git: GitRunner,
    pub gates: FeedbackGateLimits,
    pub clock: Rc<dyn Clock>,
}

/// How a run ended. Only `Completed` publishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackRunEndStatus {
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FeedbackRunEnd {
    pub batch: FeedbackBatch,
    pub run_id: String,
    pub status: FeedbackRunEndStatus,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FeedbackPublicationResult {
    /// Every effect the batch needs has a settled outcome.
    pub complete: bool,
    pub push: Option<PublishResult>,
    pub comment: Option<PublishResult>,
    /// Why nothing was pushed, when nothing was.
    pub reason: Option<FeedbackReasonCode>,
}

/// One open effect, as the person asked about it was shown it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackOpenEffect {
    pub effect_id: String,
    /// The reason the lane showed for it.
    pub reason: String,
}

/// Fails unless the person may still stop an effect: asked first, after the
/// provider is read, and as the stop is written.
pub type FeedbackAuthorize = Rc<dyn Fn() -> Result<()>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackSettledBy {
    /// Stopped as asked.
    Person,
    /// The provider showed what became of it, and that stands.
    Read,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackSettled {
    pub by: FeedbackSettledBy,
    pub outcome: FeedbackEffectOutcome,
}

/// An effect that is not what the person was shown any more: nothing was read or written for it.
pub(crate) fn effect_moved(effect_id: &str) -> OrreryError {
    let message = format!("effect {effect_id} is no longer open for the reason shown; read the trigger again");
    OrreryError::new(ErrorCode::RevisionStale, message).with_details(json!({ "effectId": effect_id }))
}

/// Every reason a comment can be left open for (`CommentPublisher::reconcile_stored`).
const COMMENT_OPEN_REASONS: [FeedbackReasonCode; 4] = [
    FeedbackReasonCode::EffectUncertain,
    FeedbackReasonCode::BindingNotCurrent,
    FeedbackReasonCode::RepositoryMismatch,
    FeedbackReasonCode::PublisherSecretUnavailable,
];

/// What moves a batch's effects as far as they can go.
#[async_trait(?Send)]
pub trait FeedbackPublisher {
    async fn publish(&self, end: FeedbackRunEnd) -> Result<FeedbackPublicationResult>;
    /// Settle the open effect of `batch` a person was shown, without ever sending it. In order:
    ///
    /// 1. Nothing is read from the provider or written unless the effect is the one the batch is
    ///    waiting for now and the reason can be its; otherwise `REVISION_STALE`.
    /// 2. The effect alone is read from the provider, which cannot push or post whatever the current
    ///    authority allows. What that decides is the daemon's own reconciliation: it is recorded and
    ///    stands (`Read`), but a caller who lost the right meanwhile is refused (`authorize`).
    /// 3. Still undecided, or unreadable (no token, provider down): a `failed` outcome with
    ///    `settled-by-person` (`Person`), with `authorize` asked under the outbox's lock, after the fence.
    ///    The effect is never sent again; nothing says it was not applied.
    ///
    /// The batch's other effects are not touched: the caller publishes again for those.
    async fn settle_open(
        &self,
        batch: &FeedbackBatch,
        effect: &FeedbackOpenEffect,
        authorize: &FeedbackAuthorize,
    ) -> Result<FeedbackSettled>;
}

/// The effect ids of a batch: one push, one comment, never more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackEffectIds {
    pub push: String,
    pub comment: String,
}

pub fn feedback_effect_ids(batch_id: &str) -> FeedbackEffectIds {
    let hex = batch_id.strip_prefix("sha256:").unwrap_or(batch_id);
    FeedbackEffectIds {
        push: format!("push-{hex}"),
        comment: format!("comment-{hex}"),
    }
}

/// A batch with an effect that has not settled, and its run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackOpenBatch {
    pub batch_id: String,
    pub run_id: String,
}

/// The current authority for a batch's effects: the binding as stored now, the pull request as the
/// provider says now, and gate 7 over both (`feedback_publication_refusal`).
struct Authority {
    binding: FeedbackBinding,
    pr: FeedbackPullRequestFacts,
    refusal: Option<FeedbackReasonCode>,
}

/// The authority, read fresh at each call; `None` when the binding is gone.
async fn authority(source: &dyn FeedbackPublicationSource, batch: &FeedbackBatch) -> Result<Option<Authority>> {
    let Some(binding) = source.binding(&batch.binding_id).await? else {
        return Ok(None);
    };
    let pr = source
        .pull_request(batch.lane.repository_id, batch.lane.pr_number)
        .await?;
    let profile_digest = source.profile_digest(&binding).await?;
    let refusal = feedback_publication_refusal(batch, Some(&binding), &profile_digest, &pr);
    Ok(Some(Authority { binding, pr, refusal }))
}

/// Why `push` published nothing, once it is settled; `None` when it did.
fn push_refusal(push: &PublishResult) -> Option<FeedbackReasonCode> {
    if push.state == EffectState::Success {
        return None;
    }
    let reason = push.outcome.as_ref().and_then(FeedbackEffectOutcome::reason);
    Some(reason.unwrap_or(FeedbackReasonCode::ProviderRefused))
}

pub struct FeedbackPublication {
    o: FeedbackPublicationOptions,
    pushes: GitPublisher,
    comment_publisher: CommentPublisher,
}

#[async_trait(?Send)]
impl FeedbackPublisher for FeedbackPublication {
    async fn publish(&self, end: FeedbackRunEnd) -> Result<FeedbackPublicationResult> {
        let FeedbackRunEnd { batch, run_id, status } = &end;
        let source = &self.o.source;
        let ids = feedback_effect_ids(&batch.batch_id);
        let is_completed = *status == FeedbackRunEndStatus::Completed;
        let evidence = if is_completed {
            source.evidence(run_id, batch).await?
        } else {
            None
        };

        // A push already recorded for this batch comes first, whatever the run's evidence says now
        // (missing, without a candidate, or another one): a settled one is returned; an open one is
        // read, and pushed again only if the current authority still allows exactly it and the run's
        // current evidence for exactly that candidate still passes the verify gate (input-bound).
        // Until it settles nothing else happens: the lane stays occupied and no summary is posted.
        let existing = self.o.outbox.get(&self.o.outbox_id, &ids.push).await?;
        let mut push = match existing {
            Some(view) => self.recorded_push(batch, run_id, view, evidence.as_ref()).await?,
            None => None,
        };
        if push.as_ref().is_some_and(|push| push.state.is_open()) {
            return Ok(FeedbackPublicationResult {
                push,
                ..FeedbackPublicationResult::default()
            });
        }
        let Some(evidence) = evidence else {
            let nothing = if is_completed {
                FeedbackReasonCode::NoCandidate
            } else {
                FeedbackReasonCode::RunInterrupted
            };
            return Ok(FeedbackPublicationResult {
                complete: true,
                reason: push.as_ref().map_or(Some(nothing), push_refusal),
                push,
                comment: None,
            });
        };

        // The push, when there is something to push.
        let reason = if let Some(push) = &push {
            push_refusal(push)
        } else if let Some(candidate) = &evidence.publication.candidate {
            let new = self.new_push(batch, run_id, &ids.push, &candidate.commit, &evidence.publication);
            let new = push.insert(new.await?);
            if new.state.is_open() {
                return Ok(FeedbackPublicationResult {
                    push,
                    ..FeedbackPublicationResult::default()
                });
            }
            push_refusal(new)
        } else if evidence.publication.verify.iter().all(|receipt| receipt.exit_code == 0) {
            evidence.candidate_reason.or(Some(FeedbackReasonCode::NoCandidate))
        } else {
            Some(FeedbackReasonCode::VerifyFailed)
        };

        // The comment, once what it reports is settled.
        let comment = self
            .comment(batch, run_id, evidence, ids.comment, push.as_ref(), reason)
            .await?;
        Ok(FeedbackPublicationResult {
            complete: !comment.state.is_open(),
            push,
            comment: Some(comment),
            reason,
        })
    }

    async fn settle_open(
        &self,
        batch: &FeedbackBatch,
        effect: &FeedbackOpenEffect,
        authorize: &FeedbackAuthorize,
    ) -> Result<FeedbackSettled> {
        authorize()?;
        let intent = self.open_effect(batch, effect).await?;
        let read = match self.read_open(batch, &intent).await {
            Ok(read) => read,
            // This writer no longer holds the outbox. Any other failure does not keep a person from
            // stopping it.
            Err(error) if is_stale(&error) => return Err(error),
            Err(_) => None,
        };
        // What the provider showed is recorded as a sweep would record it, whoever asked. The answer and
        // the stop are the caller's, who may have lost the right to them while it was read.
        authorize()?;
        if let Some(outcome) = read.filter(|read| !read.state.is_open()).and_then(|read| read.outcome) {
            let by = FeedbackSettledBy::Read;
            return Ok(FeedbackSettled { by, outcome });
        }
        let (id, at) = (effect.effect_id.clone(), self.o.clock.iso_now());
        let (failed, reason) = (
            FeedbackEffectOutcomeKind::Failed,
            Some(FeedbackReasonCode::SettledByPerson),
        );
        let stopped = match intent {
            FeedbackEffectIntent::Push(_) => FeedbackEffectOutcome::Push(FeedbackEffectOutcomePush {
                reason,
                ..FeedbackEffectOutcomePush::new(id, failed, at)
            }),
            FeedbackEffectIntent::Comment(_) => FeedbackEffectOutcome::Comment(FeedbackEffectOutcomeComment {
                reason,
                ..FeedbackEffectOutcomeComment::new(id, failed, at)
            }),
        };
        let mut options = self
            .o
            .write_options
            .as_ref()
            .map(|options| options())
            .unwrap_or_default();
        let (held, authorize) = (options.guard.take(), authorize.clone());
        options.guard = Some(Rc::new(move || {
            let (held, authorize) = (held.clone(), authorize.clone());
            Box::pin(async move {
                if let Some(held) = held {
                    held().await?;
                }
                authorize()
            })
        }));
        let recorded = self.o.outbox.record_outcome(&self.o.outbox_id, stopped, options);
        Ok(FeedbackSettled {
            by: FeedbackSettledBy::Person,
            outcome: recorded.await?.outcome,
        })
    }
}

impl FeedbackPublication {
    pub fn new(o: FeedbackPublicationOptions) -> Self {
        let pushes = GitPublisher::new(GitPublisherOptions {
            write_options: o.write_options.clone(),
            clock: o.clock.clone(),
            git: o.git.clone(),
            ..GitPublisherOptions::new(o.outbox.clone(), &o.outbox_id, &o.scratch_root)
        });
        let comment_publisher = CommentPublisher::new(CommentPublisherOptions {
            outbox: o.outbox.clone(),
            outbox_id: o.outbox_id.clone(),
            port: o.comments.clone(),
            effect_key: o.effect_key.clone(),
            write_options: o.write_options.clone(),
            clock: o.clock.clone(),
        });
        FeedbackPublication {
            o,
            pushes,
            comment_publisher,
        }
    }

    /// The intent of `effect`, when it is the one the batch is waiting for: its push while that is open,
    /// else its comment. A comment is only ever left open for `COMMENT_OPEN_REASONS`, so any other
    /// reason was the push's.
    async fn open_effect(&self, batch: &FeedbackBatch, effect: &FeedbackOpenEffect) -> Result<FeedbackEffectIntent> {
        let ids = feedback_effect_ids(&batch.batch_id);
        let (outbox, outbox_id) = (&self.o.outbox, &self.o.outbox_id);
        let push = outbox.get(outbox_id, &ids.push).await?;
        let open = match push.filter(|push| push.outcome.is_none()) {
            Some(push) => Some(push),
            None => outbox.get(outbox_id, &ids.comment).await?,
        };
        let is_shown = |view: &FeedbackEffectView| {
            let has_reason = match &view.intent {
                FeedbackEffectIntent::Push(_) => true,
                FeedbackEffectIntent::Comment(_) => COMMENT_OPEN_REASONS
                    .iter()
                    .any(|reason| reason.as_str() == effect.reason),
            };
            view.outcome.is_none() && view.intent.effect_id() == effect.effect_id && has_reason
        };
        let open = open.filter(is_shown);
        open.map(|view| view.intent)
            .ok_or_else(|| effect_moved(&effect.effect_id))
    }

    /// Read one open effect from the provider, as a sweep would, with no way to send it. `None` when
    /// there is no binding to reach the remote by.
    async fn read_open(&self, batch: &FeedbackBatch, intent: &FeedbackEffectIntent) -> Result<Option<PublishResult>> {
        let intent = match intent {
            FeedbackEffectIntent::Push(intent) => intent,
            FeedbackEffectIntent::Comment(intent) => {
                let scope = self.comment_scope(batch);
                let read = self.comment_publisher.reconcile_stored(&intent.effect_id, &scope, None);
                return read.await.map(Some);
            }
        };
        let Some(binding) = self.o.source.binding(&batch.binding_id).await? else {
            return Ok(None);
        };
        let target = self.push_target(batch, &intent.run_id, &binding).await?;
        // A resend refusal given by the caller is final in `reconcile`: it reads, and never pushes.
        let never = Some(FeedbackReasonCode::SettledByPerson);
        self.pushes.reconcile(intent, &target, never).await.map(Some)
    }

    /// Push `candidate`, or hold the push with the reason of the gate that refuses it.
    async fn new_push(
        &self,
        batch: &FeedbackBatch,
        run_id: &str,
        effect_id: &str,
        candidate: &str,
        evidence: &FeedbackPublicationEvidence,
    ) -> Result<PublishResult> {
        let source = &self.o.source;
        let binding = source.binding(&batch.binding_id).await?;
        let pr = source
            .pull_request(batch.lane.repository_id, batch.lane.pr_number)
            .await?;
        let intent = FeedbackPushIntent {
            effect_id: effect_id.to_owned(),
            batch_id: batch.batch_id.clone(),
            run_id: run_id.to_owned(),
            lane: batch.lane.clone(),
            created_at: self.o.clock.iso_now(),
            r#ref: format!("refs/heads/{}", pr.head_branch),
            expected_head: batch.head_sha.clone(),
            candidate: candidate.to_owned(),
        };
        let Some(binding) = binding else {
            return self.pushes.hold(&intent, FeedbackReasonCode::BindingNotCurrent).await;
        };
        let target = self.push_target(batch, run_id, &binding).await?;
        let profile_digest = source.profile_digest(&binding).await?;
        let input = FeedbackGateInput {
            intent: &intent,
            batch,
            binding: &binding,
            profile_digest: &profile_digest,
            pr: &pr,
            evidence,
            secrets: &|| source.secret_values(),
            objects_dir: &target.objects_dir,
        };
        let options = FeedbackGateOptions {
            scratch_root: &self.o.scratch_root,
            git: self.o.git.clone(),
            limits: self.o.gates,
        };
        match check_feedback_publication_gates(&input, &options).await? {
            Some(reason) => self.pushes.hold(&intent, reason).await,
            // Passing, the publisher still reads the authority again at the push itself.
            None => self.pushes.publish(&intent, &target).await,
        }
    }

    /// The batch's push as the outbox holds it: settled, returned as it is; open, reconciled
    /// (`GitPublisher::reconcile`) with `resend_refusal` deciding whether a push never applied may be
    /// sent again; open with no binding to reach the remote by, returned open and `blocked`. `None`
    /// when the effect is not a push.
    async fn recorded_push(
        &self,
        batch: &FeedbackBatch,
        run_id: &str,
        existing: FeedbackEffectView,
        evidence: Option<&FeedbackRunEvidence>,
    ) -> Result<Option<PublishResult>> {
        let FeedbackEffectIntent::Push(intent) = existing.intent else {
            return Ok(None);
        };
        if let Some(outcome) = existing.outcome {
            return Ok(Some(PublishResult::recorded(outcome)));
        }
        let Some(binding) = self.o.source.binding(&batch.binding_id).await? else {
            return Ok(Some(PublishResult {
                state: existing.state,
                outcome: existing.uncertain,
                blocked: Some(FeedbackReasonCode::BindingNotCurrent),
            }));
        };
        let target = self.push_target(batch, run_id, &binding).await?;
        let refusal = self.resend_refusal(batch, &intent, evidence).await?;
        self.pushes.reconcile(&intent, &target, refusal).await.map(Some)
    }

    /// Why the open push `intent` may not be sent again now, or `None` when it may: the run's
    /// current evidence must name exactly the intent's candidate and pass gate 1 against the binding
    /// as stored now (`feedback_verify_refusal`). Reading and reporting an earlier push need neither.
    async fn resend_refusal(
        &self,
        batch: &FeedbackBatch,
        intent: &FeedbackPushIntent,
        evidence: Option<&FeedbackRunEvidence>,
    ) -> Result<Option<FeedbackReasonCode>> {
        let evidence = evidence.map(|evidence| &evidence.publication);
        // No report, or no candidate in it: nothing proves this push, so it is only ever read.
        let Some((evidence, candidate)) = evidence.and_then(|e| Some((e, e.candidate.as_ref()?))) else {
            return Ok(Some(FeedbackReasonCode::NoCandidate));
        };
        if candidate.commit != intent.candidate {
            return Ok(Some(FeedbackReasonCode::CandidateMismatch));
        }
        Ok(match self.o.source.binding(&batch.binding_id).await? {
            Some(binding) => feedback_verify_refusal(evidence, &binding.verify),
            None => Some(FeedbackReasonCode::BindingNotCurrent),
        })
    }

    /// The batches with an effect not yet settled, by id with their run: the sweep's work.
    pub async fn open_batches(&self) -> Result<Vec<FeedbackOpenBatch>> {
        let mut open: Vec<FeedbackOpenBatch> = Vec::new();
        for view in self.o.outbox.list(&self.o.outbox_id).await? {
            if !view.state.is_open() {
                continue;
            }
            let (batch_id, run_id) = (view.intent.batch_id(), view.intent.run_id());
            match open.iter_mut().find(|batch| batch.batch_id == batch_id) {
                Some(batch) => run_id.clone_into(&mut batch.run_id),
                None => open.push(FeedbackOpenBatch {
                    batch_id: batch_id.to_owned(),
                    run_id: run_id.to_owned(),
                }),
            }
        }
        Ok(open)
    }

    /// The push target of `batch`: its run's objects, and the authority and token read at each use.
    async fn push_target(
        &self,
        batch: &FeedbackBatch,
        run_id: &str,
        binding: &FeedbackBinding,
    ) -> Result<GitPushTarget> {
        let objects_dir = self.o.source.push_target(binding, run_id).await?.objects_dir;
        let source = self.o.source.clone();
        let authorized = (Rc::new(batch.clone()), run_id.to_owned());
        let credential_source = self.o.source.clone();
        let (binding_id, revision) = (batch.binding_id.clone(), batch.binding_revision);
        Ok(GitPushTarget {
            objects_dir,
            binding_revision: revision,
            authority: Rc::new(move |_| {
                let (source, (batch, run_id)) = (source.clone(), authorized.clone());
                Box::pin(async move {
                    let Some(now) = authority(&*source, &batch).await? else {
                        return Ok(None);
                    };
                    let place = source.push_target(&now.binding, &run_id).await?;
                    Ok(Some(FeedbackPushAuthority {
                        repository_id: now.binding.repository_id,
                        binding_revision: now.binding.revision,
                        remote_url: place.remote_url,
                        r#ref: Some(format!("refs/heads/{}", now.pr.head_branch)),
                        refusal: now.refusal,
                    }))
                })
            }),
            // Only for the binding at the batch's revision: the one the push was authorized under.
            credential: Some(Rc::new(move |remote_url| {
                let (source, binding_id) = (credential_source.clone(), binding_id.clone());
                Box::pin(async move {
                    let now = source.binding(&binding_id).await?;
                    let Some(now) = now.filter(|now| now.revision == revision) else {
                        let message = format!("binding {binding_id} is not at the batch's revision");
                        return Err(refused(ErrorCode::RevisionStale, message, "binding-not-current"));
                    };
                    source.publisher_token(&now, &remote_url).await
                })
            })),
        })
    }

    /// Where the batch's comment may go: the authority read at each use.
    fn comment_scope(&self, batch: &FeedbackBatch) -> CommentScope {
        let (source, batch) = (self.o.source.clone(), Rc::new(batch.clone()));
        CommentScope {
            binding_revision: batch.binding_revision,
            authority: Rc::new(move |_| {
                let (source, batch) = (source.clone(), batch.clone());
                Box::pin(async move {
                    let Some(now) = authority(&*source, &batch).await? else {
                        return Ok(None);
                    };
                    Ok(Some(FeedbackCommentAuthority {
                        repository_id: now.binding.repository_id,
                        pr_number: now.pr.pr_number,
                        binding_revision: now.binding.revision,
                        publisher_account_id: source.publisher_account_id(&now.binding).await?,
                        refusal: now.refusal,
                    }))
                })
            }),
        }
    }

    /// What the comment says was published.
    async fn published(&self, push: Option<&PublishResult>) -> Result<Option<FeedbackCommentPublication>> {
        let pushed = push.filter(|push| push.state == EffectState::Success);
        let Some(outcome) = pushed.and_then(|push| push.outcome.as_ref()) else {
            return Ok(None);
        };
        let view = self.o.outbox.get(&self.o.outbox_id, outcome.effect_id()).await?;
        Ok(view.and_then(|view| match view.intent {
            FeedbackEffectIntent::Push(intent) => Some(FeedbackCommentPublication::Pushed {
                branch: intent.r#ref.strip_prefix("refs/heads/").unwrap_or_default().to_owned(),
                commit: intent.candidate,
            }),
            FeedbackEffectIntent::Comment(_) => None,
        }))
    }

    async fn comment(
        &self,
        batch: &FeedbackBatch,
        run_id: &str,
        evidence: FeedbackRunEvidence,
        effect_id: String,
        push: Option<&PublishResult>,
        reason: Option<FeedbackReasonCode>,
    ) -> Result<PublishResult> {
        let publication = self.published(push).await?;
        // Provisional receipts are not proof of what a check read: say nothing about them.
        let receipts = &evidence.publication.verify[..];
        let receipts = if evidence.publication.inputs_bound {
            receipts
        } else {
            &[]
        };
        let verify = receipts.iter().enumerate().map(|(i, receipt)| {
            let label = evidence.verify_labels.get(i).cloned();
            FeedbackCommentVerify {
                label: label.unwrap_or_else(|| format!("verify {}", i + 1)),
                passed: receipt.exit_code == 0,
            }
        });
        let text = render_feedback_comment(&FeedbackCommentReport {
            reviewers: self.o.source.reviewers(batch).await?,
            publication: publication.unwrap_or_else(|| FeedbackCommentPublication::NotPushed {
                reason: reason.unwrap_or(FeedbackReasonCode::NoCandidate),
            }),
            verify: verify.collect(),
            items: evidence.items,
            batch_id: batch.batch_id.clone(),
            run_id: run_id.to_owned(),
        })?;
        let effect = FeedbackCommentEffect {
            effect_id: effect_id.clone(),
            batch_id: batch.batch_id.clone(),
            run_id: run_id.to_owned(),
            lane: batch.lane.clone(),
        };
        let prepared = self.comment_publisher.prepare(effect, &text)?;
        let scope = self.comment_scope(batch);
        let existing = self.o.outbox.get(&self.o.outbox_id, &effect_id).await?;
        if let Some(FeedbackEffectIntent::Comment(stored)) = existing.map(|view| view.intent)
            && stored.body_digest != prepared.intent.body_digest
        {
            // The text came out differently this time (a login or a note changed): the stored intent
            // stands. It is reconciled by what was stored (its digest, the publisher's verified
            // account, its own pull request), never by this render, and nothing new is posted.
            return self.comment_publisher.reconcile_stored(&effect_id, &scope, None).await;
        }
        self.comment_publisher
            .publish(&prepared.intent, &prepared.body, &scope)
            .await
    }
}

// git for Windows takes no `\\.\nul` (`os.devNull`) for its settings, so nothing is published there.
#[cfg(all(test, unix))]
mod tests;
