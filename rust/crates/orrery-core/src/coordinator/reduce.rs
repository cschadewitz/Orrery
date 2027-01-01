//! Folding a coordinator thread's journal into the thread (incubating flag `coordinator`; ADR 0014),
//! from packages/core/src/coordinator/reduce.ts.
//!
//! Pure: `apply_coordinator_event` never changes the state it is given, so a reader may keep a
//! state, fold further events onto it later, and get exactly what a replay of the whole journal
//! gives. An event that does not apply to the state it follows is refused with
//! `COORDINATOR_INVALID`; the store checks an event this way before appending it, so a journal on
//! disk replays cleanly.
//!
//! The rules a journal keeps: it starts with `thread.opened` by the person who owns it; only the
//! owner writes the person's messages; the agent writes its messages and tool calls inside the one
//! running turn, as the session that turn was started for; the daemon starts, ends and interrupts
//! turns, answers calls and records whether each answer reached the agent; a call is answered once,
//! unless its answer was `waiting`, and a call with an action is answered for good only once the
//! action is settled (`denied` after a denial, expiry or withdrawal; `ok` or `error` after its
//! execution); an action goes proposed, decided, started and executed (approved only); and nothing
//! follows `thread.closed`, which withdraws the actions still waiting and is refused while an
//! approved action has neither run nor lapsed, so its outcome can always be journaled.
//!
//! An action is the exact call that asked for it: its tool and its argument digest match the
//! recorded call, and an approval that names a digest must name that one. Only the thread's owner
//! decides an action as a person. Its two deadlines are checked against event time, so no expiry
//! event has to win a race: an approval at or after `expiresAt` is refused, and so is an
//! `action.started` at or after the approval's `executeBy`. The daemon may expire a proposed action
//! only from `expiresAt`, and an approved one only from `executeBy` and only if its call never
//! started: a started call is always settled by `action.executed` (its outcome `unknown` when a
//! restart lost it, or `failed` with `attempted: false` when the daemon refused it at dispatch),
//! never lapsed. `action.executed` follows `action.started` and repeats its time. Every time in the
//! journal is an ISO 8601 instant with an offset (the schema refuses anything else), compared as
//! instants (`coordinator_instant`), so these comparisons are exact.
//!
//! The daemon may journal a model-written summary of the thread so far (`thread.summarized`), each
//! covering more than the last; the thread keeps the latest.
//!
//! Mandates (#1894): `mandate.granted` is written by the daemon while an approved `request_mandate`
//! action of the owner's is being carried out (after its `action.started`), never wider than what
//! that request asked. An `action.decided` that names a mandate must be covered by it at the
//! decision's own time (`coordinator_mandate_covers`: active, unexpired, a use left, a tool and
//! target it names, on this daemon), and is counted as a use there, so a use is never lost; the
//! action is then decided by the mandate's approver, and its call must start before the mandate
//! expires. `mandate.used` records what a covered call started; `mandate.ended` is the owner's
//! revocation or stop, or the daemon's record of an expiry or the last use. Closing a thread ends
//! its mandates.
//!
//! Watches (#1895): `watch.set` is the daemon carrying out a `watch_run` call of the running turn,
//! which a person's message started, within the thread's active-watch limit and the most a watch may
//! last. `watch.fired` must meet one of the watch's conditions, for a run-log event after the last
//! it fired for, while the watch is active, unexpired and has fires left. A turn with
//! `cause: "watch"` names the fires it answers, each answered once, never one withheld, and only
//! while its watch may still wake the thread, and at most `COORDINATOR_WAKEUPS_PER_HOUR` such turns
//! start in an hour. In such a turn no person approves an action (only a mandate does), and the
//! daemon withdraws what no mandate covered (`action.withdrawn`). `user.notified` is a `notify_user`
//! call of the running turn, at most `COORDINATOR_NOTIFICATIONS_PER_HOUR` an hour. Closing a thread
//! ends its watches; its owner may end one (`cancelled`, 2.91), and no one else writes that reason.
//! `watch.withheld` keeps a fire out of every prompt: one no turn answered, or one the running watch
//! turn answers, before that turn sends it (dispatch); once withheld, no turn answers it.
//!
//! Watches on linked daemons (#1900): `watch.set` may name a `daemon` and the `target` store it was
//! set against, both or neither; a thread holds one active watch per run on each daemon.
//! `watch.link` records a change of whether such a watch reaches its daemon, once per change. Such a
//! watch alone ends `link-changed` or `relay-ended`, and it ends `unreachable` only while recorded
//! unreachable.
//!
//! A purged journal (`purge`) replays to the closed thread with its content gone.

use std::collections::HashSet;

use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, JsonObject, OrreryError, Result};
use orrery_model::coordinator::*;
use orrery_model::*;
use orrery_schema::Parse;

/// A thread as far as its journal has been folded.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CoordinatorThreadState {
    /// The `seq` the next event must carry.
    pub next_seq: i64,
    /// Absent until `thread.opened`.
    pub thread: Option<CoordinatorThread>,
}

/// Fold `events` onto `state` (the empty state by default).
pub fn reduce_coordinator_thread<'a>(
    events: impl IntoIterator<Item = &'a CoordinatorEvent>,
    state: CoordinatorThreadState,
) -> Result<CoordinatorThreadState> {
    let mut draft = state;
    for event in events {
        apply(&mut draft, event)?;
    }
    Ok(draft)
}

/// `state` with `event` folded on; `COORDINATOR_INVALID` when it does not apply.
pub fn apply_coordinator_event(
    state: &CoordinatorThreadState,
    event: &CoordinatorEvent,
) -> Result<CoordinatorThreadState> {
    reduce_coordinator_thread([event], state.clone())
}

fn open_thread(id: String, owner: String, title: Option<String>, at: &str) -> CoordinatorThread {
    CoordinatorThread {
        id,
        owner,
        title,
        status: CoordinatorThreadStatus::Open,
        opened_at: at.to_owned(),
        updated_at: at.to_owned(),
        closed_at: None,
        purged_at: None,
        messages: Vec::new(),
        turns: IndexMap::new(),
        running_turn: None,
        tool_calls: IndexMap::new(),
        actions: IndexMap::new(),
        mandates: IndexMap::new(),
        watches: IndexMap::new(),
        notifications: Vec::new(),
        summary: None,
        briefs: None,
    }
}

/// What a purge leaves of `thread`: its id, owner and times, closed, with no content.
pub fn purged_coordinator_thread(thread: &CoordinatorThread, purged_at: &str) -> CoordinatorThread {
    CoordinatorThread {
        status: CoordinatorThreadStatus::Closed,
        updated_at: thread.updated_at.clone(),
        closed_at: thread.closed_at.clone(),
        purged_at: Some(purged_at.to_owned()),
        ..open_thread(thread.id.clone(), thread.owner.clone(), None, &thread.opened_at)
    }
}

/// What every check of one event reads: the event itself, and how it is refused.
#[derive(Clone, Copy)]
struct Step<'a> {
    event: &'a CoordinatorEvent,
}

impl Step<'_> {
    fn refuse<const N: usize>(self, message: impl std::fmt::Display, details: [(&str, &str); N]) -> OrreryError {
        let (seq, kind) = (self.event.seq, self.event.event_type());
        let mut fields = JsonObject::new();
        fields.insert("seq".to_owned(), seq.into());
        fields.insert("type".to_owned(), kind.as_str().into());
        for (name, value) in details {
            fields.insert(name.to_owned(), value.into());
        }
        OrreryError::new(
            ErrorCode::CoordinatorInvalid,
            format!("coordinator journal #{seq} ({kind}): {message}"),
        )
        .with_details(fields)
    }

    /// Only the thread's owner writes this.
    fn owner(self, thread: &CoordinatorThread) -> Result<()> {
        match &self.event.origin {
            CoordinatorOrigin::Person(CoordinatorOriginPerson { principal }) if *principal == thread.owner => Ok(()),
            _ => Err(self.refuse("only the thread's owner writes this", [])),
        }
    }

    fn owner_or_daemon(self, thread: &CoordinatorThread) -> Result<()> {
        match self.event.origin {
            CoordinatorOrigin::Daemon(_) => Ok(()),
            _ => self.owner(thread),
        }
    }

    fn by(self, kind: &str) -> Result<()> {
        let origin = self.event.origin.kind();
        if origin == kind {
            return Ok(());
        }
        Err(self.refuse(format!("written by the {kind}, not {origin}"), []))
    }

    fn in_running_turn<'t>(self, thread: &'t CoordinatorThread, turn_id: &str) -> Result<&'t CoordinatorTurn> {
        if thread.running_turn.as_deref() == Some(turn_id)
            && let Some(turn) = thread.turns.get(turn_id)
        {
            return Ok(turn);
        }
        Err(self.refuse(format!("turn {turn_id} is not the running turn"), [("turnId", turn_id)]))
    }

    /// The agent writing into `turn_id` is the session that turn was started for.
    fn as_turn_session(self, thread: &CoordinatorThread, turn_id: &str) -> Result<()> {
        let session = &self.in_running_turn(thread, turn_id)?.session_id;
        match &self.event.origin {
            CoordinatorOrigin::Agent(CoordinatorOriginAgent {
                session_id: Some(own), ..
            }) if own == session => Ok(()),
            _ => Err(self.refuse(
                format!("turn {turn_id} belongs to session {session}"),
                [("turnId", turn_id)],
            )),
        }
    }

    fn end_turn(
        self,
        thread: &mut CoordinatorThread,
        turn_id: &str,
        status: CoordinatorTurnStatus,
        code: Option<&String>,
    ) -> Result<()> {
        self.in_running_turn(thread, turn_id)?;
        if let Some(turn) = thread.turns.get_mut(turn_id) {
            turn.status = status;
            turn.ended_at = Some(self.event.at.clone());
            if let Some(code) = code {
                turn.code = Some(code.clone());
            }
        }
        thread.running_turn = None;
        untell(thread, turn_id);
        Ok(())
    }

    fn action<'t>(self, thread: &'t CoordinatorThread, action_id: &str) -> Result<&'t CoordinatorAction> {
        thread
            .actions
            .get(action_id)
            .ok_or_else(|| self.refuse(format!("no action {action_id}"), [("actionId", action_id)]))
    }

    fn call<'t>(self, thread: &'t CoordinatorThread, call_id: &str) -> Result<&'t CoordinatorToolCall> {
        thread
            .tool_calls
            .get(call_id)
            .ok_or_else(|| self.refuse(format!("no call {call_id}"), [("callId", call_id)]))
    }

    fn watch<'t>(self, thread: &'t CoordinatorThread, watch_id: &str) -> Result<&'t CoordinatorWatch> {
        thread
            .watches
            .get(watch_id)
            .ok_or_else(|| self.refuse(format!("no watch {watch_id}"), [("watchId", watch_id)]))
    }

    /// A journal time as epoch milliseconds; refuses one that does not parse.
    fn time(self, value: &str, what: &str) -> Result<i64> {
        coordinator_instant(value).ok_or_else(|| self.refuse(format!("{what} is not a time: {value}"), []))
    }

    fn now(self) -> Result<i64> {
        self.time(&self.event.at, "the event time")
    }

    /// How many of `times` fall in the rate window that ends now.
    fn in_window<'t>(self, times: impl IntoIterator<Item = &'t String>) -> Result<i64> {
        let mut count = 0;
        for time in times {
            if self.time(time, "a time")? > self.now()? - COORDINATOR_RATE_WINDOW_MS {
                count += 1;
            }
        }
        Ok(count)
    }
}

/// Whether `call_id` was made in a turn a watch started (#1895).
fn in_watch_turn(thread: &CoordinatorThread, call_id: &str) -> bool {
    thread
        .tool_calls
        .get(call_id)
        .and_then(|call| thread.turns.get(&call.turn_id))
        .is_some_and(|turn| turn.cause == CoordinatorTurnCause::Watch)
}

fn distinct<T: std::hash::Hash + Eq>(items: &[T]) -> bool {
    items.iter().collect::<HashSet<_>>().len() == items.len()
}

/// A deadline an approval set. The reducer accepts no approval without one.
fn deadline(value: Option<&String>) -> &str {
    value.map_or("undefined", String::as_str)
}

fn apply(state: &mut CoordinatorThreadState, event: &CoordinatorEvent) -> Result<()> {
    use CoordinatorEventPayload as Body;
    let step = Step { event };
    let at = &event.at;
    if event.seq != state.next_seq {
        return Err(step.refuse(format!("expected sequence number {}", state.next_seq), []));
    }

    let opening = match &event.payload {
        Body::ThreadOpened(p) => Some((&p.thread_id, &p.owner, &p.title, None)),
        Body::ThreadRedacted(CoordinatorEventThreadRedacted::ThreadOpened(
            CoordinatorEventThreadRedactedThreadOpened {
                thread_id,
                owner,
                purged_at,
            },
        )) => Some((thread_id, owner, &None, Some(purged_at))),
        _ => None,
    };
    if let Some((thread_id, owner, title, purged_at)) = opening {
        if let Some(thread) = &state.thread {
            return Err(step.refuse(format!("thread {} is already open", thread.id), []));
        }
        if purged_at.is_none()
            && !matches!(&event.origin, CoordinatorOrigin::Person(CoordinatorOriginPerson { principal }) if principal == owner)
        {
            return Err(step.refuse("a thread is opened by the person who owns it", []));
        }
        state.thread = Some(CoordinatorThread {
            purged_at: purged_at.cloned(),
            ..open_thread(thread_id.clone(), owner.clone(), title.clone(), at)
        });
        state.next_seq += 1;
        return Ok(());
    }

    let Some(thread) = &mut state.thread else {
        return Err(step.refuse("a journal starts with thread.opened", []));
    };
    if thread.status == CoordinatorThreadStatus::Closed {
        return Err(step.refuse(format!("thread {} is closed", thread.id), []));
    }
    if matches!(event.payload, Body::ThreadRedacted(_)) != thread.purged_at.is_some() {
        return Err(step.refuse(
            if thread.purged_at.is_some() {
                "a purged thread holds only redacted events"
            } else {
                "only a purge redacts"
            },
            [],
        ));
    }

    match &event.payload {
        Body::ThreadOpened(_) => {}
        Body::ThreadRenamed(p) => {
            step.owner_or_daemon(thread)?;
            thread.title = Some(p.title.clone());
        }
        Body::ThreadClosed(_) => close(step, thread)?,
        Body::MessageUser(p) => {
            step.owner(thread)?;
            thread.messages.push(CoordinatorMessage {
                seq: event.seq,
                at: at.clone(),
                role: CoordinatorMessageRole::User,
                text: p.text.clone(),
                turn_id: None,
            });
        }
        Body::MessageAgent(p) => {
            step.by("agent")?;
            step.as_turn_session(thread, &p.turn_id)?;
            thread.messages.push(CoordinatorMessage {
                seq: event.seq,
                at: at.clone(),
                role: CoordinatorMessageRole::Agent,
                text: p.text.clone(),
                turn_id: Some(p.turn_id.clone()),
            });
        }
        Body::TurnStarted(p) => turn_started(step, thread, p)?,
        Body::TurnFinished(p) => {
            step.by("daemon")?;
            let status = match p.outcome {
                CoordinatorTurnEnd::Completed => CoordinatorTurnStatus::Completed,
                CoordinatorTurnEnd::Cancelled => CoordinatorTurnStatus::Cancelled,
                CoordinatorTurnEnd::Waiting => CoordinatorTurnStatus::Waiting,
                CoordinatorTurnEnd::Failed => CoordinatorTurnStatus::Failed,
            };
            step.end_turn(thread, &p.turn_id, status, p.code.as_ref())?;
        }
        Body::TurnInterrupted(p) => {
            step.by("daemon")?;
            step.end_turn(thread, &p.turn_id, CoordinatorTurnStatus::Interrupted, Some(&p.reason))?;
        }
        Body::ToolCalled(p) => {
            step.by("agent")?;
            step.as_turn_session(thread, &p.turn_id)?;
            if thread.tool_calls.contains_key(&p.call_id) {
                return Err(step.refuse(format!("call {} was already made", p.call_id), [("callId", &p.call_id)]));
            }
            thread.tool_calls.insert(
                p.call_id.clone(),
                CoordinatorToolCall {
                    id: p.call_id.clone(),
                    turn_id: p.turn_id.clone(),
                    tool: p.tool.clone(),
                    args_digest: p.args_digest.clone(),
                    refs: p.refs.clone(),
                    called_at: at.clone(),
                    result: None,
                    delivery: None,
                },
            );
        }
        Body::ToolResult(p) => tool_result(step, thread, p)?,
        Body::ToolDelivered(p) => {
            step.by("daemon")?;
            let call_id = p.call_id.as_str();
            let call = step.call(thread, call_id)?;
            if call.result.is_none() {
                return Err(step.refuse(
                    format!("call {call_id} has no result to deliver"),
                    [("callId", call_id)],
                ));
            }
            if call.delivery.is_some() {
                return Err(step.refuse(
                    format!("call {call_id}'s delivery was already recorded"),
                    [("callId", call_id)],
                ));
            }
            if let Some(call) = thread.tool_calls.get_mut(call_id) {
                call.delivery = Some(CoordinatorToolCallDelivery {
                    outcome: p.delivery,
                    code: p.code.clone(),
                    at: at.clone(),
                });
            }
        }
        Body::MemoryBriefed(p) => {
            step.by("daemon")?;
            let turn_id = p.turn_id.as_str();
            let turn = step.in_running_turn(thread, turn_id)?;
            if turn.session_id != p.session_id {
                return Err(step.refuse(
                    format!("turn {turn_id} belongs to session {}", turn.session_id),
                    [("turnId", turn_id)],
                ));
            }
            if thread.briefs.iter().flatten().any(|b| b.turn_id == turn_id) {
                return Err(step.refuse(format!("turn {turn_id} was already briefed"), [("turnId", turn_id)]));
            }
            thread.briefs.get_or_insert_default().push(CoordinatorBrief {
                turn_id: p.turn_id.clone(),
                session_id: p.session_id.clone(),
                hash: p.hash.clone(),
                entries: p.entries.clone(),
                bytes: p.bytes,
                at: at.clone(),
                withheld: None,
            });
        }
        Body::MemoryWithheld(p) => {
            step.by("daemon")?;
            let turn_id = p.turn_id.as_str();
            step.in_running_turn(thread, turn_id)?;
            let Some(brief) = thread
                .briefs
                .as_mut()
                .and_then(|briefs| briefs.iter_mut().find(|b| b.turn_id == turn_id))
            else {
                return Err(step.refuse(format!("turn {turn_id} was not briefed"), [("turnId", turn_id)]));
            };
            if brief.session_id != p.session_id || brief.hash != p.hash {
                return Err(step.refuse(
                    format!("turn {turn_id} was briefed with another brief"),
                    [("turnId", turn_id)],
                ));
            }
            if brief.withheld.is_some() {
                return Err(step.refuse(
                    format!("turn {turn_id}'s brief was already withheld"),
                    [("turnId", turn_id)],
                ));
            }
            brief.withheld = Some(CoordinatorBriefWithheld {
                reason: p.reason,
                at: at.clone(),
            });
        }
        Body::ActionProposed(p) => action_proposed(step, thread, p)?,
        Body::ActionDecided(p) => action_decided(step, thread, p)?,
        Body::ActionStarted(p) => {
            step.by("daemon")?;
            let action_id = p.action_id.as_str();
            let current = step.action(thread, action_id)?;
            if current.status != CoordinatorActionStatus::Approved {
                return Err(step.refuse(
                    format!("action {action_id} is {}, not approved", current.status),
                    [("actionId", action_id)],
                ));
            }
            if current.started_at.is_some() {
                return Err(step.refuse(
                    format!("action {action_id}'s call was already started"),
                    [("actionId", action_id)],
                ));
            }
            if step.now()? < step.time(deadline(current.decided_at.as_ref()), "decidedAt")? {
                return Err(step.refuse("a call starts after its approval", [("actionId", action_id)]));
            }
            let execute_by = deadline(current.execute_by.as_ref());
            if step.now()? >= step.time(execute_by, "executeBy")? {
                return Err(step.refuse(
                    format!("action {action_id} had to start before {execute_by}"),
                    [("actionId", action_id)],
                ));
            }
            if let Some(action) = thread.actions.get_mut(action_id) {
                action.started_at = Some(at.clone());
                action.idempotency_key = Some(p.idempotency_key.clone());
            }
        }
        Body::ActionExecuted(p) => action_executed(step, thread, p)?,
        Body::ActionDelivery(p) => {
            step.by("daemon")?;
            let action_id = p.action_id.as_str();
            let current = step.action(thread, action_id)?;
            if current.held.is_none() {
                return Err(step.refuse(
                    format!("action {action_id} held nothing for a next prompt"),
                    [("actionId", action_id)],
                ));
            }
            if let Some(delivery) = current.delivery {
                return Err(step.refuse(
                    format!("action {action_id}'s words already came out {delivery}"),
                    [("actionId", action_id)],
                ));
            }
            if let Some(action) = thread.actions.get_mut(action_id) {
                action.delivery = Some(p.outcome);
            }
        }
        Body::ActionNotified(p) => {
            step.by("daemon")?;
            let action_id = p.action_id.as_str();
            let current = step.action(thread, action_id)?;
            if current.delivery.is_none() {
                return Err(step.refuse(
                    format!("action {action_id} has no outcome to tell"),
                    [("actionId", action_id)],
                ));
            }
            if current.notified {
                return Err(step.refuse(
                    format!("action {action_id}'s outcome was already told"),
                    [("actionId", action_id)],
                ));
            }
            if !thread.turns.contains_key(&p.turn_id) {
                return Err(step.refuse(format!("no turn {}", p.turn_id), [("turnId", &p.turn_id)]));
            }
            if let Some(action) = thread.actions.get_mut(action_id) {
                action.notified = true;
            }
        }
        Body::MandateGranted(p) => mandate_granted(step, thread, p)?,
        Body::MandateUsed(p) => mandate_used(step, thread, p)?,
        Body::MandateEnded(p) => {
            use CoordinatorMandateEndReason::{Exhausted, Expired, Revoked, Stopped};
            let id = p.mandate_id.as_str();
            let Some(mandate) = thread.mandates.get(id) else {
                return Err(step.refuse(format!("no mandate {id}"), [("mandateId", id)]));
            };
            if mandate.status != CoordinatorActiveStatus::Active {
                return Err(step.refuse(format!("mandate {id} already ended"), [("mandateId", id)]));
            }
            match p.reason {
                Revoked | Stopped => step.owner(thread)?,
                Expired => {
                    step.by("daemon")?;
                    if step.now()? < step.time(&mandate.expires_at, "expiresAt")? {
                        return Err(step.refuse(
                            format!("mandate {id} holds until {}", mandate.expires_at),
                            [("mandateId", id)],
                        ));
                    }
                }
                Exhausted => {
                    step.by("daemon")?;
                    if (mandate.actions.len() as i64) < mandate.max_actions {
                        return Err(step.refuse(format!("mandate {id} has uses left"), [("mandateId", id)]));
                    }
                }
            }
            if let Some(mandate) = thread.mandates.get_mut(id) {
                mandate.status = CoordinatorActiveStatus::Ended;
                mandate.ended_at = Some(at.clone());
                mandate.end_reason = Some(CoordinatorEnd::Reason(p.reason));
            }
        }
        Body::WatchSet(p) => watch_set(step, thread, p)?,
        Body::WatchLink(p) => watch_link(step, thread, p)?,
        Body::WatchFired(p) => watch_fired(step, thread, p)?,
        Body::WatchEnded(p) => watch_ended(step, thread, p)?,
        Body::WatchWithheld(p) => watch_withheld(step, thread, p)?,
        Body::ActionWithdrawn(p) => {
            step.by("daemon")?;
            let action_id = p.action_id.as_str();
            let current = step.action(thread, action_id)?;
            if current.status != CoordinatorActionStatus::Proposed {
                return Err(step.refuse(
                    format!("action {action_id} is {}", current.status),
                    [("actionId", action_id)],
                ));
            }
            if !in_watch_turn(thread, &current.call_id) {
                return Err(step.refuse(
                    format!("action {action_id} was not asked for in a watch's turn"),
                    [("actionId", action_id)],
                ));
            }
            if let Some(action) = thread.actions.get_mut(action_id) {
                action.status = CoordinatorActionStatus::Withdrawn;
                action.decided_at = Some(at.clone());
            }
        }
        Body::UserNotified(p) => user_notified(step, thread, p)?,
        Body::ThreadSummarized(p) => {
            // The model wrote it; the daemon journals it, labelled as the model's.
            step.by("daemon")?;
            if p.through_seq >= event.seq {
                return Err(step.refuse("a summary covers only events before it", []));
            }
            if let Some(last) = &thread.summary
                && p.through_seq <= last.through_seq
            {
                return Err(step.refuse(
                    format!(
                        "a summary covers more than the last one (through #{})",
                        last.through_seq
                    ),
                    [],
                ));
            }
            if let Some(turn_id) = &p.turn_id
                && !thread.turns.contains_key(turn_id)
            {
                return Err(step.refuse(format!("no turn {turn_id}"), [("turnId", turn_id)]));
            }
            thread.summary = Some(CoordinatorThreadSummary {
                seq: event.seq,
                at: at.clone(),
                through_seq: p.through_seq,
                written_by: CoordinatorSummaryWriter::Model,
                agent_id: p.agent_id.clone(),
                turn_id: p.turn_id.clone(),
                text: p.text.clone(),
            });
        }
        Body::ThreadRedacted(p) => {
            // Only what replay needs is left: the close. Everything else advances the sequence.
            if p.was() == "thread.closed" {
                thread.status = CoordinatorThreadStatus::Closed;
                thread.closed_at = Some(at.clone());
            }
        }
    }
    thread.updated_at = at.clone();
    state.next_seq += 1;
    Ok(())
}

fn close(step: Step<'_>, thread: &mut CoordinatorThread) -> Result<()> {
    let at = &step.event.at;
    step.owner_or_daemon(thread)?;
    if let Some(turn) = &thread.running_turn {
        return Err(step.refuse(format!("turn {turn} is still running; end it first"), []));
    }
    // An approved call may be running now: its outcome must still be recordable after this.
    if let Some(pending) = thread
        .actions
        .values()
        .find(|a| a.status == CoordinatorActionStatus::Approved)
    {
        return Err(step.refuse(
            format!(
                "action {} is approved and has neither run nor lapsed; record that first",
                pending.id
            ),
            [("actionId", &pending.id)],
        ));
    }
    thread.status = CoordinatorThreadStatus::Closed;
    thread.closed_at = Some(at.clone());
    for action in thread.actions.values_mut() {
        if action.status == CoordinatorActionStatus::Proposed {
            action.status = CoordinatorActionStatus::Withdrawn;
            action.decided_at = Some(at.clone());
        }
    }
    // A thread's mandates end with it (#1894).
    for mandate in thread.mandates.values_mut() {
        if mandate.status == CoordinatorActiveStatus::Active {
            mandate.status = CoordinatorActiveStatus::Ended;
            mandate.ended_at = Some(at.clone());
            mandate.end_reason = Some(CoordinatorEnd::ThreadClosed);
        }
    }
    // And its watches (#1895): nothing wakes a closed thread.
    for watch in thread.watches.values_mut() {
        if watch.status == CoordinatorActiveStatus::Active {
            watch.status = CoordinatorActiveStatus::Ended;
            watch.ended_at = Some(at.clone());
            watch.end_reason = Some(CoordinatorEnd::ThreadClosed);
        }
    }
    Ok(())
}

fn turn_started(step: Step<'_>, thread: &mut CoordinatorThread, p: &CoordinatorEventTurnStarted) -> Result<()> {
    step.by("daemon")?;
    let turn_id = p.turn_id.as_str();
    if let Some(running) = &thread.running_turn {
        return Err(step.refuse(format!("turn {running} is still running"), []));
    }
    if thread.turns.contains_key(turn_id) {
        return Err(step.refuse(format!("turn {turn_id} already ran"), [("turnId", turn_id)]));
    }
    if p.cause == CoordinatorTurnCause::Watch {
        // A watch's turn answers fires the journal holds and no turn answered, of watches that may
        // still wake it (#1895), within the thread's wake-up rate.
        let answers = p.fires.as_deref().unwrap_or_default();
        if answers.is_empty() {
            return Err(step.refuse("a watch's turn names the fires it answers", [("turnId", turn_id)]));
        }
        if !distinct(answers) {
            return Err(step.refuse("a fire is answered once", [("turnId", turn_id)]));
        }
        let started = thread
            .turns
            .values()
            .filter(|t| t.cause == CoordinatorTurnCause::Watch)
            .map(|t| &t.started_at);
        if step.in_window(started)? >= COORDINATOR_WAKEUPS_PER_HOUR {
            return Err(step.refuse(
                format!("watches start at most {COORDINATOR_WAKEUPS_PER_HOUR} turns an hour in a thread"),
                [("turnId", turn_id)],
            ));
        }
        for fire_id in answers {
            let watch = thread
                .watches
                .values_mut()
                .find(|w| w.fires.iter().any(|f| f.id == *fire_id));
            let wakes = watch.as_deref().is_some_and(coordinator_watch_wakes);
            let ended = watch.as_deref().map(|w| (w.id.clone(), w.end_reason));
            let fire = watch.and_then(|w| w.fires.iter_mut().find(|f| f.id == *fire_id));
            let (Some(fire), Some((watch_id, end_reason))) = (fire, ended) else {
                return Err(step.refuse(format!("no fire {fire_id}"), [("turnId", turn_id), ("fireId", fire_id)]));
            };
            if let Some(answered) = &fire.turn_id {
                return Err(step.refuse(
                    format!("fire {fire_id} was answered by turn {answered}"),
                    [("fireId", fire_id)],
                ));
            }
            if let Some(withheld) = fire.withheld {
                return Err(step.refuse(
                    format!("fire {fire_id} was withheld ({withheld})"),
                    [("fireId", fire_id)],
                ));
            }
            if !wakes {
                let reason = end_reason.map_or("undefined", CoordinatorEnd::<CoordinatorWatchEndReason>::as_str);
                return Err(step.refuse(format!("watch {watch_id} ended ({reason})"), [("fireId", fire_id)]));
            }
            fire.turn_id = Some(p.turn_id.clone());
        }
    } else if p.fires.is_some() {
        return Err(step.refuse("only a watch's turn answers fires", [("turnId", turn_id)]));
    }
    thread.turns.insert(
        p.turn_id.clone(),
        CoordinatorTurn {
            id: p.turn_id.clone(),
            cause: p.cause,
            session_id: p.session_id.clone(),
            status: CoordinatorTurnStatus::Running,
            started_at: step.event.at.clone(),
            ended_at: None,
            code: None,
            fires: p.fires.clone(),
        },
    );
    thread.running_turn = Some(p.turn_id.clone());
    Ok(())
}

fn tool_result(step: Step<'_>, thread: &mut CoordinatorThread, p: &CoordinatorEventToolResult) -> Result<()> {
    use CoordinatorActionStatus as Status;
    use CoordinatorToolOutcome as Outcome;
    step.by("daemon")?;
    let call_id = p.call_id.as_str();
    let call = step.call(thread, call_id)?;
    if call.result.as_ref().is_some_and(|r| r.outcome != Outcome::Waiting) {
        return Err(step.refuse(format!("call {call_id} was already answered"), [("callId", call_id)]));
    }
    let gated = thread.actions.values().find(|a| a.call_id == call_id);
    if let Some(covered_by) = &p.covered_by {
        // Covered by an approval that was made and came out ok; never a call that is an action itself.
        let made = thread
            .actions
            .get(covered_by)
            .is_some_and(|a| a.status == Status::Executed && a.outcome == Some(CoordinatorActionOutcome::Ok));
        if !made {
            return Err(step.refuse(
                format!("call {call_id} names {covered_by}, which is no executed approval"),
                [("callId", call_id), ("actionId", covered_by)],
            ));
        }
        if let Some(gated) = gated {
            return Err(step.refuse(
                format!("call {call_id} is an action; no other approval covers it"),
                [("callId", call_id), ("actionId", &gated.id)],
            ));
        }
    }
    if let Some(gated) = gated {
        // A gated call's answer follows its action: waiting while it is open, then what it came to.
        let allowed = match gated.status {
            Status::Proposed | Status::Approved => p.outcome == Outcome::Waiting,
            Status::Denied | Status::Expired | Status::Withdrawn => p.outcome == Outcome::Denied,
            Status::Executed => matches!(p.outcome, Outcome::Ok | Outcome::Error),
        };
        if !allowed {
            return Err(step.refuse(
                format!(
                    "call {call_id}'s action is {}; its answer cannot be {}",
                    gated.status, p.outcome
                ),
                [("callId", call_id), ("actionId", &gated.id)],
            ));
        }
    }
    if let Some(call) = thread.tool_calls.get_mut(call_id) {
        // A later answer to a `waiting` call is delivered (or not) on its own: no earlier record
        // carries over.
        call.delivery = None;
        call.result = Some(CoordinatorToolCallResult {
            outcome: p.outcome,
            result_digest: p.result_digest.clone(),
            refs: p.refs.clone(),
            code: p.code.clone(),
            covered_by: p.covered_by.clone(),
            at: step.event.at.clone(),
        });
    }
    Ok(())
}

fn action_proposed(step: Step<'_>, thread: &mut CoordinatorThread, p: &CoordinatorEventActionProposed) -> Result<()> {
    step.by("daemon")?;
    let (action_id, call_id) = (p.action_id.as_str(), p.call_id.as_str());
    let call = step.call(thread, call_id)?;
    if call.tool != p.tool {
        return Err(step.refuse(
            format!("call {call_id} was to {}, not {}", call.tool, p.tool),
            [("callId", call_id)],
        ));
    }
    if call.args_digest != *p.call_args_digest.as_ref().unwrap_or(&p.args_digest) {
        return Err(step.refuse(
            format!("call {call_id} was made with other arguments than the action names"),
            [("callId", call_id)],
        ));
    }
    if step.time(&p.expires_at, "expiresAt")? <= step.now()? {
        return Err(step.refuse("an action expires after it is proposed", [("actionId", action_id)]));
    }
    if call
        .result
        .as_ref()
        .is_some_and(|r| r.outcome != CoordinatorToolOutcome::Waiting)
    {
        return Err(step.refuse(format!("call {call_id} was already answered"), [("callId", call_id)]));
    }
    if thread.actions.contains_key(action_id) {
        return Err(step.refuse(format!("action {action_id} already exists"), [("actionId", action_id)]));
    }
    if thread.actions.values().any(|a| a.call_id == call_id) {
        return Err(step.refuse(format!("call {call_id} already has an action"), [("callId", call_id)]));
    }
    thread.actions.insert(
        p.action_id.clone(),
        CoordinatorAction {
            id: p.action_id.clone(),
            call_id: p.call_id.clone(),
            tool: p.tool.clone(),
            effect: p.effect,
            args_digest: p.args_digest.clone(),
            args: p.args.as_ref().map(|args| args.clone().into_iter().collect()),
            daemon: p.daemon.clone(),
            expires_at: p.expires_at.clone(),
            status: CoordinatorActionStatus::Proposed,
            proposed_at: step.event.at.clone(),
            decided_at: None,
            execute_by: None,
            lapsed_at: None,
            started_at: None,
            idempotency_key: None,
            decided_by: None,
            mandate_id: None,
            note: None,
            executed_at: None,
            outcome: None,
            receipt: None,
            code: None,
            attempted: None,
            held: None,
            delivery: None,
            notified: false,
        },
    );
    Ok(())
}

fn action_decided(step: Step<'_>, thread: &mut CoordinatorThread, p: &CoordinatorEventActionDecided) -> Result<()> {
    use CoordinatorActionDecision::{Approved, Expired};
    let at = &step.event.at;
    let action_id = p.action_id.as_str();
    let current = step.action(thread, action_id)?;
    let of_action = [("actionId", action_id)];
    if p.decision == Expired {
        step.by("daemon")?;
        if p.mandate_id.is_some() || p.note.is_some() || p.execute_by.is_some() || p.args_digest.is_some() {
            return Err(step.refuse("an expiry names no mandate, no note, no deadline and no digest", []));
        }
        if current.status == CoordinatorActionStatus::Approved {
            // A started call is settled by its execution record, never lapsed under it.
            if current.started_at.is_some() {
                return Err(step.refuse(
                    format!("action {action_id}'s call was started; record how it ended"),
                    of_action,
                ));
            }
            // The execution deadline: an approval nobody acted on lapses, never into a late execution.
            let execute_by = deadline(current.execute_by.as_ref());
            if step.now()? < step.time(execute_by, "executeBy")? {
                return Err(step.refuse(format!("action {action_id} may run until {execute_by}"), of_action));
            }
            if let Some(action) = thread.actions.get_mut(action_id) {
                action.status = CoordinatorActionStatus::Expired;
                action.lapsed_at = Some(at.clone());
            }
            return Ok(());
        }
    }
    if current.status != CoordinatorActionStatus::Proposed {
        return Err(step.refuse(format!("action {action_id} is {}", current.status), of_action));
    }
    let expires = step.time(&current.expires_at, "expiresAt")?;
    let mut approver = None;
    if p.decision == Expired {
        if step.now()? < expires {
            return Err(step.refuse(
                format!("action {action_id} is open until {}", current.expires_at),
                of_action,
            ));
        }
    } else {
        if let Some(mandate_id) = &p.mandate_id {
            step.by("daemon")?;
            if p.decision != Approved {
                return Err(step.refuse("a mandate only approves", []));
            }
            // An answer, a publish or a mandate request is the person's own decision, every time
            // (#1892, #1894): the one never-covered list, ahead of any mandate's own scope.
            if COORDINATOR_MANDATE_NEVER_COVERS.contains(&current.tool.as_str()) {
                return Err(step.refuse(
                    format!("a mandate never covers {}; a person decides it", current.tool),
                    of_action,
                ));
            }
            // The one coverage rule (#1894), at the decision's own time: active, unexpired, a use
            // left, a tool and target it names, on this daemon.
            let Some(mandate) = thread.mandates.get(mandate_id) else {
                return Err(step.refuse(
                    format!("no mandate {mandate_id}"),
                    [("actionId", action_id), ("mandateId", mandate_id)],
                ));
            };
            if mandate.approver != thread.owner {
                return Err(step.refuse(
                    format!("mandate {mandate_id} is not the owner's"),
                    [("mandateId", mandate_id)],
                ));
            }
            let miss = coordinator_mandate_covers(
                mandate,
                &current.tool,
                current.args.as_ref(),
                current.daemon.as_deref(),
                at,
            );
            if let Some(miss) = miss {
                return Err(step.refuse(
                    format!("mandate {mandate_id} does not cover action {action_id} ({miss})"),
                    [
                        ("actionId", action_id),
                        ("mandateId", mandate_id),
                        ("miss", miss.as_str()),
                    ],
                ));
            }
            // A covered call must start while the mandate holds.
            if let Some(execute_by) = &p.execute_by
                && step.time(execute_by, "executeBy")? > step.time(&mandate.expires_at, "expiresAt")?
            {
                return Err(step.refuse(
                    format!("a covered call must start before mandate {mandate_id} expires"),
                    [("actionId", action_id), ("mandateId", mandate_id)],
                ));
            }
            approver = Some(mandate.approver.clone());
        } else if !matches!(step.event.origin, CoordinatorOrigin::Person { .. }) {
            return Err(step.refuse("a person decides an action, or a mandate approves it", []));
        } else {
            step.owner(thread)?;
            // A turn nobody asked for opens no card (#1895): only a mandate granted earlier approves it.
            if p.decision == Approved && in_watch_turn(thread, &current.call_id) {
                return Err(step.refuse(
                    format!("action {action_id} was asked for in a watch's turn; only a mandate approves it"),
                    of_action,
                ));
            }
        }
        if let Some(digest) = &p.args_digest {
            if p.decision != Approved {
                return Err(step.refuse("only an approval names the digest it approved", []));
            }
            if *digest != current.args_digest {
                return Err(step.refuse(
                    format!("action {action_id} was proposed with other arguments than the approval names"),
                    of_action,
                ));
            }
        }
        if p.decision == Approved {
            if step.now()? >= expires {
                return Err(step.refuse(
                    format!("action {action_id} expired at {}", current.expires_at),
                    of_action,
                ));
            }
            let Some(execute_by) = &p.execute_by else {
                return Err(step.refuse("an approval sets an execution deadline (executeBy)", []));
            };
            if step.time(execute_by, "executeBy")? <= step.now()? {
                return Err(step.refuse("an execution deadline falls after the approval", []));
            }
        } else if p.execute_by.is_some() {
            return Err(step.refuse("only an approval sets an execution deadline", []));
        }
    }
    if let Some(mandate_id) = &p.mandate_id
        && let Some(mandate) = thread.mandates.get_mut(mandate_id)
    {
        mandate.actions.push(p.action_id.clone());
    }
    if let Some(action) = thread.actions.get_mut(action_id) {
        action.status = match p.decision {
            Approved => CoordinatorActionStatus::Approved,
            CoordinatorActionDecision::Denied => CoordinatorActionStatus::Denied,
            Expired => CoordinatorActionStatus::Expired,
        };
        action.decided_at = Some(at.clone());
        if let CoordinatorOrigin::Person(CoordinatorOriginPerson { principal }) = &step.event.origin {
            action.decided_by = Some(principal.clone());
        }
        // A mandate's decision is its approver's, given earlier (#1894).
        if approver.is_some() {
            action.decided_by = approver;
        }
        if p.mandate_id.is_some() {
            action.mandate_id = p.mandate_id.clone();
        }
        if p.note.is_some() {
            action.note = p.note.clone();
        }
        if p.execute_by.is_some() {
            action.execute_by = p.execute_by.clone();
        }
    }
    Ok(())
}

fn action_executed(step: Step<'_>, thread: &mut CoordinatorThread, p: &CoordinatorEventActionExecuted) -> Result<()> {
    step.by("daemon")?;
    let action_id = p.action_id.as_str();
    let of_action = [("actionId", action_id)];
    let current = step.action(thread, action_id)?;
    if current.status != CoordinatorActionStatus::Approved {
        return Err(step.refuse(
            format!("action {action_id} is {}, not approved", current.status),
            of_action,
        ));
    }
    // Only a call whose start was journaled first is ever recorded as made.
    let Some(started_at) = &current.started_at else {
        return Err(step.refuse(format!("action {action_id}'s call was never started"), of_action));
    };
    if step.time(&p.started_at, "startedAt")? != step.time(started_at, "startedAt")? {
        return Err(step.refuse(format!("action {action_id}'s call started at {started_at}"), of_action));
    }
    // A call that never reached the method did nothing: it cannot be ok, nor of unknown effect.
    if p.attempted == Some(false) && p.outcome != CoordinatorActionOutcome::Failed {
        return Err(step.refuse(
            format!(
                "action {action_id}'s call was not attempted, so it cannot be {}",
                p.outcome
            ),
            of_action,
        ));
    }
    // Words wait for a next prompt only when the message was made.
    if p.held.is_some() && (p.outcome != CoordinatorActionOutcome::Ok || current.tool != "message_agent") {
        return Err(step.refuse(
            format!("action {action_id} is no delivered message_agent call, so nothing of it is held"),
            of_action,
        ));
    }
    if let Some(action) = thread.actions.get_mut(action_id) {
        action.status = CoordinatorActionStatus::Executed;
        action.started_at = Some(p.started_at.clone());
        action.executed_at = Some(step.event.at.clone());
        action.outcome = Some(p.outcome);
        if p.receipt.is_some() {
            action.receipt = p.receipt.clone();
        }
        if p.code.is_some() {
            action.code = p.code.clone();
        }
        if p.attempted.is_some() {
            action.attempted = p.attempted;
        }
        if p.held.is_some() {
            action.held = p.held;
        }
    }
    Ok(())
}

fn mandate_granted(step: Step<'_>, thread: &mut CoordinatorThread, p: &CoordinatorEventMandateGranted) -> Result<()> {
    step.by("daemon")?;
    let (mandate_id, action_id) = (p.mandate_id.as_str(), p.action_id.as_str());
    let of_action = [("actionId", action_id)];
    let of_mandate = [("mandateId", mandate_id)];
    let request = step.action(thread, action_id)?;
    if request.tool != COORDINATOR_REQUEST_MANDATE_TOOL {
        return Err(step.refuse(format!("action {action_id} is no mandate request"), of_action));
    }
    // Granted only while the approved request is being carried out: after its start, before its end.
    if request.status != CoordinatorActionStatus::Approved || request.started_at.is_none() {
        return Err(step.refuse(
            format!("action {action_id} is not an approved request being carried out"),
            of_action,
        ));
    }
    if request.decided_by.as_ref() != Some(&p.approver) || p.approver != thread.owner {
        return Err(step.refuse(
            format!("mandate {mandate_id} is granted by the request's approver, the thread's owner"),
            of_mandate,
        ));
    }
    if thread.mandates.contains_key(mandate_id) {
        return Err(step.refuse(format!("mandate {mandate_id} already exists"), of_mandate));
    }
    if thread.mandates.values().any(|m| m.action_id == action_id) {
        return Err(step.refuse(format!("action {action_id} already granted a mandate"), of_action));
    }
    let active = thread
        .mandates
        .values()
        .filter(|m| m.status == CoordinatorActiveStatus::Active)
        .count();
    if active as i64 >= COORDINATOR_MANDATES_ACTIVE_MAX {
        return Err(step.refuse(
            format!("a thread holds at most {COORDINATOR_MANDATES_ACTIVE_MAX} active mandates"),
            of_mandate,
        ));
    }
    let expires = step.time(&p.expires_at, "expiresAt")?;
    if expires <= step.now()? {
        return Err(step.refuse("a mandate expires after it is granted", of_mandate));
    }
    // Never wider than the request the person read: the same series, at most its count and time.
    let args = request.args.clone().map(Json::Object);
    let Some(Ok(asked)) = args.as_ref().map(CoordinatorMandateRequest::parse) else {
        return Err(step.refuse(format!("action {action_id}'s request cannot be read"), of_action));
    };
    fn within<T: PartialEq>(granted: &[T], requested: &[T]) -> bool {
        granted.iter().all(|x| requested.contains(x))
    }
    if p.summary != asked.summary
        || !within(&p.scope.tools, &asked.tools)
        || !within(&p.scope.workflows, &asked.workflows)
        || !within(&p.scope.runs, &asked.runs)
        || p.max_actions > asked.max_actions
        || expires > step.now()? + asked.expires_in_minutes * 60_000
    {
        return Err(step.refuse(
            format!("mandate {mandate_id} is wider than the request it carries out"),
            [("mandateId", mandate_id), ("actionId", action_id)],
        ));
    }
    thread.mandates.insert(
        p.mandate_id.clone(),
        CoordinatorMandate {
            id: p.mandate_id.clone(),
            action_id: p.action_id.clone(),
            approver: p.approver.clone(),
            credential_id: p.credential_id.clone(),
            summary: p.summary.clone(),
            scope: p.scope.clone(),
            max_actions: p.max_actions,
            granted_at: step.event.at.clone(),
            expires_at: p.expires_at.clone(),
            status: CoordinatorActiveStatus::Active,
            ended_at: None,
            end_reason: None,
            actions: Vec::new(),
            started_runs: Vec::new(),
            recorded: None,
        },
    );
    Ok(())
}

fn mandate_used(step: Step<'_>, thread: &mut CoordinatorThread, p: &CoordinatorEventMandateUsed) -> Result<()> {
    step.by("daemon")?;
    let (mandate_id, action_id) = (p.mandate_id.as_str(), p.action_id.as_str());
    let of_both = [("actionId", action_id), ("mandateId", mandate_id)];
    let Some(mandate) = thread.mandates.get(mandate_id) else {
        return Err(step.refuse(format!("no mandate {mandate_id}"), [("mandateId", mandate_id)]));
    };
    let used = step.action(thread, action_id)?;
    if used.mandate_id.as_deref() != Some(mandate_id) || !mandate.actions.iter().any(|a| a == action_id) {
        return Err(step.refuse(
            format!("action {action_id} was not decided by mandate {mandate_id}"),
            of_both,
        ));
    }
    if used.status != CoordinatorActionStatus::Executed {
        return Err(step.refuse(
            format!("action {action_id} has not been executed"),
            [("actionId", action_id)],
        ));
    }
    if mandate.recorded.iter().flatten().any(|a| a == action_id) {
        return Err(step.refuse(format!("action {action_id}'s use was already recorded"), of_both));
    }
    // Only an admission that came out ok started a run the mandate may then act on.
    if !p.runs.is_empty()
        && (used.outcome != Some(CoordinatorActionOutcome::Ok)
            || !COORDINATOR_MANDATE_WORKFLOW_TOOLS.contains(&used.tool.as_str()))
    {
        return Err(step.refuse(format!("action {action_id} started no run"), of_both));
    }
    if let Some(mandate) = thread.mandates.get_mut(mandate_id) {
        mandate.recorded.get_or_insert_default().push(p.action_id.clone());
        let held = mandate.started_runs.len();
        for run in &p.runs {
            if !mandate.started_runs[..held].contains(run) {
                mandate.started_runs.push(run.clone());
            }
        }
    }
    Ok(())
}

fn watch_set(step: Step<'_>, thread: &mut CoordinatorThread, p: &CoordinatorEventWatchSet) -> Result<()> {
    step.by("daemon")?;
    let (watch_id, call_id, turn_id) = (p.watch_id.as_str(), p.call_id.as_str(), p.turn_id.as_str());
    let of_call = [("callId", call_id)];
    let of_watch = [("watchId", watch_id)];
    let call = step.call(thread, call_id)?;
    if call.tool != COORDINATOR_WATCH_TOOL {
        return Err(step.refuse(format!("call {call_id} was to {}", call.tool), of_call));
    }
    if call.turn_id != turn_id {
        return Err(step.refuse(format!("call {call_id} was made in turn {}", call.turn_id), of_call));
    }
    let turn = step.in_running_turn(thread, turn_id)?;
    // A person's message started the turn: a watch's own turn never sets a watch.
    if turn.cause != CoordinatorTurnCause::Message {
        return Err(step.refuse("only a turn a person started sets a watch", [("turnId", turn_id)]));
    }
    if call.result.is_some() {
        return Err(step.refuse(format!("call {call_id} was already answered"), of_call));
    }
    if thread.watches.contains_key(watch_id) {
        return Err(step.refuse(format!("watch {watch_id} already exists"), of_watch));
    }
    if thread.watches.values().any(|w| w.call_id == call_id) {
        return Err(step.refuse(format!("call {call_id} already set a watch"), of_call));
    }
    let active: Vec<_> = thread
        .watches
        .values()
        .filter(|w| w.status == CoordinatorActiveStatus::Active)
        .collect();
    if active.len() as i64 >= COORDINATOR_WATCHES_ACTIVE_MAX {
        return Err(step.refuse(
            format!("a thread holds at most {COORDINATOR_WATCHES_ACTIVE_MAX} active watches"),
            of_watch,
        ));
    }
    // A watch on a linked daemon (#1900) names it and the store it was set against, both or neither.
    if p.daemon.is_none() != p.target.is_none() {
        return Err(step.refuse("a watch on a linked daemon names it and its store", of_watch));
    }
    if active.iter().any(|w| w.run_id == p.run_id && w.daemon == p.daemon) {
        return Err(step.refuse(format!("run {} is already watched in this thread", p.run_id), of_watch));
    }
    if !distinct(&p.until) {
        return Err(step.refuse("a condition is named once", of_watch));
    }
    let expires = step.time(&p.expires_at, "expiresAt")?;
    if expires <= step.now()? {
        return Err(step.refuse("a watch expires after it is set", of_watch));
    }
    if expires > step.now()? + COORDINATOR_WATCH_MINUTES_MAX * 60_000 {
        return Err(step.refuse(
            format!("a watch lasts at most {COORDINATOR_WATCH_MINUTES_MAX} minutes"),
            of_watch,
        ));
    }
    thread.watches.insert(
        p.watch_id.clone(),
        CoordinatorWatch {
            id: p.watch_id.clone(),
            call_id: p.call_id.clone(),
            turn_id: p.turn_id.clone(),
            run_id: p.run_id.clone(),
            until: p.until.clone(),
            owner: thread.owner.clone(),
            credential_id: p.credential_id.clone(),
            after: p.after,
            max_fires: p.max_fires,
            set_at: step.event.at.clone(),
            expires_at: p.expires_at.clone(),
            status: CoordinatorActiveStatus::Active,
            ended_at: None,
            end_reason: None,
            fires: Vec::new(),
            cursor: p.after,
            daemon: p.daemon.clone(),
            target: p.target.clone(),
            link: None,
        },
    );
    Ok(())
}

fn watch_link(step: Step<'_>, thread: &mut CoordinatorThread, p: &CoordinatorEventWatchLink) -> Result<()> {
    use CoordinatorEventWatchLinkState::Reachable;
    step.by("daemon")?;
    let watch_id = p.watch_id.as_str();
    let of_watch = [("watchId", watch_id)];
    let watch = step.watch(thread, watch_id)?;
    if watch.status != CoordinatorActiveStatus::Active {
        return Err(step.refuse(format!("watch {watch_id} ended"), of_watch));
    }
    if watch.daemon.is_none() {
        return Err(step.refuse(format!("watch {watch_id} is on this daemon"), of_watch));
    }
    // One record per change: unreachable once, then reachable once it answers again.
    if watch.link.as_ref().map_or(Reachable, |link| link.state) == p.state {
        return Err(step.refuse(format!("watch {watch_id} is already {}", p.state), of_watch));
    }
    if p.state == Reachable && p.last_heard_at.is_some() {
        return Err(step.refuse("a reachable daemon was heard now", of_watch));
    }
    if let Some(watch) = thread.watches.get_mut(watch_id) {
        watch.link = Some(CoordinatorWatchLink {
            state: p.state,
            since: step.event.at.clone(),
            last_heard_at: p.last_heard_at.clone(),
        });
    }
    Ok(())
}

fn watch_fired(step: Step<'_>, thread: &mut CoordinatorThread, p: &CoordinatorEventWatchFired) -> Result<()> {
    step.by("daemon")?;
    let (watch_id, fire_id) = (p.watch_id.as_str(), p.fire_id.as_str());
    let of_watch = [("watchId", watch_id)];
    let watch = step.watch(thread, watch_id)?;
    if watch.status != CoordinatorActiveStatus::Active {
        return Err(step.refuse(format!("watch {watch_id} ended"), of_watch));
    }
    if step.now()? >= step.time(&watch.expires_at, "expiresAt")? {
        return Err(step.refuse(format!("watch {watch_id} expired at {}", watch.expires_at), []));
    }
    if watch.fires.len() as i64 >= watch.max_fires {
        return Err(step.refuse(format!("watch {watch_id} fired its {} times", watch.max_fires), []));
    }
    if !watch.until.contains(&p.condition) {
        return Err(step.refuse(format!("watch {watch_id} does not watch for {}", p.condition), of_watch));
    }
    // Each event fires once, in log order.
    if p.event_seq <= watch.cursor {
        return Err(step.refuse(format!("watch {watch_id} is past event #{}", p.event_seq), of_watch));
    }
    if thread.watches.values().any(|w| w.fires.iter().any(|f| f.id == fire_id)) {
        return Err(step.refuse(format!("fire {fire_id} already exists"), [("fireId", fire_id)]));
    }
    if let Some(watch) = thread.watches.get_mut(watch_id) {
        watch.cursor = p.event_seq;
        watch.fires.push(CoordinatorWatchFire {
            id: p.fire_id.clone(),
            seq: step.event.seq,
            at: step.event.at.clone(),
            event_seq: p.event_seq,
            condition: p.condition,
            event: p.event.clone(),
            step_run_id: p.step_run_id.clone(),
            detail: p.detail.clone(),
            turn_id: None,
            withheld: None,
            untold: false,
        });
    }
    Ok(())
}

/// A watch's turn that failed, was interrupted or was cut off as the daemon closed may never have told
/// the agent its fires (#2676): they are unanswered again, for another turn. Not once the turn notified
/// the person or proposed an action, which another turn could do twice, and not past
/// `COORDINATOR_WATCH_TELLS_MAX` such turns.
fn untell(thread: &mut CoordinatorThread, turn_id: &str) {
    let Some(turn) = thread.turns.get(turn_id) else { return };
    let closing =
        turn.status == CoordinatorTurnStatus::Cancelled && turn.code.as_deref() == Some(COORDINATOR_DAEMON_CLOSING);
    if turn.fires.is_none() || !(closing || coordinator_tell_failed(turn)) {
        return;
    }
    let called_in = |call_id: &String| {
        thread
            .tool_calls
            .get(call_id)
            .is_some_and(|call| call.turn_id == turn_id)
    };
    if thread.notifications.iter().any(|n| n.turn_id == turn_id)
        || thread.actions.values().any(|action| called_in(&action.call_id))
    {
        return;
    }
    let (turns, watches) = (&thread.turns, &mut thread.watches);
    let most = usize::try_from(COORDINATOR_WATCH_TELLS_MAX).unwrap_or_default();
    for fire in watches.values_mut().flat_map(|watch| &mut watch.fires) {
        if fire.turn_id.as_deref() != Some(turn_id) || fire.withheld.is_some() {
            continue;
        }
        let named = |turn: &&CoordinatorTurn| turn.fires.as_ref().is_some_and(|fires| fires.contains(&fire.id));
        if turns
            .values()
            .filter(|turn| coordinator_tell_failed(turn))
            .filter(named)
            .count()
            >= most
        {
            fire.untold = true;
        } else {
            fire.turn_id = None;
        }
    }
}

fn watch_ended(step: Step<'_>, thread: &mut CoordinatorThread, p: &CoordinatorEventWatchEnded) -> Result<()> {
    use CoordinatorWatchEndReason as Reason;
    let watch_id = p.watch_id.as_str();
    let of_watch = [("watchId", watch_id)];
    let watch = step.watch(thread, watch_id)?;
    if watch.status != CoordinatorActiveStatus::Active {
        return Err(step.refuse(format!("watch {watch_id} already ended"), of_watch));
    }
    match p.reason {
        Reason::Stopped => step.owner_or_daemon(thread)?,
        // A person's cancel from the thread view (2.91): the owner's alone, never the agent's or the
        // daemon's.
        Reason::Cancelled => step.owner(thread)?,
        Reason::Off
        | Reason::RunFinished
        | Reason::Expired
        | Reason::Exhausted
        | Reason::Authority
        | Reason::Unreadable
        | Reason::Unreachable
        | Reason::LinkChanged
        | Reason::RelayEnded => {
            step.by("daemon")?;
            if p.reason == Reason::Expired && step.now()? < step.time(&watch.expires_at, "expiresAt")? {
                return Err(step.refuse(format!("watch {watch_id} holds until {}", watch.expires_at), of_watch));
            }
            if p.reason == Reason::Exhausted && (watch.fires.len() as i64) < watch.max_fires {
                return Err(step.refuse(format!("watch {watch_id} has fires left"), of_watch));
            }
            // A linked daemon's watch (#1900) alone ends for its link, and unreachable only once
            // recorded so.
            if matches!(p.reason, Reason::LinkChanged | Reason::RelayEnded) && watch.daemon.is_none() {
                return Err(step.refuse(format!("watch {watch_id} is on this daemon"), of_watch));
            }
            if p.reason == Reason::Unreachable
                && watch.link.as_ref().map(|link| link.state) != Some(CoordinatorEventWatchLinkState::Unreachable)
            {
                return Err(step.refuse(format!("watch {watch_id} was not recorded unreachable"), of_watch));
            }
        }
    }
    if let Some(watch) = thread.watches.get_mut(watch_id) {
        watch.status = CoordinatorActiveStatus::Ended;
        watch.ended_at = Some(step.event.at.clone());
        watch.end_reason = Some(CoordinatorEnd::Reason(p.reason));
    }
    Ok(())
}

fn watch_withheld(step: Step<'_>, thread: &mut CoordinatorThread, p: &CoordinatorEventWatchWithheld) -> Result<()> {
    step.by("daemon")?;
    let (watch_id, fire_id) = (p.watch_id.as_str(), p.fire_id.as_str());
    let watch = step.watch(thread, watch_id)?;
    let Some(fire) = watch.fires.iter().find(|f| f.id == fire_id) else {
        return Err(step.refuse(format!("watch {watch_id} has no fire {fire_id}"), []));
    };
    if fire.withheld.is_some() {
        return Err(step.refuse(format!("fire {fire_id} was already withheld"), [("fireId", fire_id)]));
    }
    if p.reason == CoordinatorFireWithheldReason::LinkChanged && watch.daemon.is_none() {
        return Err(step.refuse(format!("watch {watch_id} is on this daemon"), [("watchId", watch_id)]));
    }
    // Before a turn answers it, or by the running turn that answers it, before that turn sends it.
    if fire.turn_id != p.turn_id {
        let whose = match &p.turn_id {
            Some(turn) if !turn.is_empty() => format!("turn {turn}'s"),
            _ => "unanswered".to_owned(),
        };
        return Err(step.refuse(format!("fire {fire_id} is not {whose}"), []));
    }
    if let Some(turn) = &p.turn_id
        && thread.running_turn.as_ref() != Some(turn)
    {
        return Err(step.refuse(format!("turn {turn} is not running"), [("turnId", turn)]));
    }
    if let Some(fire) = thread
        .watches
        .get_mut(watch_id)
        .and_then(|w| w.fires.iter_mut().find(|f| f.id == fire_id))
    {
        fire.withheld = Some(p.reason);
    }
    Ok(())
}

fn user_notified(step: Step<'_>, thread: &mut CoordinatorThread, p: &CoordinatorEventUserNotified) -> Result<()> {
    step.by("daemon")?;
    let call_id = p.call_id.as_str();
    let of_call = [("callId", call_id)];
    let call = step.call(thread, call_id)?;
    if call.tool != COORDINATOR_NOTIFY_TOOL {
        return Err(step.refuse(format!("call {call_id} was to {}", call.tool), of_call));
    }
    if call.turn_id != p.turn_id {
        return Err(step.refuse(format!("call {call_id} was made in turn {}", call.turn_id), of_call));
    }
    step.in_running_turn(thread, &p.turn_id)?;
    if call.result.is_some() {
        return Err(step.refuse(format!("call {call_id} was already answered"), of_call));
    }
    if thread.notifications.iter().any(|n| n.call_id == call_id) {
        return Err(step.refuse(format!("call {call_id} already notified"), of_call));
    }
    if step.in_window(thread.notifications.iter().map(|n| &n.at))? >= COORDINATOR_NOTIFICATIONS_PER_HOUR {
        return Err(step.refuse(
            format!("a thread sends at most {COORDINATOR_NOTIFICATIONS_PER_HOUR} notifications an hour"),
            of_call,
        ));
    }
    thread.notifications.push(CoordinatorNotification {
        seq: step.event.seq,
        at: step.event.at.clone(),
        call_id: p.call_id.clone(),
        turn_id: p.turn_id.clone(),
        title: p.title.clone(),
        body: p.body.clone(),
        link: p.link.clone(),
    });
    Ok(())
}
