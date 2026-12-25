//! The effect outbox (#1852, experimental flag `feedback-triggers`; shaped for #350's tracker
//! outbox): one immutable intent per external write, durable before the write is made, then exactly
//! one settled outcome. A seam on the durable inbox base (`durable_inbox`), not a second ledger.
//!
//! One inbox per outbox id holds two kinds of item:
//!
//! - `intent:<effectId>`: the intent. Written before the external call and never replaced: the
//!   same intent again (whatever its `createdAt`) replays it, another intent under the id is
//!   `RETRY_CONFLICT`.
//! - `outcome:<effectId>`: the settled outcome, `success`, `failed` or `held`. At most one: the same
//!   outcome again (whatever its `at`) replays, another is `RETRY_CONFLICT`. It needs the intent,
//!   and the same `kind`.
//! - `uncertain:<effectId>`: the first time the outcome could not be decided (a lost response, a
//!   failed read). It does not settle the effect: the caller reconciles by reading the provider
//!   before any retry, and records the settled outcome when it knows it. Refused once settled.
//!
//! An intent with no outcome is `pending`: after a crash nobody knows whether the write happened,
//! so a pending effect is reconciled exactly as an uncertain one is. Nothing here makes a call or
//! decides an outcome; the publishers do (orrery-triggers).
//!
//! Writes take the inbox's write options, so a publisher that holds the outbox's fence is the only
//! writer, and a holder that lost its lease is refused under the lock. Reads never write.
//!
//! A write the inbox refuses because another writer left a complete record without its newline
//! (`tail-unsettled`: it wrote the record and lost its acknowledgement) settles that record with
//! the same fence and guard (`settle_tail`) and is decided again against the log that now includes
//! it: the same record replays, a conflicting one is refused, an `uncertain` record re-checks.

use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_js::{json as js, number};
use orrery_model::{
    FeedbackEffectIntent, FeedbackEffectOutcome, FeedbackEffectOutcomeKind, HookHttpEffectIntent,
    HookHttpEffectOutcome, HookHttpEffectOutcomeOutcome, HookMcpEffectIntent, HookMcpEffectOutcome,
    HookMcpEffectOutcomeOutcome,
};
use serde::de::DeserializeOwned;
use serde::{Serialize, Serializer};

use crate::durable_inbox::{
    DurableInbox, InboxAppend, InboxAppended, InboxItem, InboxItemQuery, InboxRecord, InboxSettleOptions,
    InboxWriteOptions, inbox_digest,
};

/// The directory under a store root that holds effect outboxes, one log per outbox id.
pub const EFFECT_OUTBOX_DIR: &str = "effects";

/// What every intent the outbox keeps has. When it was made (`createdAt`) is not part of what makes
/// two intents the same.
pub trait EffectIntent: Clone + Serialize + DeserializeOwned + 'static {
    fn effect_id(&self) -> &str;
    fn kind(&self) -> &str;
}

/// What every outcome the outbox keeps has. When it was decided (`at`) is not part of what makes two
/// outcomes the same.
pub trait EffectOutcome: Clone + Serialize + DeserializeOwned + 'static {
    fn effect_id(&self) -> &str;
    fn kind(&self) -> &str;
    fn outcome(&self) -> EffectOutcomeKind;
}

/// `outcome` of any effect.
pub type EffectOutcomeKind = FeedbackEffectOutcomeKind;

#[derive(Clone, Debug, PartialEq)]
pub enum EffectRecord<I, O> {
    Intent(I),
    Outcome(O),
}

impl<I: Serialize, O: Serialize> Serialize for EffectRecord<I, O> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        let mut map = serializer.serialize_map(Some(2))?;
        match self {
            EffectRecord::Intent(intent) => {
                map.serialize_entry("type", "intent")?;
                map.serialize_entry("intent", intent)?;
            }
            EffectRecord::Outcome(outcome) => {
                map.serialize_entry("type", "outcome")?;
                map.serialize_entry("outcome", outcome)?;
            }
        }
        map.end()
    }
}

/// Where one effect is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectState {
    /// The intent is durable and nothing is known of the write. Reconcile before retrying.
    Pending,
    /// An attempt's outcome could not be decided. Reconcile before retrying.
    Uncertain,
    /// Settled, as the two below; never written again.
    Success,
    Failed,
    Held,
}

impl EffectState {
    pub fn as_str(self) -> &'static str {
        match self {
            EffectState::Pending => "pending",
            EffectState::Uncertain => "uncertain",
            EffectState::Success => "success",
            EffectState::Failed => "failed",
            EffectState::Held => "held",
        }
    }

    /// Not settled: the reconcile sweep's work.
    pub fn is_open(self) -> bool {
        matches!(self, EffectState::Pending | EffectState::Uncertain)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EffectView<I, O> {
    pub intent: I,
    pub state: EffectState,
    /// The settled outcome, once there is one.
    pub outcome: Option<O>,
    /// The first `uncertain` record, kept after settling as history.
    pub uncertain: Option<O>,
    /// The intent's position in the outbox; effects list in this order.
    pub seq: i64,
}

/// What `record_intent` stored or replayed.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordedIntent<I> {
    pub intent: I,
    pub fresh: bool,
}

/// What `record_outcome` stored or replayed.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordedOutcome<O> {
    pub outcome: O,
    pub fresh: bool,
}

/// How many times an `uncertain` record re-checks after another writer moved the outbox.
const UNCERTAIN_ATTEMPTS: usize = 8;

/// The schema of an outbox's items, from its intent and outcome types.
pub fn effect_record_schema<I: EffectIntent, O: EffectOutcome>(raw: Json) -> Result<EffectRecord<I, O>> {
    let Json::Object(mut fields) = raw else {
        return Err(OrreryError::plain("an effect record is an object"));
    };
    let kind = fields.shift_remove("type");
    let record = match kind.as_ref().and_then(Json::as_str) {
        Some("intent") => fields
            .shift_remove("intent")
            .map(|intent| js::from_value(intent).map(EffectRecord::Intent)),
        Some("outcome") => fields
            .shift_remove("outcome")
            .map(|outcome| js::from_value(outcome).map(EffectRecord::Outcome)),
        _ => None,
    };
    match record {
        Some(record) if fields.is_empty() => record.map_err(OrreryError::foreign),
        _ => Err(OrreryError::plain("an effect record is an intent or an outcome")),
    }
}

/// A record's digest without `time`, the field a retry changes.
fn digest_without<T: Serialize>(record: &T, time: &str) -> String {
    let mut same = js::to_value(record);
    if let Json::Object(fields) = &mut same {
        fields.shift_remove(time);
    }
    inbox_digest(&same)
}

fn unreadable(outbox_id: &str, message: &str, seq: i64) -> OrreryError {
    OrreryError::new(ErrorCode::InboxInvalid, format!("outbox {outbox_id}: {message}"))
        .with_details(json!({ "reason": "unreadable", "outboxId": outbox_id, "seq": seq }))
}

pub struct EffectOutbox<I, O> {
    inbox: Rc<dyn DurableInbox<EffectRecord<I, O>>>,
}

impl<I, O> Clone for EffectOutbox<I, O> {
    fn clone(&self) -> Self {
        EffectOutbox {
            inbox: self.inbox.clone(),
        }
    }
}

impl<I: EffectIntent, O: EffectOutcome> EffectOutbox<I, O> {
    pub fn new(inbox: Rc<dyn DurableInbox<EffectRecord<I, O>>>) -> Self {
        EffectOutbox { inbox }
    }

    /// Make `intent` durable. Call before the external write, and make the write only after this
    /// resolves. A replay returns the stored intent (`fresh: false`), whose `createdAt` wins.
    pub async fn record_intent(
        &self,
        outbox_id: &str,
        intent: I,
        options: InboxWriteOptions,
    ) -> Result<RecordedIntent<I>> {
        let input = InboxAppend {
            digest: Some(digest_without(&intent, "createdAt")),
            ..InboxAppend::new(format!("intent:{}", intent.effect_id()), EffectRecord::Intent(intent))
        };
        let InboxAppended { item, fresh } = self.append(outbox_id, input, options).await?;
        Ok(RecordedIntent {
            intent: intent_of(outbox_id, item)?,
            fresh,
        })
    }

    /// Record `outcome` for an effect whose intent is stored. A settled outcome is final; an
    /// `uncertain` one is kept once, and refused after the effect settled (`REVISION_STALE`,
    /// reason `effect-settled`). A replay returns the stored record (`fresh: false`).
    ///
    /// `options` hold for both: the fence is checked on a write and on a replay. A caller's
    /// `expected_seq` on an `uncertain` record is kept as given: the write happens only at that
    /// revision, and a replay succeeds only when the stored marker was written at it or the outbox
    /// has not moved since (`REVISION_STALE`, reason `moved`, otherwise).
    pub async fn record_outcome(
        &self,
        outbox_id: &str,
        outcome: O,
        options: InboxWriteOptions,
    ) -> Result<RecordedOutcome<O>> {
        let effect_id = outcome.effect_id().to_owned();
        let refuse = |code, reason: &str, message: String| {
            Err(OrreryError::new(code, format!("outbox {outbox_id}: {message}"))
                .with_details(json!({ "reason": reason, "outboxId": outbox_id, "effectId": effect_id })))
        };
        let Some(stored) = self.inbox.get(outbox_id, &format!("intent:{effect_id}")).await? else {
            let message = format!("no intent for effect {effect_id}");
            return refuse(ErrorCode::InboxInvalid, "effect-unknown", message);
        };
        let intent = intent_of(outbox_id, stored)?;
        if intent.kind() != outcome.kind() {
            let message = format!("a {} outcome for a {} effect", outcome.kind(), intent.kind());
            return refuse(ErrorCode::InboxInvalid, "effect-kind", message);
        }
        let digest = digest_without(&outcome, "at");
        let uncertain = outcome.outcome() == EffectOutcomeKind::Uncertain;
        let (settled_key, uncertain_key) = (format!("outcome:{effect_id}"), format!("uncertain:{effect_id}"));
        let input = InboxAppend {
            key: if uncertain {
                uncertain_key.clone()
            } else {
                settled_key.clone()
            },
            body: EffectRecord::Outcome(outcome),
            digest: Some(digest),
            stream: None,
        };
        if !uncertain {
            return recorded(outbox_id, self.append(outbox_id, input, options).await?);
        }
        // Checked and written at one `seq`, so a settled outcome cannot land in between. A caller's
        // own `expected_seq` is its compare-and-swap: it is kept, never replaced by a later read,
        // and a stale one is refused rather than retried at the outbox's new revision.
        let caller_seq = options.expected_seq;
        let attempts = if caller_seq.is_none() { UNCERTAIN_ATTEMPTS } else { 1 };
        for _ in 0..attempts {
            let records = self.inbox.read(outbox_id).await?;
            let next_seq = records.len() as i64;
            let keyed = |key: &str| {
                let mut items = records.iter().filter_map(InboxRecord::as_item);
                items.find(|item| item.key == key)
            };
            if let Some(first) = keyed(&uncertain_key) {
                // A replay holds the caller's revision only if the marker is the write that revision
                // described, or the outbox is still exactly where the caller saw it.
                if let Some(expected) = caller_seq
                    && first.seq != expected
                    && next_seq != expected
                {
                    return Err(moved_since(outbox_id, expected, next_seq));
                }
                // Replayed through the inbox, so a stale or missing fence is refused as a write
                // would be.
                let replay = InboxAppend {
                    key: first.key.clone(),
                    body: first.body.clone(),
                    digest: Some(first.digest.clone()),
                    stream: None,
                };
                let presented = InboxWriteOptions {
                    fence: options.fence.clone(),
                    ..Default::default()
                };
                let appended = self.append(outbox_id, replay, presented).await?;
                return recorded(
                    outbox_id,
                    InboxAppended {
                        fresh: false,
                        ..appended
                    },
                );
            }
            if keyed(&settled_key).is_some() {
                let message = format!("effect {effect_id} is already settled");
                return refuse(ErrorCode::RevisionStale, "effect-settled", message);
            }
            let at_seq = InboxWriteOptions {
                expected_seq: Some(caller_seq.unwrap_or(next_seq)),
                ..options.clone()
            };
            match self.append(outbox_id, input.clone(), at_seq).await {
                Ok(appended) => return recorded(outbox_id, appended),
                Err(error) if caller_seq.is_none() && is_stale(&error, "moved") => {}
                Err(error) => return Err(error),
            }
        }
        Err(OrreryError::new(
            ErrorCode::RetryConflict,
            format!("outbox {outbox_id} kept moving under this write; try again"),
        )
        .with_details(json!({ "reason": "contended", "outboxId": outbox_id })))
    }

    pub async fn get(&self, outbox_id: &str, effect_id: &str) -> Result<Option<EffectView<I, O>>> {
        let views = self.list(outbox_id).await?;
        Ok(views.into_iter().find(|view| view.intent.effect_id() == effect_id))
    }

    /// Every effect in the outbox, in intent order, from one read.
    pub async fn list(&self, outbox_id: &str) -> Result<Vec<EffectView<I, O>>> {
        let mut views = IndexMap::<String, EffectView<I, O>>::new();
        for item in self.inbox.items(outbox_id, InboxItemQuery::default()).await? {
            let outcome = match item.body {
                EffectRecord::Intent(intent) => {
                    let view = EffectView {
                        state: EffectState::Pending,
                        outcome: None,
                        uncertain: None,
                        seq: item.seq,
                        intent,
                    };
                    views.insert(view.intent.effect_id().to_owned(), view);
                    continue;
                }
                EffectRecord::Outcome(outcome) => outcome,
            };
            // An outcome is only ever written after its intent; a log that says otherwise is not one.
            let view = views
                .get_mut(outcome.effect_id())
                .ok_or_else(|| unreadable(outbox_id, "an outcome before its intent", item.seq))?;
            let settled = match outcome.outcome() {
                EffectOutcomeKind::Uncertain => {
                    if view.state == EffectState::Pending {
                        view.state = EffectState::Uncertain;
                    }
                    view.uncertain.get_or_insert(outcome);
                    continue;
                }
                EffectOutcomeKind::Success => EffectState::Success,
                EffectOutcomeKind::Failed => EffectState::Failed,
                EffectOutcomeKind::Held => EffectState::Held,
            };
            view.state = settled;
            view.outcome = Some(outcome);
        }
        Ok(views.into_values().collect())
    }

    /// The outbox ids written so far.
    pub async fn outboxes(&self) -> Result<Vec<String>> {
        self.inbox.list().await
    }

    /// One inbox append. Refused for another writer's unsettled tail, it settles that tail under the
    /// same fence and guard and is decided once more, so it replays, conflicts or (with an
    /// `expected_seq`, which the settled record moved past) is refused as `moved`.
    async fn append(
        &self,
        outbox_id: &str,
        input: InboxAppend<EffectRecord<I, O>>,
        options: InboxWriteOptions,
    ) -> Result<InboxAppended<EffectRecord<I, O>>> {
        match self.inbox.append(outbox_id, input.clone(), options.clone()).await {
            Err(error) if is_stale(&error, "tail-unsettled") => {}
            result => return result,
        }
        let settle = InboxSettleOptions {
            fence: options.fence.clone(),
            guard: options.guard.clone(),
        };
        self.inbox.settle_tail(outbox_id, settle).await?;
        self.inbox.append(outbox_id, input, options).await
    }
}

/// Whether `error` is the inbox's `REVISION_STALE` for `reason`.
fn is_stale(error: &OrreryError, reason: &str) -> bool {
    error.is(ErrorCode::RevisionStale) && error.detail("reason").and_then(Json::as_str) == Some(reason)
}

fn intent_of<I, O>(outbox_id: &str, item: InboxItem<EffectRecord<I, O>>) -> Result<I> {
    match item.body {
        EffectRecord::Intent(intent) => Ok(intent),
        EffectRecord::Outcome(_) => Err(unreadable(outbox_id, "an outcome under an intent's key", item.seq)),
    }
}

fn recorded<I, O>(outbox_id: &str, appended: InboxAppended<EffectRecord<I, O>>) -> Result<RecordedOutcome<O>> {
    let InboxAppended { item, fresh } = appended;
    match item.body {
        EffectRecord::Outcome(outcome) => Ok(RecordedOutcome { outcome, fresh }),
        EffectRecord::Intent(_) => Err(unreadable(outbox_id, "an intent under an outcome's key", item.seq)),
    }
}

fn moved_since(outbox_id: &str, expected_seq: i64, next_seq: i64) -> OrreryError {
    OrreryError::new(
        ErrorCode::RevisionStale,
        format!("outbox {outbox_id} moved since the caller's check"),
    )
    .with_details(json!({
        "reason": "moved",
        "inboxId": outbox_id,
        "expectedSeq": expected_seq,
        "nextSeq": next_seq,
    }))
}

// ------------------------------------------------------------- feedback triggers

pub type FeedbackEffectRecord = EffectRecord<FeedbackEffectIntent, FeedbackEffectOutcome>;
pub type FeedbackEffectView = EffectView<FeedbackEffectIntent, FeedbackEffectOutcome>;
pub type FeedbackEffectOutbox = EffectOutbox<FeedbackEffectIntent, FeedbackEffectOutcome>;

impl EffectIntent for FeedbackEffectIntent {
    fn effect_id(&self) -> &str {
        self.effect_id()
    }

    fn kind(&self) -> &str {
        self.kind()
    }
}

impl EffectOutcome for FeedbackEffectOutcome {
    fn effect_id(&self) -> &str {
        self.effect_id()
    }

    fn kind(&self) -> &str {
        self.kind()
    }

    fn outcome(&self) -> EffectOutcomeKind {
        self.outcome()
    }
}

/// The item schema of the feedback-trigger outbox, for the inbox it is built on.
pub fn feedback_effect_record_schema(raw: Json) -> Result<FeedbackEffectRecord> {
    effect_record_schema(raw)
}

/// One outbox per enrolled repository, by its provider id (never its name).
pub fn feedback_outbox_id(repository_id: i64) -> Result<String> {
    if repository_id < 1 || !number::is_safe_integer(repository_id as f64) {
        return Err(OrreryError::new(
            ErrorCode::InboxInvalid,
            format!("{repository_id} is not a repository id"),
        )
        .with_details(json!({ "reason": "inbox-id" })));
    }
    Ok(format!("github-{repository_id}"))
}

// ------------------------------------------------------------- hooks

/// The directory under a store root that holds `http` hooks' effect outboxes (#1942).
pub const HOOK_EFFECT_OUTBOX_DIR: &str = "hook-effects";

pub type HookHttpEffectRecord = EffectRecord<HookHttpEffectIntent, HookHttpEffectOutcome>;
pub type HookHttpEffectView = EffectView<HookHttpEffectIntent, HookHttpEffectOutcome>;
pub type HookHttpEffectOutbox = EffectOutbox<HookHttpEffectIntent, HookHttpEffectOutcome>;

impl EffectIntent for HookHttpEffectIntent {
    fn effect_id(&self) -> &str {
        &self.effect_id
    }

    fn kind(&self) -> &str {
        Self::KIND
    }
}

impl EffectOutcome for HookHttpEffectOutcome {
    fn effect_id(&self) -> &str {
        &self.effect_id
    }

    fn kind(&self) -> &str {
        Self::KIND
    }

    fn outcome(&self) -> EffectOutcomeKind {
        match self.outcome {
            HookHttpEffectOutcomeOutcome::Success => EffectOutcomeKind::Success,
            HookHttpEffectOutcomeOutcome::Failed => EffectOutcomeKind::Failed,
            HookHttpEffectOutcomeOutcome::Uncertain => EffectOutcomeKind::Uncertain,
            HookHttpEffectOutcomeOutcome::Held => EffectOutcomeKind::Held,
        }
    }
}

/// The item schema of the hooks' outbox, for the inbox it is built on.
pub fn hook_http_effect_record_schema(raw: Json) -> Result<HookHttpEffectRecord> {
    effect_record_schema(raw)
}

/// One outbox per hook journal (`hook_journal_id`): the effects of the deliveries that journal
/// holds. The journal id is already a portable file name, the inbox's own rule.
pub fn hook_outbox_id(journal_id: &str) -> &str {
    journal_id
}

pub type HookMcpEffectRecord = EffectRecord<HookMcpEffectIntent, HookMcpEffectOutcome>;
pub type HookMcpEffectView = EffectView<HookMcpEffectIntent, HookMcpEffectOutcome>;
pub type HookMcpEffectOutbox = EffectOutbox<HookMcpEffectIntent, HookMcpEffectOutcome>;

impl EffectIntent for HookMcpEffectIntent {
    fn effect_id(&self) -> &str {
        &self.effect_id
    }

    fn kind(&self) -> &str {
        Self::KIND
    }
}

impl EffectOutcome for HookMcpEffectOutcome {
    fn effect_id(&self) -> &str {
        &self.effect_id
    }

    fn kind(&self) -> &str {
        Self::KIND
    }

    fn outcome(&self) -> EffectOutcomeKind {
        match self.outcome {
            HookMcpEffectOutcomeOutcome::Success => EffectOutcomeKind::Success,
            HookMcpEffectOutcomeOutcome::Failed => EffectOutcomeKind::Failed,
            HookMcpEffectOutcomeOutcome::Uncertain => EffectOutcomeKind::Uncertain,
            HookMcpEffectOutcomeOutcome::Held => EffectOutcomeKind::Held,
        }
    }
}
