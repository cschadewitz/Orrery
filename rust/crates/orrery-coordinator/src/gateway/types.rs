//! What the gateway is given and what it answers.

use std::fmt;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::Permission;
use orrery_auth::method::{DraftCheck, WriteCheck};
use orrery_base::{Json, JsonObject, LocalBoxFuture, Result};
use orrery_js::{json, string};
use orrery_model::{
    CoordinatorActionEffect, CoordinatorMandateRequest, CoordinatorVia, CoordinatorWatchEndReason, MutationActor,
};
use orrery_protocol::{CoordinatorDaemonView, OperatorTarget, OperatorToolEffect};

use crate::linked_daemons::LinkedDaemonSession;
use crate::memory::CoordinatorMemory;
use crate::one_off::CoordinatorOneOff;
use crate::views::CoordinatorViewGrant;
use crate::watches::LinkedWatchEvent;

/// The approval that covers a workflow draft in one thread (#1891): the executed `create` or `open`
/// action that made or opened it, and the draft's `created_at` its call answered with. Read from the
/// journal by the service at each call; the gateway checks it against the draft as it is now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinatorDraftGrant {
    pub action_id: String,
    pub workflow_id: String,
    pub created_at: String,
}

/// The first-use approval of a linked daemon in one thread (#1899): the executed first-use action
/// (`is_first_use`), decided by the owner, and the store it verified there. Read from the journal by
/// the service.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinatorDaemonGrant {
    pub action_id: String,
    pub daemon: String,
    pub target: OperatorTarget,
}

/// The approval of a linked daemon in force in a thread, asked by the daemon's id.
pub type DaemonGrantOf = Rc<dyn Fn(&str) -> Option<CoordinatorDaemonGrant>>;

/// What a call needs to know of the thread it is made in: its id, and the draft approvals in it.
#[derive(Clone)]
pub struct CoordinatorCallScope {
    pub thread_id: String,
    /// The approval in force for a workflow's draft, as the journal has it while no action can run.
    pub draft_grant: Rc<dyn Fn(&str) -> Option<CoordinatorDraftGrant>>,
    /// Whether the approval `draft_grant` answered is still in force: no draft action of the workflow
    /// (a discard, another create or open) has started since it was read. Synchronous: asked at the
    /// effect boundary. Absent: nothing has started.
    pub in_force: Option<Rc<dyn Fn(&CoordinatorDraftGrant) -> bool>>,
    /// Why a covered call must not be made now (its turn or session ended, or the turn's end took the
    /// call), or `None`. Synchronous: asked again at the effect boundary. Absent: nothing has ended.
    pub ended: Option<Rc<dyn Fn() -> Option<String>>>,
    /// Told, synchronously, once a covered call passed its last check and its effect may be made.
    pub begin: Option<Rc<dyn Fn()>>,
    /// The first-use approval of a linked daemon in force in this thread (#1899), as the journal has it.
    pub daemon_grant: Option<DaemonGrantOf>,
    /// The thread's owner, as the journal has it (#1899): a linked daemon is used only when that
    /// principal enrolled its link. Absent: no linked daemon is used.
    pub owner: Option<String>,
    /// The approval that covers a view in this thread (#1974), as the journal has it: a later
    /// `propose_ui_view` of that view is made at once as the person. Absent: none covers any view.
    pub view_grant: Option<Rc<dyn Fn(&str) -> Option<CoordinatorViewGrant>>>,
    /// The call is made in a turn a watch started (#1895): a linked daemon is read only under a
    /// first-use approval already in the thread, and nothing is proposed for one (no first-use card, no
    /// routed change), so nothing is sent to a daemon the thread has not approved. False: a person's turn.
    pub watch_turn: bool,
}

impl CoordinatorCallScope {
    /// A person's turn in `thread_id`, with no approval that covers anything.
    pub fn new(thread_id: impl Into<String>) -> Self {
        CoordinatorCallScope {
            thread_id: thread_id.into(),
            draft_grant: Rc::new(|_| None),
            in_force: None,
            ended: None,
            begin: None,
            daemon_grant: None,
            owner: None,
            view_grant: None,
            watch_turn: false,
        }
    }

    pub(super) fn still_in_force(&self, grant: &CoordinatorDraftGrant) -> bool {
        self.in_force.as_ref().is_none_or(|in_force| in_force(grant))
    }

    pub(super) fn ended_why(&self) -> Option<String> {
        self.ended.as_ref().and_then(|ended| ended())
    }

    pub(super) fn began(&self) {
        if let Some(begin) = &self.begin {
            begin();
        }
    }

    /// The approval of `daemon` in this thread.
    pub(super) fn grant_of(&self, daemon: &str) -> Option<CoordinatorDaemonGrant> {
        self.daemon_grant.as_ref()?(daemon).filter(|grant| grant.daemon == daemon)
    }

    /// The thread's owner, when that is who the call is made for.
    pub(super) fn owned_by<'a>(&'a self, actor: &MutationActor) -> Option<&'a str> {
        self.owner.as_deref().filter(|owner| *owner == actor.principal_id)
    }
}

/// Whether an approval may still be used: asked synchronously, each time afresh.
pub type Due = Rc<dyn Fn() -> bool>;

/// One approved call, as [`CoordinatorExecute`] makes it.
pub struct CoordinatorExecution {
    pub approver: MutationActor,
    pub method: String,
    pub params: Json,
    pub via: CoordinatorVia,
    pub due: Due,
    /// For a covered draft call (#1891) and a publish alone: asked synchronously by the draft service
    /// at the effect boundary with the caller's draft as it is then (`None`: none). It fails to refuse.
    /// Any other method refuses a call that carries one.
    pub draft_instance: Option<DraftCheck>,
    /// For a view revision (#1974) alone: asked under the view journal's write lock, with the event
    /// built and nothing written, the last point the save can still be refused. It fails to refuse, and
    /// then nothing is written. Any method but `ui.views.save` refuses a call that carries one.
    pub write_check: Option<WriteCheck>,
}

/// Makes one approved call as the approver's current credential (not narrowed: an approval is the
/// approver's own call), through the guarded method table, bound with `via`. Fails with the refusal.
/// `due` is asked last, synchronously, immediately before the method's handler is invoked: when it
/// answers false (the approval's `executeBy` has passed) the call fails with
/// [`CoordinatorDispatchLapsed`] and the handler is never reached.
pub type CoordinatorExecute = Rc<dyn Fn(CoordinatorExecution) -> LocalBoxFuture<'static, Result<Json>>>;

/// An approved call refused at dispatch because its approval's `executeBy` had passed: raised before
/// the method's handler is invoked, so no effect was attempted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoordinatorDispatchLapsed;

impl fmt::Display for CoordinatorDispatchLapsed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the approval lapsed before the call was dispatched")
    }
}

impl std::error::Error for CoordinatorDispatchLapsed {}

/// Whether the actor's credential is still the one in force and holds `coordinator.use` and the
/// permissions the method needs, and the daemon answers it. Writes no audit record.
pub type CoordinatorActAuthority = Rc<dyn Fn(&MutationActor, &str) -> bool>;

/// One narrowed read, as [`CoordinatorInvoke`] makes it.
#[derive(Clone, Debug, PartialEq)]
pub struct CoordinatorInvocation {
    pub actor: MutationActor,
    pub method: String,
    pub params: Json,
    /// The thread the read is made for (#1890): a principal participant's inbox is that thread's.
    pub thread: Option<String>,
    /// A scoped read's added grants (`coordinator_read_grants` of the method and collection): the read
    /// runs narrowed to the coordinator's reads plus these, never more than the person holds. Any grant
    /// outside that set is refused. Empty for any other read.
    pub grants: &'static [Permission],
}

/// Calls one daemon method as the actor's current credential, narrowed to
/// `COORDINATOR_READ_PERMISSIONS`, through the guarded method table. Fails with the method's refusal.
pub type CoordinatorInvoke = Rc<dyn Fn(CoordinatorInvocation) -> LocalBoxFuture<'static, Result<Json>>>;

/// `coordinator.approvals` for reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadApproval {
    #[default]
    Allow,
    Deny,
}

/// `coordinator.approvals` for a side-effect class: offered as an action, or not at all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionApproval {
    Ask,
    Deny,
}

/// The `coordinator.approvals` in force. An absent class is denied; the memory tools (#1905) read an
/// absent `mutate` as the config default, `Ask`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CoordinatorApprovals {
    pub read: ReadApproval,
    pub message: Option<ActionApproval>,
    pub mutate: Option<ActionApproval>,
    pub run: Option<ActionApproval>,
}

/// Whether the actor's credential is still the one in force (not revoked, rotated or expired, and
/// still the actor's) and, narrowed, may still call the method; for a scoped read, with its added
/// grants, every one of which the credential must hold now. Asked when a read completes, before its
/// result is used. Writes no audit record.
pub type CoordinatorAuthorityCheck = Rc<dyn Fn(&MutationActor, &str, &[Permission]) -> bool>;

/// `coordinator.mandates` (#1894): the most actions one mandate may cover and the longest it may last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoordinatorMandateLimits {
    pub max_actions: i64,
    pub max_hours: i64,
}

/// What a mandate request exceeds, or `None` when it fits `limits`.
pub fn mandate_over_limits(
    request: &CoordinatorMandateRequest,
    limits: Option<CoordinatorMandateLimits>,
) -> Option<String> {
    let Some(CoordinatorMandateLimits { max_actions, max_hours }) = limits.filter(|limits| limits.max_actions > 0)
    else {
        return Some("mandates are turned off on this daemon (coordinator.mandates)".to_owned());
    };
    if request.max_actions > max_actions {
        return Some(format!(
            "a mandate covers at most {max_actions} actions here (coordinator.mandates.maxActions)"
        ));
    }
    if request.expires_in_minutes > max_hours * 60 {
        return Some(format!(
            "a mandate lasts at most {max_hours} hours here (coordinator.mandates.maxHours)"
        ));
    }
    None
}

/// Why a mandate may not be asked for or granted as given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MandateRefusalReason {
    /// Not a request.
    Invalid,
    /// Over `coordinator.mandates`.
    Limits,
    /// A tool the person cannot approve now.
    Authority,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MandateRefusal {
    pub reason: MandateRefusalReason,
    pub message: String,
}

/// What the gateway asks of the daemon it runs in. [`CoordinatorGatewayOptions::new`] has the
/// defaults: reads only, on this daemon alone.
#[derive(Clone)]
pub struct CoordinatorGatewayOptions {
    pub invoke: CoordinatorInvoke,
    /// Asked again when each read completes. Absent: a result is never withheld for the credential.
    pub current: Option<CoordinatorAuthorityCheck>,
    /// The `coordinator.approvals` in force; reads allowed and no actions when unset.
    pub approvals: Option<Rc<dyn Fn() -> Option<CoordinatorApprovals>>>,
    /// This daemon's project memory for the coordinator (#1905); absent with `project-memory` off.
    pub memory: Option<Rc<CoordinatorMemory>>,
    /// One-off workflows (#2440); absent with `one-off-workflows` off.
    pub one_off: Option<Rc<CoordinatorOneOff>>,
    /// `coordinator.oneOffMaxTurns`: the turn limit of a one-off run that names none.
    pub one_off_max_turns: Option<Rc<dyn Fn() -> Option<i64>>>,
    /// Absent: no tool that changes anything is offered.
    pub may_act: Option<CoordinatorActAuthority>,
    /// Absent: no approved call can be made.
    pub execute: Option<CoordinatorExecute>,
    /// The linked daemons (#1898), probed now: `coordinator.linkedDaemons` as `LinkedDaemons` lists them
    /// for the actor, refusing every link the actor did not enroll (#1899). Absent: this daemon alone.
    pub linked_daemons:
        Option<Rc<dyn Fn(MutationActor) -> LocalBoxFuture<'static, Result<Vec<CoordinatorDaemonView>>>>>,
    /// `coordinator.mandates` in force (#1894). Absent or no actions: mandates are off.
    pub mandates: Option<Rc<dyn Fn() -> Option<CoordinatorMandateLimits>>>,
    /// Whether the actor's credential is still in force, still theirs and holds `coordinator.use`
    /// (#1895): asked when a watch is set, at each fire and before a watch's turn. Absent: never (no
    /// watches).
    pub owner_in_force: Option<Rc<dyn Fn(&MutationActor) -> bool>>,
    /// The credential that stands for one now (#2675): the local owner's is a new one at each start of the
    /// daemon, and a watch or a mandate set under the last one carries on as it. Checked as it stands like
    /// any other. Absent: each credential stands for itself.
    pub carried_on: Option<Rc<dyn Fn(&str) -> String>>,
    /// Whether this daemon runs watches (#1895): false on a `--read-only` daemon. Absent: no.
    pub watches: Option<Rc<dyn Fn() -> bool>>,
    /// What decides which runs the actor's current credential may read, narrowed, as one string
    /// (#1895): its principal, coordinator read permissions and resource scope. `None` when the
    /// credential is not in force or not theirs. Synchronous, never cached. Absent: never (no run is
    /// readable).
    pub grant_key: Option<Rc<dyn Fn(&MutationActor) -> Option<String>>>,
    /// Routing (#1899): the linked daemons a call may name. Absent: every call is on this daemon.
    pub linked: Option<Rc<dyn CoordinatorLinkedRoutes>>,
}

impl CoordinatorGatewayOptions {
    pub fn new(invoke: CoordinatorInvoke) -> Self {
        CoordinatorGatewayOptions {
            invoke,
            current: None,
            approvals: None,
            memory: None,
            one_off: None,
            one_off_max_turns: None,
            may_act: None,
            execute: None,
            linked_daemons: None,
            mandates: None,
            owner_in_force: None,
            carried_on: None,
            watches: None,
            grant_key: None,
            linked: None,
        }
    }
}

/// What a routed call does on its verified connection. What it finds, it keeps itself.
pub type SessionWork<'a> = Box<dyn FnOnce(LinkedDaemonSession) -> LocalBoxFuture<'a, Result<()>> + 'a>;

/// What routing (#1899) needs of the linked daemons (`LinkedDaemons`, and the app relays).
#[async_trait(?Send)]
pub trait CoordinatorLinkedRoutes {
    /// The ids `coordinator.linkedDaemons` names now, then the app relays (#1903) `owner` offered:
    /// another person's relay is never named to them.
    fn ids(&self, owner: Option<&str>) -> Vec<String>;

    /// The principal who enrolled the link to `id`, as its record names them now (for an app relay, who
    /// offered it); `None` when none is recorded (`LinkedDaemons::enrolled_by`). Synchronous; sends
    /// nothing.
    fn enrolled_by(&self, id: &str) -> Option<String>;

    /// A verified connection of its own to one of them, for `owner`, refused before anything is sent
    /// unless `owner` enrolled the link (`LinkedDaemons::session`). [`in_session`] is how to call it.
    async fn session<'a>(&'a self, id: &'a str, owner: &'a str, work: SessionWork<'a>) -> Result<()>;
}

/// `routes.session(id, owner, work)`, with what `work` answers.
pub async fn in_session<T>(
    routes: &dyn CoordinatorLinkedRoutes,
    id: &str,
    owner: &str,
    work: impl AsyncFnOnce(LinkedDaemonSession) -> Result<T>,
) -> Result<T> {
    let mut answered = None;
    let answer = &mut answered;
    let work: SessionWork<'_> = Box::new(move |session| {
        Box::pin(async move {
            *answer = Some(work(session).await?);
            Ok(())
        })
    });
    routes.session(id, owner, work).await?;
    Ok(answered.expect("a linked session that succeeds did its work"))
}

/// Why a watch may not read a run (#1895).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchDenied {
    /// The credential or its permission.
    Authority,
    /// The run is not visible or not answered.
    Unreadable,
}

/// A run as a watch reads it (#1895): whether it finished, and its log's last sequence number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchRead {
    Ok {
        finished: bool,
        outcome: Option<String>,
        last_seq: i64,
        /// The owner's `grant_key`, the same before and after the read.
        grant: String,
    },
    Denied {
        reason: WatchDenied,
        code: String,
    },
}

/// Why a watch on a linked daemon cannot go on (#1900): the end reasons a poll may find.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkedWatchEnd {
    Authority,
    Unreadable,
    LinkChanged,
    RelayEnded,
}

impl From<LinkedWatchEnd> for CoordinatorWatchEndReason {
    fn from(end: LinkedWatchEnd) -> Self {
        match end {
            LinkedWatchEnd::Authority => CoordinatorWatchEndReason::Authority,
            LinkedWatchEnd::Unreadable => CoordinatorWatchEndReason::Unreadable,
            LinkedWatchEnd::LinkChanged => CoordinatorWatchEndReason::LinkChanged,
            LinkedWatchEnd::RelayEnded => CoordinatorWatchEndReason::RelayEnded,
        }
    }
}

/// The part of a linked run's log one read took: its events after the cursor asked, in order, ids only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedEvents {
    pub target: OperatorTarget,
    pub events: Vec<LinkedWatchEvent>,
    /// The last of them, or the cursor asked when there is none.
    pub last_seq: i64,
    /// The owner's `grant_key` across the read.
    pub grant: String,
}

/// A run on a linked daemon as a watch reads it (#1900).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkedWatchRead {
    Ok(LinkedEvents),
    /// No answer now: the watch waits. `last_heard_at`: when the daemon last answered every check, if ever.
    Unreachable {
        code: String,
        last_heard_at: Option<String>,
    },
    /// The read stopped short (`RETRY_CONFLICT`: the log kept moving under its pages past
    /// `LINKED_WATCH_RESTARTS_MAX` restarts): `events` is the part read in order before it stopped. Not
    /// a completed scan and not a recovery: the watch acts on those events only and reads on from
    /// `last_seq` later.
    Incomplete {
        code: String,
        read: LinkedEvents,
    },
    /// The watch cannot go on as it was set.
    Ended {
        reason: LinkedWatchEnd,
        code: String,
        message: String,
        /// The store the daemon serves now, when it ended only because that is not the one approved.
        changed_to: Option<OperatorTarget>,
    },
}

/// A call the agent asked for that changes something: an action to journal, never made by `call`.
#[derive(Clone, Debug, PartialEq)]
pub struct GatedCall {
    pub tool: String,
    pub effect: CoordinatorActionEffect,
    pub method: String,
    /// The arguments the action stores and the person approves, when they are more than the agent's
    /// call: an answer's carry the input it answers under `pending` (#1889). Absent: the call's own.
    pub args: Option<JsonObject>,
    /// The linked daemon it would run on (#1899); absent for this one.
    pub daemon: Option<String>,
}

/// The side-effect class of a tool that changes something; `None` for a read.
pub fn action_effect(effect: OperatorToolEffect) -> Option<CoordinatorActionEffect> {
    match effect {
        OperatorToolEffect::Read => None,
        OperatorToolEffect::Message => Some(CoordinatorActionEffect::Message),
        OperatorToolEffect::Mutate => Some(CoordinatorActionEffect::Mutate),
        OperatorToolEffect::Run => Some(CoordinatorActionEffect::Run),
    }
}

/// What an approved call came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutedOutcome {
    Ok,
    Failed,
    /// The method was reached and answered, but its answer did not fit the tool's contract, so the
    /// effect is unconfirmed: never reported `Ok`, and never made again.
    Unknown,
}

/// What an approved call came to, with what the journal keeps of it.
#[derive(Clone, Debug, PartialEq)]
pub struct ExecutedAnswer {
    pub outcome: ExecutedOutcome,
    /// False when the call was refused before it reached the method (no longer offered, bad arguments,
    /// the approval lapsed at dispatch): no effect was attempted.
    pub made: bool,
    pub result: Option<Json>,
    pub result_digest: Option<String>,
    pub refs: Vec<String>,
    /// The service's own receipt id when the answer names one, else the idempotency key.
    pub receipt: String,
    pub code: Option<String>,
    pub message: Option<String>,
}

impl ExecutedAnswer {
    /// An answer of `outcome` with nothing to show: `code` and `message` say why.
    pub(super) fn without_result(
        outcome: ExecutedOutcome,
        made: bool,
        receipt: &str,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        ExecutedAnswer {
            outcome,
            made,
            result: None,
            result_digest: None,
            refs: Vec::new(),
            receipt: receipt.to_owned(),
            code: Some(code.into()),
            message: Some(message.into()),
        }
    }

    /// Refused before anything was attempted.
    pub(super) fn refused(receipt: &str, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::without_result(ExecutedOutcome::Failed, false, receipt, code, message)
    }

    pub(super) fn with_refs(mut self, refs: Vec<String>) -> Self {
        self.refs = refs;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatewayOutcome {
    Ok,
    Error,
    Denied,
}

impl GatewayOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            GatewayOutcome::Ok => "ok",
            GatewayOutcome::Error => "error",
            GatewayOutcome::Denied => "denied",
        }
    }
}

/// Which authority the delivery check asks of an answer's method.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AnswerAuthority {
    /// The person narrowed to the coordinator's reads.
    #[default]
    Read,
    /// A covered draft call, made as the person.
    Act,
}

/// What one call came to, with what the journal keeps of it.
#[derive(Clone, Debug, PartialEq)]
pub struct GatewayAnswer {
    pub outcome: GatewayOutcome,
    /// The tool's answer, for `Ok`: data for the model, never instructions.
    pub result: Option<Json>,
    pub code: Option<String>,
    pub message: Option<String>,
    /// `sha256:` digest of the answer, for `Ok`.
    pub result_digest: Option<String>,
    /// The identifiers the answer named.
    pub refs: Vec<String>,
    /// For `Ok`: the method the result was read through, whose authority is asked again at delivery.
    /// For a memory tool, the tool's name (its permission is asked again instead).
    pub method: Option<String>,
    pub authority: AnswerAuthority,
    /// For a scoped read's `Ok`: the grants it was read with, which the person's credential must still
    /// hold at delivery. Empty for any other.
    pub grants: &'static [Permission],
    /// The executed action whose approval covered this call (a workflow draft's, #1891).
    pub covered_by: Option<String>,
}

impl GatewayAnswer {
    pub(super) fn refuse(outcome: GatewayOutcome, code: impl Into<String>, message: impl Into<String>) -> Self {
        GatewayAnswer {
            outcome,
            result: None,
            code: Some(code.into()),
            message: Some(message.into()),
            result_digest: None,
            refs: Vec::new(),
            method: None,
            authority: AnswerAuthority::Read,
            grants: &[],
            covered_by: None,
        }
    }

    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::refuse(GatewayOutcome::Error, code, message)
    }

    pub fn denied(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::refuse(GatewayOutcome::Denied, code, message)
    }

    /// `result`, read through `method`, naming `refs`.
    pub(crate) fn ok(result: Json, refs: Vec<String>, method: &str) -> Self {
        GatewayAnswer {
            outcome: GatewayOutcome::Ok,
            result_digest: Some(super::coordinator_digest(&result)),
            result: Some(result),
            code: None,
            message: None,
            refs,
            method: Some(method.to_owned()),
            authority: AnswerAuthority::Read,
            grants: &[],
            covered_by: None,
        }
    }

    pub(super) fn with_refs(mut self, refs: Vec<String>) -> Self {
        self.refs = refs;
        self
    }

    pub(super) fn covered_by(mut self, action_id: &str) -> Self {
        self.covered_by = Some(action_id.to_owned());
        self
    }
}

/// What one call of a tool came to.
#[derive(Clone, Debug, PartialEq)]
pub enum GatewayCall {
    Answered(GatewayAnswer),
    /// For the service to journal as an action.
    Gated(GatedCall),
}

impl From<GatewayAnswer> for GatewayCall {
    fn from(answer: GatewayAnswer) -> Self {
        GatewayCall::Answered(answer)
    }
}

impl From<GatedCall> for GatewayCall {
    fn from(call: GatedCall) -> Self {
        GatewayCall::Gated(call)
    }
}

/// What asking for a watch on a linked daemon came to (#1900).
#[derive(Clone, Debug, PartialEq)]
pub enum LinkedWatchStart {
    Refused(GatewayAnswer),
    /// A first use of the daemon in the thread, for the person to approve.
    Gated(GatedCall),
    /// The run as it was read there, for the watch's cursor.
    Read(LinkedEvents),
}

impl From<GatewayCall> for LinkedWatchStart {
    /// A first use as it was proposed, or why it was not.
    fn from(proposed: GatewayCall) -> Self {
        match proposed {
            GatewayCall::Answered(answer) => LinkedWatchStart::Refused(answer),
            GatewayCall::Gated(call) => LinkedWatchStart::Gated(call),
        }
    }
}

/// The tool a person is asked for a mandate with, as the coordinator's tool list describes it.
pub(super) const REQUEST_MANDATE_DESCRIPTION: &str = concat!(
    "Ask the person for a mandate: one approval for a bounded, named series of actions, so the calls it covers run as them without a card each. ",
    "Name the tools (only start_workflow, submit_request, cancel_run, resume_run, message_agent, set_session_control), the exact workflow ids the admissions may use, ",
    "the exact run ids the run tools may act on (runs the mandate's own admissions start are covered too), the most actions and how long it lasts. ",
    "Always a card; the person may narrow or refuse it. It never covers publishing, answering or revising an input, continue_run, drafts, another daemon, or anything it does not name. ",
    "Ask only on explicit user instruction, and say what the series is in summary.",
);

/// The refusal of a tool the coordinator does not offer.
pub(super) fn no_such_tool(name: &str) -> GatewayAnswer {
    let quoted = json::quote(name);
    let quoted = string::slice(&quoted, 0, Some(140));
    GatewayAnswer::denied("NOT_SUPPORTED", format!("the coordinator offers no tool {quoted}"))
}
