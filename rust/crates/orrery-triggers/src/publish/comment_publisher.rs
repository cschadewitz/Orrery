//! The summary comment of feedback-triggered workflows (#1852, experimental flag `feedback-triggers`;
//! design 9.1 and 9.4): one comment per batch on the pull request, posted once through the effect
//! outbox.
//!
//! - `render_feedback_comment` writes the text: it mentions the reviewers whose feedback was in the
//!   batch, says whether a commit was pushed, gives the verify results, and lists the items that
//!   were not addressed (and those that need a decision) with the agent's notes, then the
//!   addressed ones. Notes are untrusted text: each becomes one bounded line that cannot mention
//!   anyone or open an HTML comment. The whole body stays under GitHub's comment bound.
//! - `CommentPublisher::prepare` appends the hidden effect tag (`effect_tag`) and makes the
//!   intent, whose `body_digest` is over the exact tagged body.
//! - `publish` checks the current authority (`CommentScope::authority`: the binding and pull
//!   request as they are now) and syncs the intent before the provider is called; right before the
//!   call it reads the authority again and checks the publisher lease (the outbox fence and the
//!   caller's guard). The comment goes only to the intent's own pull request, by provider id: the
//!   destination is the durable intent's, never the caller's. A settled intent returns its outcome
//!   and calls nothing. A new intent refused by its authority is `held`. The answer decides the
//!   outcome: created is `success` with the comment's id; a refusal (a rate limit included) is
//!   `failed` (`provider-refused`); no answer (a lost response, a timeout, a server error) is
//!   `uncertain`.
//! - `reconcile` settles a pending or uncertain intent by listing the pull request's comments: a
//!   comment by the publisher's own verified account, whose exact body has the stored digest and
//!   whose tag verifies for this effect on this pull request, is `success`. Nothing else is: not a
//!   tag alone, not a comment by another account. Creation is not idempotent and a list may lag a
//!   creation, so a comment that is not (yet) listed proves nothing: the effect stays `uncertain`
//!   and is never posted again automatically. A person resolves it.
//!
//! The provider is reached through `FeedbackCommentPort`; the GitHub adapter is in
//! `crate::github`. The port may only create a comment and list comments.

use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, LocalBoxFuture, Result};
use orrery_core::util::hash::sha256;
use orrery_js::{number, regexp, string};
use orrery_model::{
    FeedbackEffectIntent, FeedbackEffectIntentComment, FeedbackEffectOutcomeComment, FeedbackEffectOutcomeKind,
    FeedbackEventKind, FeedbackLaneKey, FeedbackReasonCode,
};
use orrery_store::{FeedbackEffectOutbox, InboxWriteOptions};

use super::effect_tag::{EffectTagScope, effect_body_text, tag_comment, verified_effect};
use super::git_publisher::{EffectWriteOptions, PublishResult};
use super::{may_have_been_sent, no_intent, refused};

pub type FeedbackCommentIntent = FeedbackEffectIntentComment;

/// GitHub refuses a comment body over 65,536 characters; the summary stays well under it.
pub const FEEDBACK_COMMENT_MAX_CHARS: usize = 60_000;
/// Each item's note, after it is made one line.
pub const FEEDBACK_NOTE_MAX_CHARS: usize = 500;

/// Where the provider is asked to post or list: always the intent's own pull request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommentTarget {
    pub repository_id: i64,
    pub pr_number: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommentCreateResult {
    /// The provider answered with the new comment.
    Created { comment_id: i64 },
    /// The provider answered and created nothing. `retry_at` when it asked to be tried again later
    /// (a rate limit), absent when it will refuse again (no access, gone, invalid).
    Refused { retry_at: Option<i64> },
    /// No usable answer; the comment may exist.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedComment {
    pub id: i64,
    pub body: String,
    /// The numeric id of the comment's author, absent when the provider gave none.
    pub author_id: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommentListResult {
    Listed {
        comments: Vec<ListedComment>,
        complete: bool,
    },
    Failed,
}

/// What the comment publisher may do at the provider: create one comment, and list comments.
#[async_trait(?Send)]
pub trait FeedbackCommentPort {
    async fn create(&self, target: CommentTarget, body: &str) -> Result<CommentCreateResult>;
    async fn list(&self, target: CommentTarget) -> Result<CommentListResult>;
}

/// Where a comment may go, as trusted composition reads it now from the current binding and the
/// pull request. Read before the provider is contacted and again right before the post.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackCommentAuthority {
    /// The repository the binding and the provider name now.
    pub repository_id: i64,
    /// The pull request the binding and the provider name now.
    pub pr_number: i64,
    /// The binding's revision now.
    pub binding_revision: i64,
    /// The publisher token's own account, by numeric id, verified from the provider.
    pub publisher_account_id: i64,
    /// Why nothing may be posted now (a disabled binding, an ineligible pull request).
    pub refusal: Option<FeedbackReasonCode>,
}

impl FeedbackCommentAuthority {
    /// The same destination, revision and account as `other`.
    fn same(&self, other: &Self) -> bool {
        self.repository_id == other.repository_id
            && self.pr_number == other.pr_number
            && self.binding_revision == other.binding_revision
            && self.publisher_account_id == other.publisher_account_id
    }
}

pub type CommentAuthorityReader =
    Rc<dyn Fn(FeedbackCommentIntent) -> LocalBoxFuture<'static, Result<Option<FeedbackCommentAuthority>>>>;

#[derive(Clone)]
pub struct CommentScope {
    /// The binding revision the intent was decided under: the sealed batch's.
    pub binding_revision: i64,
    /// The current authority for an intent, or `None` when there is none (the binding is gone).
    /// A post needs it to name the intent's repository and pull request and `binding_revision`,
    /// with no refusal; a list needs the repository and pull request. Anything else fails closed.
    pub authority: CommentAuthorityReader,
}

/// What the current authority allows for one intent.
enum Access {
    None(FeedbackReasonCode),
    Read {
        account_id: i64,
        reason: FeedbackReasonCode,
    },
    Write {
        account_id: i64,
    },
}

// ------------------------------------------------------------------ rendering

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedbackItemStatus {
    Addressed,
    Unaddressed,
    NeedsDecision,
}

/// A reviewer whose feedback was in the batch, by id, with the login the provider gave for that id
/// when the batch was observed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackCommentReviewer {
    pub id: i64,
    pub login: String,
}

/// What was published: the commit pushed to the branch, or why nothing was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedbackCommentPublication {
    Pushed { commit: String, branch: String },
    NotPushed { reason: FeedbackReasonCode },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackCommentVerify {
    pub label: String,
    pub passed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackCommentItem {
    pub kind: FeedbackEventKind,
    pub native_id: i64,
    pub status: FeedbackItemStatus,
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackCommentReport {
    /// Only the login of each is written, as a mention.
    pub reviewers: Vec<FeedbackCommentReviewer>,
    pub publication: FeedbackCommentPublication,
    pub verify: Vec<FeedbackCommentVerify>,
    pub items: Vec<FeedbackCommentItem>,
    /// For the footer: which batch this was.
    pub batch_id: String,
    /// For the footer: which run this was.
    pub run_id: String,
}

fn kind_words(kind: FeedbackEventKind) -> &'static str {
    match kind {
        FeedbackEventKind::Review => "review",
        FeedbackEventKind::ReviewComment => "review comment",
        FeedbackEventKind::IssueComment => "comment",
    }
}

/// One line of untrusted text: no line breaks, no mentions, no HTML comment, no markup run-ins.
fn note_line(note: Option<&str>) -> String {
    let one_line = regexp!(r"\s+", "g").replace(note.unwrap_or_default(), " ");
    let mut line = string::trim(&one_line)
        // A word joiner after `@` keeps the text readable and makes it no mention.
        .replace('@', "@\u{2060}")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    if string::len(&line) > FEEDBACK_NOTE_MAX_CHARS {
        line = format!(
            "{}…",
            string::slice(&line, 0, Some(FEEDBACK_NOTE_MAX_CHARS as isize - 1))
        );
    }
    if line.is_empty() { line } else { format!(": {line}") }
}

/// The summary comment's text, without its tag.
pub fn render_feedback_comment(report: &FeedbackCommentReport) -> Result<String> {
    // Each reviewer once, by id.
    let logins: IndexMap<i64, &str> = report.reviewers.iter().map(|r| (r.id, r.login.as_str())).collect();
    let mut mentions = Vec::new();
    for login in logins.values() {
        if !regexp!(r"^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})(?:\[bot\])?$").test(login) {
            let message = "a reviewer login is not a GitHub login";
            return Err(refused(ErrorCode::ConfigInvalid, message, "reviewer-login"));
        }
        mentions.push(format!("@{login}"));
    }
    let greeting = format!(
        "{} Orrery worked on the review feedback on this pull request.",
        mentions.join(" ")
    );
    let mut head = vec![greeting.trim().to_owned()];
    head.push(match &report.publication {
        FeedbackCommentPublication::Pushed { commit, branch } => {
            format!("Pushed `{commit}` to `{}`.", branch.replace('`', ""))
        }
        // Stopped while its outcome was unknown: neither pushed nor not pushed can be claimed.
        FeedbackCommentPublication::NotPushed {
            reason: reason @ FeedbackReasonCode::SettledByPerson,
        } => format!("A push was stopped before Orrery could confirm it (`{reason}`)."),
        FeedbackCommentPublication::NotPushed { reason } => format!("No commit was pushed (`{reason}`)."),
    });
    if !report.verify.is_empty() {
        let results = report.verify.iter().map(|result| {
            let label = regexp!(r"[`\s]+", "g").replace(&result.label, " ");
            let word = if result.passed { "passed" } else { "failed" };
            format!("{} {word}", string::trim(&label))
        });
        head.push(format!("Verification: {}.", results.collect::<Vec<_>>().join(", ")));
    }
    let head = head.join("\n\n");
    let footer = format!("_Orrery batch `{}`, run `{}`._", report.batch_id, report.run_id);

    let groups = [
        ("Not addressed", FeedbackItemStatus::Unaddressed),
        ("Needs a decision", FeedbackItemStatus::NeedsDecision),
        ("Addressed", FeedbackItemStatus::Addressed),
    ];
    let mut lines = vec![head.clone()];
    let mut size = string::len(&head) + string::len(&footer) + 200;
    let mut left = report.items.len();
    for (title, status) in groups {
        let items: Vec<_> = report.items.iter().filter(|item| item.status == status).collect();
        if items.is_empty() {
            continue;
        }
        let heading = format!("**{title} ({})**", items.len());
        if size + heading.len() > FEEDBACK_COMMENT_MAX_CHARS {
            break;
        }
        size += heading.len() + 2;
        lines.extend([String::new(), heading]);
        for item in items {
            let note = note_line(item.note.as_deref());
            let line = format!("- {} {}{note}", kind_words(item.kind), item.native_id);
            let added = string::len(&line) + 1;
            if size + added > FEEDBACK_COMMENT_MAX_CHARS {
                break;
            }
            lines.push(line);
            size += added;
            left -= 1;
        }
    }
    if left > 0 {
        lines.extend([String::new(), format!("…and {left} more, in the run's report.")]);
    }
    lines.extend([String::new(), footer]);
    Ok(lines.join("\n"))
}

// ------------------------------------------------------------------ publishing

pub struct CommentPublisherOptions {
    pub outbox: FeedbackEffectOutbox,
    pub outbox_id: String,
    pub port: Rc<dyn FeedbackCommentPort>,
    /// The daemon's effect key (at least 32 bytes).
    pub effect_key: Vec<u8>,
    pub write_options: Option<EffectWriteOptions>,
    pub clock: Rc<dyn Clock>,
}

/// What a comment is for: an intent without what `prepare` works out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackCommentEffect {
    pub effect_id: String,
    pub batch_id: String,
    pub run_id: String,
    pub lane: FeedbackLaneKey,
}

/// What `CommentPublisher::prepare` makes: the exact body to post and the intent that names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedComment {
    pub intent: FeedbackCommentIntent,
    pub body: String,
}

fn digest_of(body: &str) -> String {
    format!("sha256:{}", sha256(&effect_body_text(body)))
}

/// The pull request an intent is for: its lane's, by provider id.
fn target_of(lane: &FeedbackLaneKey) -> CommentTarget {
    CommentTarget {
        repository_id: lane.repository_id,
        pr_number: lane.pr_number,
    }
}

fn tag_scope(lane: &FeedbackLaneKey) -> EffectTagScope {
    EffectTagScope {
        repository_id: lane.repository_id,
        pr_number: lane.pr_number,
    }
}

pub struct CommentPublisher {
    o: CommentPublisherOptions,
}

impl CommentPublisher {
    pub fn new(options: CommentPublisherOptions) -> Self {
        CommentPublisher { o: options }
    }

    /// The exact body to post (`text` and its tag, for the lane's pull request) and the intent that
    /// names it.
    pub fn prepare(&self, effect: FeedbackCommentEffect, text: &str) -> Result<PreparedComment> {
        let FeedbackCommentEffect {
            effect_id,
            batch_id,
            run_id,
            lane,
        } = effect;
        let body = tag_comment(&self.o.effect_key, &effect_id, tag_scope(&lane), text)?;
        let intent = FeedbackCommentIntent {
            effect_id,
            batch_id,
            run_id,
            lane,
            created_at: self.o.clock.iso_now(),
            body_digest: digest_of(&body),
        };
        Ok(PreparedComment { intent, body })
    }

    /// Post `body` once for `intent`, on the intent's pull request; see the module comment.
    pub async fn publish(
        &self,
        intent: &FeedbackCommentIntent,
        body: &str,
        scope: &CommentScope,
    ) -> Result<PublishResult> {
        self.check_body(intent, body)?;
        if self.o.outbox.get(&self.o.outbox_id, &intent.effect_id).await?.is_some() {
            return self.reconcile(intent, body, scope).await;
        }
        let first = (scope.authority)(intent.clone()).await?;
        // Nothing was sent: a refusal before the intent is a held effect, visible as such.
        if let Access::None(reason) | Access::Read { reason, .. } = access(intent, scope, first.as_ref()) {
            return self.hold(intent, reason).await;
        }
        if !self.record(intent, self.write()).await? {
            return self.reconcile(intent, body, scope).await;
        }
        // The boundary: the authority unchanged, and the lease still held. This call recorded the
        // intent, so nothing was sent under it yet and a refusal here is `held`.
        let now = (scope.authority)(intent.clone()).await?;
        if let Access::None(reason) | Access::Read { reason, .. } = access(intent, scope, now.as_ref()) {
            return self.held(intent, reason).await;
        }
        if !first.zip(now).is_some_and(|(first, now)| first.same(&now)) {
            return self.held(intent, FeedbackReasonCode::BindingNotCurrent).await;
        }
        self.lease_held(intent).await?;
        self.create(intent, body).await
    }

    /// Settle a pending or uncertain intent by reading the pull request's comments; see the module
    /// comment. Never posts. A settled intent is returned; one whose authority does not name its
    /// pull request is returned open, with `blocked`, and nothing is read.
    pub async fn reconcile(
        &self,
        intent: &FeedbackCommentIntent,
        body: &str,
        scope: &CommentScope,
    ) -> Result<PublishResult> {
        self.reconcile_stored(&intent.effect_id, scope, Some(body)).await
    }

    /// `reconcile` for the stored intent of `effect_id` alone, when the caller no longer has its body
    /// (the text would render differently now). The match needs nothing the caller gives: the stored
    /// digest, the publisher's verified account and the tag for this effect on the intent's own pull
    /// request decide, exactly as in `reconcile`. Never posts.
    pub async fn reconcile_stored(
        &self,
        effect_id: &str,
        scope: &CommentScope,
        body: Option<&str>,
    ) -> Result<PublishResult> {
        let Some(view) = self.o.outbox.get(&self.o.outbox_id, effect_id).await? else {
            return Err(no_intent(effect_id));
        };
        if let Some(outcome) = view.outcome {
            return Ok(PublishResult::recorded(outcome));
        }
        let FeedbackEffectIntent::Comment(stored) = view.intent else {
            let message = format!("effect {effect_id} is not a comment");
            return Err(refused(ErrorCode::InboxInvalid, message, "effect-kind"));
        };
        if let Some(body) = body {
            self.check_body(&stored, body)?;
        }
        let now = (scope.authority)(stored.clone()).await?;
        let account_id = match access(&stored, scope, now.as_ref()) {
            Access::None(reason) => {
                return Ok(PublishResult {
                    state: view.state,
                    outcome: view.uncertain,
                    blocked: Some(reason),
                });
            }
            Access::Read { account_id, .. } | Access::Write { account_id } => account_id,
        };
        let CommentListResult::Listed { comments, .. } = self.o.port.list(target_of(&stored.lane)).await? else {
            return self.unknown(&stored).await;
        };
        let mut ours: Option<i64> = None;
        for comment in &comments {
            if comment.author_id == Some(account_id)
                && digest_of(&comment.body) == stored.body_digest
                && self.tagged_for(&stored, &comment.body)?
            {
                ours = Some(ours.map_or(comment.id, |id| id.min(comment.id)));
            }
        }
        match ours {
            Some(id) => self.succeeded(&stored, id).await,
            // Not listed, complete or not, proves nothing about a post that may have been sent.
            None => self.unknown(&stored).await,
        }
    }

    /// Record `intent` as refused before anything is sent: the intent and a `held` outcome. An intent
    /// already settled is returned; one already recorded and not settled may have been posted, so it
    /// is refused (`REVISION_STALE`).
    pub async fn hold(&self, intent: &FeedbackCommentIntent, reason: FeedbackReasonCode) -> Result<PublishResult> {
        if self.record(intent, self.write()).await? {
            return self.held(intent, reason).await;
        }
        let view = self.o.outbox.get(&self.o.outbox_id, &intent.effect_id).await?;
        view.and_then(|view| view.outcome)
            .map(PublishResult::recorded)
            .ok_or_else(|| may_have_been_sent(&intent.effect_id))
    }

    /// The publisher lease at the boundary: the fence (the intent replayed under the outbox's lock),
    /// then the guard.
    async fn lease_held(&self, intent: &FeedbackCommentIntent) -> Result<()> {
        let options = self.write();
        let guard = options.guard.clone();
        self.record(intent, options).await?;
        match guard {
            Some(guard) => guard().await,
            None => Ok(()),
        }
    }

    async fn create(&self, intent: &FeedbackCommentIntent, body: &str) -> Result<PublishResult> {
        let answer = self.o.port.create(target_of(&intent.lane), body).await;
        match answer.unwrap_or(CommentCreateResult::Unknown) {
            CommentCreateResult::Created { comment_id } => self.succeeded(intent, comment_id).await,
            CommentCreateResult::Unknown => self.unknown(intent).await,
            // The provider created nothing. Left open, a later list could not tell this from a lost
            // answer, so it is settled now, a rate limit included: this batch gets no summary comment.
            CommentCreateResult::Refused { .. } => {
                let reason = Some(FeedbackReasonCode::ProviderRefused);
                self.settle(intent, FeedbackEffectOutcomeKind::Failed, reason, None)
                    .await
            }
        }
    }

    fn check_body(&self, intent: &FeedbackCommentIntent, body: &str) -> Result<()> {
        let conflict = |message, reason| Err(refused(ErrorCode::RetryConflict, message, reason));
        let effect_id = &intent.effect_id;
        if digest_of(body) != intent.body_digest {
            let message = format!("the body is not the one effect {effect_id} names");
            return conflict(message, "body-digest");
        }
        if !self.tagged_for(intent, body)? {
            return conflict(format!("the body is not tagged for effect {effect_id}"), "effect-tag");
        }
        Ok(())
    }

    /// `body` is tagged for exactly this effect on its own pull request.
    fn tagged_for(&self, intent: &FeedbackCommentIntent, body: &str) -> Result<bool> {
        let tagged = verified_effect(&self.o.effect_key, tag_scope(&intent.lane), body)?;
        Ok(tagged.as_ref() == Some(&intent.effect_id))
    }

    async fn succeeded(&self, intent: &FeedbackCommentIntent, comment_id: i64) -> Result<PublishResult> {
        self.settle(intent, FeedbackEffectOutcomeKind::Success, None, Some(comment_id))
            .await
    }

    async fn held(&self, intent: &FeedbackCommentIntent, reason: FeedbackReasonCode) -> Result<PublishResult> {
        self.settle(intent, FeedbackEffectOutcomeKind::Held, Some(reason), None)
            .await
    }

    async fn unknown(&self, intent: &FeedbackCommentIntent) -> Result<PublishResult> {
        let reason = Some(FeedbackReasonCode::EffectUncertain);
        self.settle(intent, FeedbackEffectOutcomeKind::Uncertain, reason, None)
            .await
    }

    async fn settle(
        &self,
        intent: &FeedbackCommentIntent,
        outcome: FeedbackEffectOutcomeKind,
        reason: Option<FeedbackReasonCode>,
        comment_id: Option<i64>,
    ) -> Result<PublishResult> {
        let record = FeedbackEffectOutcomeComment {
            effect_id: intent.effect_id.clone(),
            outcome,
            reason,
            at: self.o.clock.iso_now(),
            comment_id,
        };
        let stored = self
            .o
            .outbox
            .record_outcome(&self.o.outbox_id, record.into(), self.write())
            .await?;
        Ok(PublishResult::recorded(stored.outcome))
    }

    /// Make the intent durable, or replay it: whether this call stored it.
    async fn record(&self, intent: &FeedbackCommentIntent, options: InboxWriteOptions) -> Result<bool> {
        let recorded = self
            .o
            .outbox
            .record_intent(&self.o.outbox_id, intent.clone().into(), options)
            .await?;
        Ok(recorded.fresh)
    }

    fn write(&self) -> InboxWriteOptions {
        self.o
            .write_options
            .as_ref()
            .map(|options| options())
            .unwrap_or_default()
    }
}

fn access(intent: &FeedbackCommentIntent, scope: &CommentScope, now: Option<&FeedbackCommentAuthority>) -> Access {
    let Some(now) = now else {
        return Access::None(FeedbackReasonCode::BindingNotCurrent);
    };
    if now.repository_id != intent.lane.repository_id || now.pr_number != intent.lane.pr_number {
        return Access::None(FeedbackReasonCode::RepositoryMismatch);
    }
    let account_id = now.publisher_account_id;
    if account_id < 1 || !number::is_safe_integer(account_id as f64) {
        return Access::None(FeedbackReasonCode::PublisherSecretUnavailable);
    }
    if let Some(reason) = now.refusal {
        return Access::Read { account_id, reason };
    }
    if now.binding_revision != scope.binding_revision {
        return Access::Read {
            account_id,
            reason: FeedbackReasonCode::BindingNotCurrent,
        };
    }
    Access::Write { account_id }
}

#[cfg(test)]
mod tests;
