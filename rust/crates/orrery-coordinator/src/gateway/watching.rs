//! Watches (#1895). `watch_run` and `notify_user` are the coordinator's own tools (never in the shared
//! registry, so never over MCP), offered while this daemon runs watches, reads are allowed and the
//! owner's credential holds `coordinator.use` and may read a run (`watches_offered`). The service makes
//! them; the gateway answers whether the owner is still in force (`owner_in_force`) and reads a watched
//! run as the owner, narrowed, through the guarded table (`watch_read`), asking the credential again
//! after the read. Each read names the owner's grant as it stood across it (`grant_key`), so a fire's
//! last check, at dispatch, can be synchronous: the credential still in force with that same grant
//! (`watch_grant_holds`), or the fire is withheld. A watch may name a linked daemon (#1900): it follows
//! the routing rules of `linked.rs` (the owner's own link, approved in the thread, a first use a card
//! and never one from a watch's turn) and is polled through `LinkedDaemons::session`
//! (`linked_watch_read`); its fires are checked against the link as well (`linked_watch_refusal`). In a
//! turn a watch started (`watch_turn`), a call that names a linked daemon reads it only under a
//! first-use approval already in the thread, after the same ownership checks as any routed read; a
//! first use or a routed change is refused there before any connection is opened, never proposed.

use std::fmt;
use std::rc::Rc;

use orrery_base::{JsonObject, OrreryError, Result, json};
use orrery_js::json;
use orrery_model::{COORDINATOR_WATCH_TOOL, MutationActor};
use orrery_protocol::{COORDINATOR_RELAY_ID, OPERATOR_MAX_PAGE_SIZE, OperatorTarget, OperatorToolDefinition};
use orrery_schema::Parse;
use serde::Deserialize;

use super::CoordinatorGateway;
use super::helpers::{error_code, is_denial};
use super::linked::{no_linked_daemon, routable, unreachable};
use super::types::*;
use crate::generated::coordinator_gateway;
use crate::linked_daemons::{BeforeSend, LinkedDaemonProblem, LinkedDaemonSession, LinkedSessionFailure};
use crate::schemas;
use crate::watches::{LINKED_WATCH_PAGES_MAX, LINKED_WATCH_RESTARTS_MAX, LinkedWatchEvent};
use orrery_delegation::remote_client::{RemoteFault, RemoteUnreachable};

/// The coordinator's read a watch on a linked daemon polls (#1900): a run's public events.
const LINKED_WATCH_TOOL: &str = "get_events";

/// What a poll keeps of an `operator.page` events page.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkedEventsPage {
    target: OperatorTarget,
    items: Vec<LinkedEventRow>,
    next_cursor: Option<String>,
    restart_required: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LinkedEventRow {
    kind: String,
    run_id: Option<String>,
    seq: Option<i64>,
    step_run_id: Option<String>,
}

/// Local authority found lost just before a linked watch's page would have been sent (#1900): nothing
/// was sent.
#[derive(Clone, Copy, Debug)]
struct LinkedWatchWithheld {
    reason: LinkedWatchEnd,
    code: &'static str,
}

impl fmt::Display for LinkedWatchWithheld {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the linked watch's read was withheld; nothing was sent")
    }
}

impl std::error::Error for LinkedWatchWithheld {}

/// The approval of a linked daemon as it stands now.
pub type ApprovalNow = Rc<dyn Fn() -> Option<CoordinatorDaemonGrant>>;

/// One read of a run on a linked daemon, for a watch (#1900).
#[derive(Clone)]
pub struct LinkedWatchAsk {
    pub actor: MutationActor,
    /// The thread's owner.
    pub owner: String,
    pub daemon: String,
    pub run_id: String,
    /// The cursor: events after this sequence number.
    pub after: i64,
    /// The thread's approval of the daemon the watch was set under.
    pub approved: Option<CoordinatorDaemonGrant>,
    /// The thread's approval as it stands now, asked before each page. Absent: `approved` still stands.
    pub approval: Option<ApprovalNow>,
}

/// The local authority a linked watch's read goes on under, asked before each page.
struct WatchAuthority {
    gateway: CoordinatorGateway,
    ask: LinkedWatchAsk,
    approved: CoordinatorDaemonGrant,
    grant: Option<String>,
}

impl WatchAuthority {
    /// The local authority for the next page, as it stands now: synchronous, sends nothing.
    fn lost(&self) -> Option<LinkedWatchWithheld> {
        let LinkedWatchAsk {
            actor, owner, daemon, ..
        } = &self.ask;
        if let Some(reason) = self
            .gateway
            .linked_watch_refusal(actor, daemon, owner, self.grant.as_deref())
        {
            let code = if reason == LinkedWatchEnd::Authority {
                "AUTH_INVALID"
            } else {
                "LINKED_DAEMON_REFUSED"
            };
            return Some(LinkedWatchWithheld { reason, code });
        }
        let now = match &self.ask.approval {
            Some(approval) => approval(),
            None => Some(self.approved.clone()),
        };
        (now.as_ref() != Some(&self.approved)).then_some(LinkedWatchWithheld {
            reason: LinkedWatchEnd::LinkChanged,
            code: "NOT_APPROVED",
        })
    }

    /// The same, as the session asks it just before a page is sent.
    fn before_send(self: &Rc<Self>) -> BeforeSend {
        let authority = self.clone();
        Box::new(move || authority.lost().map_or(Ok(()), |lost| Err(OrreryError::foreign(lost))))
    }
}

fn ended(reason: LinkedWatchEnd, code: impl Into<String>, message: impl Into<String>) -> LinkedWatchRead {
    LinkedWatchRead::Ended {
        reason,
        code: code.into(),
        message: message.into(),
        changed_to: None,
    }
}

fn withheld(daemon: &str, lost: LinkedWatchWithheld) -> LinkedWatchRead {
    ended(
        lost.reason,
        lost.code,
        format!(
            "the owner's authority, the link to {daemon} or the thread's approval changed while it was read; nothing more was sent"
        ),
    )
}

impl CoordinatorGateway {
    /// The credential that stands for `credential_id`, one a watch or a mandate was set under, now (#2675).
    pub fn carried_on(&self, credential_id: &str) -> String {
        match &self.options.carried_on {
            Some(carried_on) => carried_on(credential_id),
            None => credential_id.to_owned(),
        }
    }

    /// Whether `actor`'s credential is in force, still theirs, with `coordinator.use` (#1895).
    pub fn owner_in_force(&self, actor: &MutationActor) -> bool {
        self.options.owner_in_force.as_ref().is_some_and(|holds| holds(actor))
    }

    /// Whether `actor` is offered `watch_run` and `notify_user` now (#1895): this daemon runs watches,
    /// reads are allowed, and their credential holds `coordinator.use` and may read a run, narrowed.
    pub fn watches_offered(&self, actor: &MutationActor) -> bool {
        self.options.watches.as_ref().is_some_and(|watches| watches())
            && self.read_allowed()
            && self.owner_in_force(actor)
            && self
                .options
                .current
                .as_ref()
                .is_some_and(|current| current(actor, "runs.get", &[]))
    }

    fn grant_key(&self, actor: &MutationActor) -> Option<String> {
        self.options.grant_key.as_ref()?(actor)
    }

    /// Read a run as `actor`, narrowed, through the guarded table (every scope and run-visibility check
    /// applies), for a watch (#1895): whether it finished and where its log ends. Asked when a watch is
    /// set and at each fire. Never fails: a refusal is `Authority` (the credential or its permission) or
    /// `Unreadable` (the run is not visible or not answered); fail closed.
    pub async fn watch_read(&self, actor: &MutationActor, run_id: &str) -> WatchRead {
        let denied = |reason, code: String| WatchRead::Denied { reason, code };
        let authority = |code: &str| denied(WatchDenied::Authority, code.to_owned());
        if !self.watches_offered(actor) {
            return authority("AUTH_FORBIDDEN");
        }
        let Some(grant) = self.grant_key(actor) else {
            return authority("AUTH_INVALID");
        };
        let raw = match self
            .invoke(actor, "runs.get", json!({ "runId": run_id }), None, &[])
            .await
        {
            Ok(raw) => raw,
            Err(error) => {
                let code = error_code(&error);
                let reason = if is_denial(&code) {
                    WatchDenied::Authority
                } else {
                    WatchDenied::Unreadable
                };
                return denied(reason, code);
            }
        };
        // The credential may have changed while the read ran: asked again, with no await before the answer.
        if !self.watch_grant_holds(actor, Some(&grant)) {
            return authority("AUTH_INVALID");
        }
        let Ok(read) = coordinator_gateway::WatchRead::parse(&raw) else {
            return denied(WatchDenied::Unreadable, "PROTOCOL_MESSAGE".to_owned());
        };
        WatchRead::Ok {
            finished: read.run.finished_at.is_some() || read.run.outcome.is_some(),
            outcome: read.run.outcome,
            last_seq: read.last_seq,
            grant,
        }
    }

    /// Whether a run `watch_read` answered under `grant` is still `actor`'s to read, as far as can be
    /// told without reading it again (#1895): watches are still offered to them and their credential's
    /// grant is exactly the one that read saw. Synchronous, so a watch's turn can ask it with no await
    /// between the answer and the prompt. Any change of the grant answers false: fail closed.
    pub fn watch_grant_holds(&self, actor: &MutationActor, grant: Option<&str>) -> bool {
        grant.is_some() && self.watches_offered(actor) && self.grant_key(actor).as_deref() == grant
    }

    // --------------------------------------------------------------------- linked watches (#1900)

    /// The owner's grant as it stands now (#1900), for a watch on a linked daemon whose fire is about to
    /// wake the thread: the `grant_key` a later `watch_grant_holds` compares with, or `None` when watches
    /// are no longer offered to them. Synchronous; sends nothing.
    pub fn watch_grant(&self, actor: &MutationActor) -> Option<String> {
        self.watches_offered(actor).then(|| self.grant_key(actor)).flatten()
    }

    /// Why a watch on linked daemon `daemon` may not go on for a thread owned by `owner` (#1900), as far
    /// as can be told without sending anything: `Authority` when the owner's credential, its grant or
    /// the link's ownership no longer hold (ADR 0014), `LinkChanged` when the daemon is no longer one the
    /// owner may name, `RelayEnded` when it was an app relay that is no longer open. `None` when it may.
    /// Synchronous: asked under the thread's lock before a fire is recorded, and again at dispatch with
    /// no await before the prompt.
    pub fn linked_watch_refusal(
        &self,
        actor: &MutationActor,
        daemon: &str,
        owner: &str,
        grant: Option<&str>,
    ) -> Option<LinkedWatchEnd> {
        if !self.watch_grant_holds(actor, grant) || actor.principal_id != owner {
            return Some(LinkedWatchEnd::Authority);
        }
        let Some(linked) = &self.options.linked else {
            return Some(LinkedWatchEnd::LinkChanged);
        };
        if !linked.ids(Some(owner)).iter().any(|id| id == daemon) {
            return Some(if COORDINATOR_RELAY_ID.test(daemon) {
                LinkedWatchEnd::RelayEnded
            } else {
                LinkedWatchEnd::LinkChanged
            });
        }
        let readable = self.link_refusal(daemon, Some(owner)).is_none()
            && routable(LINKED_WATCH_TOOL).is_some_and(|tool| self.may_route(actor, tool));
        (!readable).then_some(LinkedWatchEnd::Authority)
    }

    /// Read a run on a linked daemon for a watch (#1900): on a verified connection of its own
    /// (`LinkedDaemons::session`, which checks the binding again before each call), never a probe. Before
    /// anything is sent: the owner's credential holds `coordinator.use` and may read runs (narrowed), the
    /// thread's owner enrolled the link (or offered the relay), and the thread approved the daemon
    /// (`approved`); on the connection: the store is the approved one. Then the run's public events after
    /// `after`, in order, kept as ids only.
    ///
    /// The local authority is asked again before each page is sent, synchronously and with nothing
    /// awaited between that and the send (the session's `before_send`): the owner's credential and grant,
    /// the link's ownership, and the thread's approval as `approval` says it is now (the poll's own, so a
    /// watch ended or a thread closed meanwhile withdraws it). Once any of them is lost no further page is
    /// sent, even on a connection that still answers, and the read ends for it. After the read, the
    /// owner's grant and the link are asked again with no await before the answer. Never fails.
    ///
    /// `Unreachable`: no answer now (the watch waits and says so). `Incomplete`: the log kept moving under
    /// the pages; what was read in order before then, and nothing inferred. `Ended`: the watch cannot go
    /// on as it was set: fail closed.
    pub async fn linked_watch_read(&self, ask: LinkedWatchAsk) -> LinkedWatchRead {
        let LinkedWatchAsk {
            actor,
            owner,
            daemon,
            run_id,
            approved,
            ..
        } = &ask;
        if !self.watches_offered(actor) {
            return ended(
                LinkedWatchEnd::Authority,
                "AUTH_FORBIDDEN",
                "the owner may no longer watch runs",
            );
        }
        let grant = self.grant_key(actor);
        match self.linked_watch_refusal(actor, daemon, owner, grant.as_deref()) {
            None => {}
            Some(LinkedWatchEnd::Authority) => {
                let not_owned = self.link_refusal(daemon, Some(owner));
                let (code, message) = not_owned.map_or((None, None), |refusal| (refusal.code, refusal.message));
                return ended(
                    LinkedWatchEnd::Authority,
                    code.unwrap_or_else(|| "AUTH_INVALID".to_owned()),
                    message.unwrap_or_else(|| "the owner's credential no longer holds".to_owned()),
                );
            }
            Some(LinkedWatchEnd::RelayEnded) => {
                return ended(
                    LinkedWatchEnd::RelayEnded,
                    "LINKED_DAEMON_UNREACHABLE",
                    format!("the app relay {daemon} ended"),
                );
            }
            Some(reason) => {
                return ended(
                    reason,
                    "NOT_SUPPORTED",
                    format!("{daemon} is no longer a linked daemon this thread may use"),
                );
            }
        }
        let Some(approved) = approved.clone().filter(|approved| approved.daemon == *daemon) else {
            return ended(
                LinkedWatchEnd::LinkChanged,
                "NOT_APPROVED",
                format!("this thread has no approval to use {daemon}"),
            );
        };
        let (Some(tool), Some(linked)) = (routable(LINKED_WATCH_TOOL), &self.options.linked) else {
            return ended(
                LinkedWatchEnd::LinkChanged,
                "NOT_SUPPORTED",
                format!("{daemon} is no longer a linked daemon this thread may use"),
            );
        };
        let authority = Rc::new(WatchAuthority {
            gateway: self.clone(),
            ask: ask.clone(),
            approved,
            grant,
        });
        let answered = in_session(&**linked, daemon, owner, async |session| {
            read_events(&session, tool, &authority).await
        })
        .await;
        let read = match answered {
            Ok(read) => read,
            Err(error) => return failed_read(daemon, run_id, &error),
        };
        let (LinkedWatchRead::Ok(events) | LinkedWatchRead::Incomplete { read: events, .. }) = &read else {
            return read;
        };
        // The owner and the link as they stand now, with no await before the answer.
        match self.linked_watch_refusal(actor, daemon, owner, Some(&events.grant)) {
            Some(reason) => ended(
                reason,
                "AUTH_INVALID",
                format!("the owner's authority or the link to {daemon} changed while it was read"),
            ),
            None => read,
        }
    }

    /// `watch_run` naming linked daemon `daemon` (#1900), in a person's turn: the same ownership and
    /// first-use rules as any routed call. The link must be the thread owner's; without the thread's
    /// approval to use the daemon the call is proposed as a first use (a card), and in a turn a watch
    /// started it is refused instead, with nothing sent. With the approval, the run is read there as a
    /// watch reads it, for its cursor. Never fails.
    pub async fn linked_watch_start(
        &self,
        actor: &MutationActor,
        daemon: &str,
        run_id: &str,
        asked: &JsonObject,
        scope: &CoordinatorCallScope,
    ) -> LinkedWatchStart {
        let refused = LinkedWatchStart::Refused;
        let owner = scope.owned_by(actor);
        if self.named_link(daemon, owner).is_none() {
            return refused(no_linked_daemon(daemon));
        }
        if let Some(not_owned) = self.link_refusal(daemon, owner) {
            return refused(not_owned);
        }
        let owner = owner.unwrap_or_default();
        if !routable(LINKED_WATCH_TOOL).is_some_and(|tool| self.may_route(actor, tool)) {
            return refused(GatewayAnswer::denied(
                "AUTH_FORBIDDEN",
                format!("the coordinator may not read runs for the person, here or on {daemon}"),
            ));
        }
        let Some(approved) = scope.grant_of(daemon) else {
            if scope.watch_turn {
                return refused(GatewayAnswer::denied(
                    "WATCH_TURN",
                    format!(
                        "this thread has no approval to use {daemon}, and a turn a watch started asks for none; nothing was sent to it"
                    ),
                ));
            }
            let proposed = self
                .propose_first_use(actor, COORDINATOR_WATCH_TOOL, daemon, asked, owner)
                .await;
            return proposed.into();
        };
        let approval: ApprovalNow = {
            let (scope, daemon) = (scope.clone(), daemon.to_owned());
            Rc::new(move || scope.grant_of(&daemon))
        };
        let read = self
            .linked_watch_read(LinkedWatchAsk {
                actor: actor.clone(),
                owner: owner.to_owned(),
                daemon: daemon.to_owned(),
                run_id: run_id.to_owned(),
                after: -1,
                approved: Some(approved.clone()),
                approval: Some(approval),
            })
            .await;
        refused(match read {
            LinkedWatchRead::Ok(events) => return LinkedWatchStart::Read(events),
            // A watch starts from a complete read only: its cursor is the log's end, never a guess at it.
            LinkedWatchRead::Incomplete { code, .. } => GatewayAnswer::error(
                code,
                format!("run {run_id}'s log on {daemon} kept moving while it was read; no watch was set. Try again."),
            ),
            LinkedWatchRead::Unreachable { last_heard_at, .. } => unreachable(&LinkedSessionFailure {
                reason: LinkedDaemonProblem::Unreachable,
                message: format!("{daemon} could not be reached; no watch was set."),
                sent: false,
                last_heard_at,
            }),
            // The daemon serves another store than the one approved (#2255): asked for again, as a routed
            // call is.
            LinkedWatchRead::Ended {
                changed_to: Some(target),
                ..
            } if !scope.watch_turn => {
                let (tool, replaces) = (COORDINATOR_WATCH_TOOL, Some(&approved.target));
                return self.first_use_of(actor, tool, daemon, asked, &target, replaces).into();
            }
            LinkedWatchRead::Ended {
                reason, code, message, ..
            } => {
                let outcome = if reason == LinkedWatchEnd::Authority {
                    GatewayOutcome::Denied
                } else {
                    GatewayOutcome::Error
                };
                GatewayAnswer::refuse(outcome, code, format!("{message}; no watch was set"))
            }
        })
    }
}

/// The run's events after the cursor, page by page, on a verified connection.
async fn read_events(
    session: &LinkedDaemonSession,
    tool: &OperatorToolDefinition,
    authority: &Rc<WatchAuthority>,
) -> Result<LinkedWatchRead> {
    let LinkedWatchAsk {
        daemon, run_id, after, ..
    } = &authority.ask;
    if session.target != authority.approved.target {
        return Ok(LinkedWatchRead::Ended {
            reason: LinkedWatchEnd::LinkChanged,
            code: "TARGET_CHANGED".to_owned(),
            message: format!("{daemon} now serves another store than the one approved"),
            changed_to: Some(session.target.clone()),
        });
    }
    if !session.tools.iter().any(|offered| offered == tool.name) {
        return Ok(ended(
            LinkedWatchEnd::Authority,
            "AUTH_FORBIDDEN",
            format!("{daemon} no longer lets the coordinator read a run's events"),
        ));
    }
    let mut read = LinkedEvents {
        target: session.target.clone(),
        events: Vec::new(),
        last_seq: *after,
        grant: authority.grant.clone().unwrap_or_default(),
    };
    let mut cursor: Option<String> = None;
    let (mut restarts, mut pages) = (0, 0);
    loop {
        // The local authority before this page: asked here, and again just before it is sent.
        if let Some(lost) = authority.lost() {
            return Ok(withheld(daemon, lost));
        }
        let mut params = json!({
            "target": session.target,
            "collection": tool.collection.map(|collection| collection.as_str()),
            "runId": run_id,
            "limit": OPERATOR_MAX_PAGE_SIZE,
        });
        if let Some(cursor) = &cursor {
            params["cursor"] = cursor.as_str().into();
        }
        let raw = match session
            .calls
            .call(tool.method(), params, Some(authority.before_send()))
            .await
        {
            Ok(raw) => raw,
            Err(error) => {
                return match error.downcast_ref::<LinkedWatchWithheld>() {
                    Some(lost) => Ok(withheld(daemon, *lost)),
                    None => Err(error),
                };
            }
        };
        let page = schemas::tool_output(tool, &raw).and_then(|page| json::from_value::<LinkedEventsPage>(page).ok());
        let Some(page) = page else {
            return Ok(ended(
                LinkedWatchEnd::Unreadable,
                "PROTOCOL_MESSAGE",
                format!("{daemon} returned an invalid page"),
            ));
        };
        if page.target != session.target {
            return Ok(ended(
                LinkedWatchEnd::LinkChanged,
                "TARGET_CHANGED",
                format!("{daemon} answered for another store than it discovered"),
            ));
        }
        if page.restart_required {
            // The log moved while it was paged: read it again from the start; what was read stays read.
            // Past the budget the read stops short, said so: never a completed scan or a recovery.
            restarts += 1;
            if restarts > LINKED_WATCH_RESTARTS_MAX {
                return Ok(LinkedWatchRead::Incomplete {
                    code: "RETRY_CONFLICT".to_owned(),
                    read,
                });
            }
            cursor = None;
            continue;
        }
        for row in page.items {
            let Some(seq) = row.seq.filter(|seq| *seq > read.last_seq) else {
                continue;
            };
            if row.run_id.as_ref() != Some(run_id) {
                continue;
            }
            read.events.push(LinkedWatchEvent {
                seq,
                r#type: row.kind,
                step_run_id: row.step_run_id,
            });
            read.last_seq = seq;
        }
        let Some(next) = page.next_cursor else {
            return Ok(LinkedWatchRead::Ok(read));
        };
        pages += 1;
        if pages >= LINKED_WATCH_PAGES_MAX {
            return Ok(ended(
                LinkedWatchEnd::Unreadable,
                "RESULT_TOO_LARGE",
                format!("run {run_id}'s log on {daemon} is longer than a watch on a linked daemon reads"),
            ));
        }
        cursor = Some(next);
    }
}

/// What a read that got no answer it could use means for the watch.
fn failed_read(daemon: &str, run_id: &str, error: &OrreryError) -> LinkedWatchRead {
    let no_answer = |last_heard_at| LinkedWatchRead::Unreachable {
        code: "LINKED_DAEMON_UNREACHABLE".to_owned(),
        last_heard_at,
    };
    if let Some(lost) = error.downcast_ref::<LinkedWatchWithheld>() {
        return withheld(daemon, *lost);
    }
    if let Some(failure) = error.downcast_ref::<LinkedSessionFailure>() {
        if failure.reason == LinkedDaemonProblem::Unreachable {
            return no_answer(failure.last_heard_at.clone());
        }
        // Refused before or on the connection: the link is not the one the watch was set through.
        let reason = if failure.reason == LinkedDaemonProblem::NotEnrolled {
            LinkedWatchEnd::Authority
        } else {
            LinkedWatchEnd::LinkChanged
        };
        return ended(
            reason,
            "LINKED_DAEMON_REFUSED",
            format!("{daemon} can no longer be used as it was linked ({})", failure.reason),
        );
    }
    if error.downcast_ref::<RemoteUnreachable>().is_some() {
        return no_answer(None);
    }
    let code = error_code(error);
    if error.downcast_ref::<RemoteFault>().is_none() {
        let message = format!("Orrery could not read run {run_id} on {daemon}");
        return ended(LinkedWatchEnd::Unreadable, code, message);
    }
    if is_denial(&code) {
        let message = format!("{daemon} refused the read for the coordinator credential");
        return ended(LinkedWatchEnd::Authority, code, message);
    }
    let message = format!("{daemon} could not answer the read of run {run_id}");
    ended(LinkedWatchEnd::Unreadable, code, message)
}
