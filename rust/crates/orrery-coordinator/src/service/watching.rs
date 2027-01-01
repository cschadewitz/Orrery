//! Run watches (#1895): `watch_run` and `notify_user`, reading a watched run's log on, and a watch's end.

use std::collections::HashSet;
use std::rc::Rc;

use orrery_base::{Json, JsonObject, Promise, Result, json};
use orrery_core::ids::IdPrefix;
use orrery_js::json::to_value;
use orrery_model::coordinator::*;
use orrery_model::*;
use orrery_protocol::{CoordinatorToolsCallResult, CoordinatorWatchesCancelParams, CoordinatorWatchesCancelResult};
use orrery_schema::Parse;

use super::actions::{CallAnswer, call_arguments};
use super::calls::{Withheld, withheld};
use super::linked::LinkedPoll;
use super::mandates::MandateDecision;
use super::{CoordinatorService, Live, RunningTurn, SessionBinding, by_daemon, by_person, daemon_grant};
use crate::coordinator_model::cancel_coordinator_watch;
use crate::gateway::{
    CoordinatorCallScope, GatedCall, GatewayAnswer, GatewayCall, HERE, LinkedWatchStart, WatchDenied, WatchRead,
    coordinator_digest, error_code,
};
use crate::watches::{WATCH_REPLAY_PAGE, WatchSignal, linked_watch_signal, watch_signal};

fn invalid_arguments() -> GatewayAnswer {
    let message = "invalid arguments; consult this tool's input schema";
    GatewayAnswer::error("PROTOCOL_MESSAGE", message)
}

/// The answer the service gives itself: `result`, read through `method` when it was read.
fn answered(result: Json, refs: Vec<String>, method: Option<&str>) -> GatewayAnswer {
    GatewayAnswer {
        method: method.map(str::to_owned),
        ..GatewayAnswer::ok(result, refs, "")
    }
}

/// `{ runId, daemon? }`, the start of every answer about a watch.
fn watched_run(run_id: &str, daemon: Option<&str>) -> JsonObject {
    let mut run = JsonObject::new();
    run.insert("runId".to_owned(), run_id.into());
    if let Some(daemon) = daemon {
        run.insert("daemon".to_owned(), daemon.into());
    }
    run
}

/// `run` with `rest` after it.
fn with(mut run: JsonObject, rest: Json) -> Json {
    run.extend(call_arguments(&rest));
    Json::Object(run)
}

/// A mandate's decision on a call a watch's turn asked for.
enum Unasked {
    Covered {
        decision: Box<MandateDecision>,
        action_id: String,
    },
    /// No mandate covers it: nothing was proposed.
    Uncovered,
    /// Proposed, and withdrawn because the mandate no longer decided it.
    Withdrawn,
}

/// A watch to set, and where its run was last read to.
struct NewWatch {
    run_id: String,
    until: Vec<CoordinatorWatchCondition>,
    credential_id: String,
    after: i64,
    minutes: i64,
    linked: Option<(String, CoordinatorWatchTarget)>,
}

impl CoordinatorService {
    /// Whether this daemon runs watches: it has a feed, and is not `--read-only`.
    pub(super) fn watching(&self) -> bool {
        self.options().watches && self.options().watch_source.is_some() && !self.closed()
    }

    /// `watch_run` (#1895): set a watch on a run the owner can read now, or turn one off. A watch is set only
    /// in a turn a person's message started, under that turn's credential, and only while the run has not
    /// finished (a finished run answers so, and nothing is set). Its cursor is the run log's last event as
    /// the read saw it; events between that read and the watch's record are caught up.
    pub(super) async fn watch_run(
        &self,
        live: &Rc<Live>,
        turn: &Rc<RunningTurn>,
        call_id: &str,
        args: &Json,
    ) -> Result<GatewayCall> {
        // A watch on a linked daemon (#1900) names it; `here` is this daemon.
        let asked = call_arguments(args);
        let daemon = match asked.get("daemon") {
            None => None,
            Some(Json::String(daemon)) => Some(daemon.as_str()).filter(|daemon| *daemon != HERE),
            Some(_) => return Ok(invalid_arguments().into()),
        };
        let own = match args {
            Json::Null => json!({}),
            Json::Object(args) if args.contains_key("daemon") => {
                let rest = args.iter().filter(|(name, _)| *name != "daemon");
                Json::Object(rest.map(|(name, value)| (name.clone(), value.clone())).collect())
            }
            other => other.clone(),
        };
        let Ok(parsed) = CoordinatorWatchRunArgs::parse(&own) else {
            return Ok(invalid_arguments().into());
        };
        let denied = |code: &str, message: String| Ok(GatewayAnswer::denied(code, message).into());
        if !self.watching() || !self.gateway().watches_offered(&turn.actor) {
            let message = format!("the coordinator offers no tool {COORDINATOR_WATCH_TOOL} here");
            return denied("NOT_SUPPORTED", message);
        }
        let run_id = parsed.run_id.clone();
        if parsed.off {
            let off = self.watch_off(&live.thread_id, &run_id, daemon);
            return Ok(self.0.action_locks.run(&live.thread_id, off).await?.into());
        }
        if turn.cause != CoordinatorTurnCause::Message {
            let message = "a turn a watch started sets no watch; it may only read and call notify_user";
            return denied("WATCH_TURN", message.to_owned());
        }
        let Some(credential_id) = turn.actor.credential_id.clone() else {
            let message = "a watch needs the owner's token credential";
            return denied("NOT_SUPPORTED", message.to_owned());
        };
        let thread = self.thread(&live.thread_id).await?;
        let active: Vec<_> = thread.iter().flat_map(active_watches).collect();
        if let Some(existing) = active.iter().find(|watch| watches(watch, &run_id, daemon)) {
            return denied(
                "COORDINATOR_INVALID",
                format!(
                    "run {run_id} is already watched in this thread ({}); turn it off first",
                    existing.id
                ),
            );
        }
        if i64::try_from(active.len()).unwrap_or(i64::MAX) >= COORDINATOR_WATCHES_ACTIVE_MAX {
            let message = format!("a thread holds at most {COORDINATOR_WATCHES_ACTIVE_MAX} active watches");
            return denied("COORDINATOR_INVALID", message);
        }
        drop(active);
        let watch = NewWatch {
            run_id: run_id.clone(),
            until: parsed.until.unwrap_or_default(),
            credential_id,
            after: -1,
            minutes: parsed.expires_in_minutes.unwrap_or(COORDINATOR_WATCH_MINUTES_MAX),
            linked: None,
        };
        if let Some(daemon) = daemon {
            let daemon = daemon.to_owned();
            return self
                .watch_linked_run(live, turn, call_id, &asked, thread, daemon, watch)
                .await;
        }
        // The run as the owner may read it now: the guarded table's scope and visibility checks apply.
        let after = match self.gateway().watch_read(&turn.actor, &run_id).await {
            WatchRead::Denied { reason, code } => {
                let message = match reason {
                    WatchDenied::Authority => "Orrery refused the read for the thread's owner".to_owned(),
                    WatchDenied::Unreadable => format!("run {run_id} cannot be read"),
                };
                return denied(&code, message);
            }
            WatchRead::Ok {
                finished: true,
                outcome,
                ..
            } => {
                let mut finished = with(
                    watched_run(&run_id, None),
                    json!({ "watching": false, "finished": true }),
                );
                if let (Some(outcome), Json::Object(finished)) =
                    (outcome.filter(|word| !word.is_empty()), &mut finished)
                {
                    finished.insert("outcome".to_owned(), outcome.into());
                }
                return Ok(answered(finished, vec![run_id], Some("runs.get")).into());
            }
            WatchRead::Ok { last_seq, .. } => last_seq,
        };
        let watch = NewWatch { after, ..watch };
        let (set, answer) = self.set_watch(live, turn, call_id, &watch, "runs.get").await;
        if set.is_some() {
            self.index(&live.thread_id, &run_id);
            self.catch_up(&live.thread_id, &run_id);
        }
        Ok(answer.into())
    }

    /// `watch_run` with `off`. With the thread's action lock held.
    async fn watch_off(&self, thread_id: &str, run_id: &str, daemon: Option<&str>) -> Result<GatewayAnswer> {
        let run = watched_run(run_id, daemon);
        let thread = self.thread(thread_id).await?;
        let watch = thread.as_ref().and_then(|thread| {
            let watch = active_watches(thread).find(|watch| watches(watch, run_id, daemon))?;
            Some((thread, watch))
        });
        let Some((thread, watch)) = watch else {
            let digest = coordinator_digest(&Json::Object(run.clone()));
            let mut answer = answered(with(run, json!({ "watching": false })), vec![run_id.to_owned()], None);
            answer.result_digest = Some(digest);
            return Ok(answer);
        };
        self.end_watch(thread, watch, CoordinatorWatchEndReason::Off, None)
            .await?;
        let result = with(run, json!({ "watchId": watch.id, "watching": false }));
        Ok(answered(result, vec![run_id.to_owned(), watch.id.clone()], None))
    }

    /// Journal `watch` as set by the call: its id, or `None` when nothing is watched, and the call's answer.
    async fn set_watch(
        &self,
        live: &Live,
        turn: &RunningTurn,
        call_id: &str,
        watch: &NewWatch,
        method: &str,
    ) -> (Option<String>, GatewayAnswer) {
        let watch_id = self.new_id(IdPrefix::CoordinatorWatch);
        let expires_at = self.iso_in(watch.minutes * 60_000);
        let (daemon, target) = watch.linked.clone().unzip();
        let set = CoordinatorEventWatchSet {
            watch_id: watch_id.clone(),
            call_id: call_id.to_owned(),
            turn_id: turn.id.clone(),
            run_id: watch.run_id.clone(),
            until: watch.until.clone(),
            credential_id: watch.credential_id.clone(),
            after: watch.after,
            max_fires: COORDINATOR_WATCH_FIRES_MAX,
            expires_at: expires_at.clone(),
            daemon: daemon.clone(),
            target,
        };
        let set = self.durable(&live.thread_id, &live.owner, by_daemon(set));
        // The turn may have ended meanwhile, or the thread's limits refuse it: then nothing is watched.
        if let Err(error) = self.0.action_locks.run(&live.thread_id, set).await {
            let message = "the watch could not be recorded; nothing is watched";
            return (None, GatewayAnswer::denied(error_code(&error), message));
        }
        let mut result = JsonObject::new();
        result.insert("watchId".to_owned(), watch_id.clone().into());
        result.extend(watched_run(&watch.run_id, daemon.as_deref()));
        let rest = json!({ "until": to_value(&watch.until), "expiresAt": expires_at, "watching": true });
        let refs = vec![watch.run_id.clone(), watch_id.clone()];
        (Some(watch_id), answered(with(result, rest), refs, Some(method)))
    }

    /// `watch_run` naming linked daemon `daemon` (#1900), in a person's turn: the link must be the thread
    /// owner's and approved in this thread (a first use is a card, as for any routed call). The run is read
    /// there on a verified connection (`LinkedDaemons::session`), and the watch records the last event that
    /// read saw and the store it was read from. From then on it is polled.
    #[allow(
        clippy::too_many_arguments,
        reason = "the call, what it belongs to and the watch it asks for"
    )]
    async fn watch_linked_run(
        &self,
        live: &Rc<Live>,
        turn: &Rc<RunningTurn>,
        call_id: &str,
        asked: &JsonObject,
        thread: Option<CoordinatorThread>,
        daemon: String,
        watch: NewWatch,
    ) -> Result<GatewayCall> {
        let open = |thread: &CoordinatorThread| thread.status == CoordinatorThreadStatus::Open;
        let Some(thread) = thread.filter(open).map(Rc::new) else {
            let message = "the thread is not open; nothing is watched";
            return Ok(GatewayAnswer::denied("RUN_STATE", message).into());
        };
        let approvals = thread.clone();
        let mut scope = CoordinatorCallScope::new(live.thread_id.clone());
        scope.owner = Some(thread.owner.clone());
        scope.daemon_grant = Some(Rc::new(move |daemon| daemon_grant(&approvals, daemon)));
        scope.watch_turn = turn.cause == CoordinatorTurnCause::Watch;
        let gateway = self.gateway();
        let started = gateway
            .linked_watch_start(&turn.actor, &daemon, &watch.run_id, asked, &scope)
            .await;
        let started = match started {
            LinkedWatchStart::Refused(answer) => return Ok(answer.into()),
            LinkedWatchStart::Gated(gated) => return Ok(gated.into()),
            LinkedWatchStart::Read(started) => started,
        };
        let ends = |signal: Option<WatchSignal>| signal.is_some_and(|signal| signal.terminal);
        if started.events.iter().any(|event| ends(linked_watch_signal(event))) {
            let run = watched_run(&watch.run_id, Some(&daemon));
            let result = with(run, json!({ "watching": false, "finished": true }));
            return Ok(answered(result, vec![watch.run_id], Some("operator.page")).into());
        }
        let target = CoordinatorWatchTarget {
            workspace_id: started.target.workspace_id,
            instance_id: started.target.instance_id,
        };
        let watch = NewWatch {
            after: started.last_seq,
            linked: Some((daemon, target)),
            ..watch
        };
        let (set, answer) = self.set_watch(live, turn, call_id, &watch, "operator.page").await;
        if let Some(watch_id) = set {
            let poll = LinkedPoll::new(&live.thread_id);
            *poll.heard_at.borrow_mut() = Some(self.iso_now());
            let mut polls = self.0.linked_polls.borrow_mut();
            polls.insert(watch_id.clone(), Rc::new(poll));
            drop(polls);
            self.schedule_linked(&live.thread_id, &watch_id, self.options().linked_watch_poll_ms);
        }
        Ok(answer.into())
    }

    /// `notify_user` (#1895): a notification for the thread's owner alone, journaled (`user.notified`) and
    /// announced to that owner as the thread's change; an app reading the journal after it reconnects finds
    /// it there. Agent text, inert; it carries no action, choice or approval. Rate limited per thread
    /// (`COORDINATOR_NOTIFICATIONS_PER_HOUR`, enforced by the reducer as well).
    pub(super) async fn notify_user(
        &self,
        live: &Live,
        turn: &RunningTurn,
        call_id: &str,
        args: &Json,
    ) -> Result<GatewayAnswer> {
        let own = match args {
            Json::Null => json!({}),
            other => other.clone(),
        };
        let Ok(CoordinatorNotifyUserArgs { title, body, link }) = CoordinatorNotifyUserArgs::parse(&own) else {
            return Ok(invalid_arguments());
        };
        if !self.watching() || !self.gateway().watches_offered(&turn.actor) {
            let message = format!("the coordinator offers no tool {COORDINATOR_NOTIFY_TOOL} here");
            return Ok(GatewayAnswer::denied("NOT_SUPPORTED", message));
        }
        let thread = self.thread(&live.thread_id).await?;
        let since = self.now() - COORDINATOR_RATE_WINDOW_MS;
        let notifications = thread.iter().flat_map(|thread| &thread.notifications);
        let recent = notifications.filter(|sent| coordinator_instant(&sent.at).is_some_and(|at| at > since));
        if i64::try_from(recent.count()).unwrap_or(i64::MAX) >= COORDINATOR_NOTIFICATIONS_PER_HOUR {
            let message = format!(
                "at most {COORDINATOR_NOTIFICATIONS_PER_HOUR} notifications an hour in a thread; nothing was sent"
            );
            return Ok(GatewayAnswer::denied("RATE_LIMITED", message));
        }
        // Only the thread's owner is notified, and only while their credential holds.
        if !self.gateway().owner_in_force(&turn.actor) || turn.actor.principal_id != live.owner {
            let message = "the owner's credential no longer holds; nothing was sent";
            return Ok(GatewayAnswer::denied("AUTH_INVALID", message));
        }
        let refs = match &link {
            Some(link) => link.run_id.iter().chain([&link.id]).cloned().collect(),
            None => Vec::new(),
        };
        let mut notified = CoordinatorEventUserNotified::new(call_id.to_owned(), turn.id.clone(), title);
        notified.body = body;
        notified.link = link;
        if let Err(error) = self.append(live, by_daemon(notified)).await {
            let message = "the notification could not be recorded; nothing was sent";
            return Ok(GatewayAnswer::denied(error_code(&error), message));
        }
        Ok(answered(json!({ "notified": true }), refs, None))
    }

    /// A change asked for in a watch's turn (#1895). Under the thread's action lock, so no person's decision,
    /// revocation or close comes between: if an active mandate of the owner's covers it now and its approver
    /// may still make it, it is proposed and decided by that mandate at once, exactly as `decide_by_mandate`
    /// decides any covered call. Otherwise nothing is proposed (the call is answered `denied`,
    /// `WATCH_TURN`); and a proposal the mandate no longer decided (its approver's credential changed while
    /// it was recorded) is withdrawn, never left as a card.
    pub(super) async fn propose_unasked(
        &self,
        live: &Rc<Live>,
        turn: &Rc<RunningTurn>,
        binding: &Rc<SessionBinding>,
        call_id: &str,
        gated: GatedCall,
        args: &Json,
    ) -> Result<CoordinatorToolsCallResult> {
        let late = "the turn ended before the call was checked; nothing was done";
        if let Some(refused) = self.unproposed(live, turn, binding, call_id, late).await? {
            return Ok(refused);
        }
        // The turn's end waits for this rather than recording the call unanswered.
        let checked = self.takes_over(turn, call_id);
        let decide = self.decide_unasked(live, call_id, &gated, args);
        let decided = self.0.action_locks.run(&live.thread_id, decide).await;
        checked.resolve(false);
        let written = match decided {
            Ok(Unasked::Covered { decision, action_id }) => {
                return self
                    .deliver_covered(live, turn, binding, call_id, &action_id, &gated, *decision)
                    .await;
            }
            Ok(Unasked::Uncovered) => false,
            Ok(Unasked::Withdrawn) => true,
            Err(error) => {
                turn.settled(call_id);
                self.warn(
                    "coordinator could not check a watch turn's call",
                    &live.thread_id,
                    &error,
                );
                let outcome = CoordinatorToolOutcome::Error;
                let mut failed = CoordinatorToolsCallResult::new(call_id.to_owned(), outcome, self.iso_now());
                failed.code = Some(error_code(&error));
                failed.message = Some("nothing was done".to_owned());
                return Ok(failed);
            }
        };
        turn.settled(call_id);
        if !written {
            let denied = CallAnswer::denied("WATCH_TURN");
            // The agent is refused whether or not the refusal could be recorded.
            drop(self.answer_call(&live.thread_id, &live.owner, call_id, denied).await);
        }
        let gone = withheld(live, turn, binding);
        self.settle_delivery(live, turn, call_id, gone.map(Withheld::code));
        let mut refused = self.refused(
            "WATCH_TURN",
            "A turn a watch started may only read and call notify_user; no mandate the person granted covers this call, so nothing was done and nothing waits for them. Tell them with notify_user if it matters.",
        );
        refused.call_id = call_id.to_owned();
        Ok(refused)
    }

    /// With the thread's action lock held: have a mandate decide `gated` and make it, or leave it undone.
    async fn decide_unasked(&self, live: &Live, call_id: &str, gated: &GatedCall, args: &Json) -> Result<Unasked> {
        let Some(thread) = self.open_thread(&live.thread_id).await? else {
            return Ok(Unasked::Uncovered);
        };
        let now = self.iso_now();
        let record = gated.args.clone().unwrap_or_else(|| call_arguments(args));
        let covers = |mandate: &CoordinatorMandate| {
            let daemon = gated.daemon.as_deref();
            mandate.approver == thread.owner
                && coordinator_mandate_covers(mandate, &gated.tool, Some(&record), daemon, &now).is_none()
                && self
                    .gateway()
                    .may_use_mandate(&self.mandate_approver(mandate), &gated.tool)
        };
        if !thread.mandates.values().any(covers) {
            return Ok(Unasked::Uncovered);
        }
        let action_id = self.new_id(IdPrefix::CoordinatorAction);
        let proposal = self.proposal(&action_id, call_id, gated, args);
        self.durable(&live.thread_id, &live.owner, proposal).await?;
        let (_, nobody_waits) = Promise::with_resolver();
        match self.decide_by_mandate(&live.thread_id, &action_id, &nobody_waits).await {
            Ok(Some(decision)) => {
                let decision = Box::new(decision);
                return Ok(Unasked::Covered { decision, action_id });
            }
            Ok(None) => {}
            Err(error) => {
                let message = "coordinator mandate check failed in a watch's turn; the action is withdrawn";
                self.warn_action(message, &live.thread_id, &action_id, &error);
            }
        }
        let after = self.thread(&live.thread_id).await?;
        let action = after.as_ref().and_then(|thread| thread.actions.get(&action_id));
        if action.is_some_and(|action| action.status == CoordinatorActionStatus::Proposed) {
            let withdrawn = CoordinatorEventActionWithdrawn { action_id };
            self.durable(&live.thread_id, &live.owner, by_daemon(withdrawn)).await?;
            let denied = CallAnswer::denied("WATCH_TURN");
            self.answer_call(&live.thread_id, &live.owner, call_id, denied).await?;
        }
        Ok(Unasked::Withdrawn)
    }

    // ------------------------------------------------------------------------------- the feed

    /// Subscribe to the run-log feed, index every active watch and catch each up from its cursor.
    pub(super) async fn start_watches(&self) {
        self.ready().await;
        let Some(source) = self.options().watch_source.clone() else {
            return;
        };
        if !self.watching() || self.0.watching.borrow().is_some() {
            return;
        }
        let me = self.weak();
        let heard = move |event: &OrreryEvent| {
            if let Some(me) = me.get() {
                me.heard(event);
            }
        };
        *self.0.watching.borrow_mut() = Some(source.subscribe(Rc::new(heard), None));
        let ids = self.thread_ids("coordinator watches could not list threads").await;
        for thread_id in ids.unwrap_or_default() {
            match self.open_thread(&thread_id).await {
                Ok(None) => {}
                Ok(Some(thread)) => {
                    for watch in active_watches(&thread) {
                        // A watch on a linked daemon (#1900) is polled from its cursor; a local one reads the feed.
                        if watch.daemon.is_some() {
                            self.schedule_linked(&thread_id, &watch.id, 0);
                        } else {
                            self.index(&thread_id, &watch.run_id);
                            self.catch_up(&thread_id, &watch.run_id);
                        }
                    }
                    // Fires a restart left unanswered wake the thread now.
                    self.wake_soon(&thread_id);
                }
                Err(error) => self.warn("coordinator watches skipped a thread", &thread_id, &error),
            }
        }
    }

    fn index(&self, thread_id: &str, run_id: &str) {
        let mut watched = self.0.watched.borrow_mut();
        let threads = watched.entry(run_id.to_owned()).or_default();
        threads.insert(thread_id.to_owned());
    }

    pub(super) fn unwatch_thread(&self, thread_id: &str) {
        self.0.watched.borrow_mut().retain(|_, threads| {
            threads.shift_remove(thread_id);
            !threads.is_empty()
        });
        self.0.wake_timers.borrow_mut().remove(thread_id);
        self.0.slot_waiters.borrow_mut().shift_remove(thread_id);
        let mut polls = self.0.linked_polls.borrow_mut();
        polls.retain(|_, poll| {
            let other = poll.thread_id != thread_id;
            if !other {
                poll.timer.take();
            }
            other
        });
    }

    /// A live run-log event: catch up every thread watching its run. Cheap when nobody watches it.
    fn heard(&self, event: &OrreryEvent) {
        let threads: Vec<_> = match self.0.watched.borrow().get(&event.run_id) {
            Some(threads) => threads.iter().cloned().collect(),
            None => return,
        };
        for thread_id in threads {
            self.catch_up(&thread_id, &event.run_id);
        }
    }

    /// Queue a catch-up of `thread_id`'s watch on `run_id`, unless one is already waiting.
    fn catch_up(&self, thread_id: &str, run_id: &str) {
        let key = (thread_id.to_owned(), run_id.to_owned());
        if !self.watching() || !self.0.watch_queued.borrow_mut().insert(key.clone()) {
            return;
        }
        let me = self.clone();
        orrery_base::spawn(async move {
            let (thread_id, run_id) = &key;
            let read = async {
                me.0.watch_queued.borrow_mut().remove(&key);
                me.read_on(thread_id, run_id).await
            };
            if let Err(error) = me.0.action_locks.run(thread_id, read).await {
                me.options().logger.warn(
                    "coordinator watch could not read on",
                    json!({ "threadId": thread_id, "runId": run_id, "error": error.to_js_string() }),
                );
            }
        });
    }

    /// The actor a watch reads as: its owner, as the credential that stands for the one it was set under
    /// (#2675).
    pub(super) fn watch_actor(&self, watch: &CoordinatorWatch) -> MutationActor {
        let mut actor = MutationActor::new(watch.owner.clone());
        actor.credential_id = Some(self.gateway().carried_on(&watch.credential_id));
        actor
    }

    /// With the thread's action lock held: read the watched run's log on from where the watch last looked, in
    /// order, and fire for each event that meets a condition. Before each fire (and before a run's end ends
    /// it) the owner's credential is checked as it stands now and must still read the run; if not, the watch
    /// ends (`authority`, `unreadable`) and does not fire. Fail closed.
    async fn read_on(&self, thread_id: &str, run_id: &str) -> Result<()> {
        if self.options().watch_source.is_none() {
            return Ok(());
        }
        let Some(thread) = self.open_thread(thread_id).await? else {
            self.unwatch_thread(thread_id);
            return Ok(());
        };
        let mut fired = false;
        let watching = active_watches(&thread)
            // A watch on a linked daemon (#1900) is never fired by this daemon's run of the same id.
            .filter(|watch| watches(watch, run_id, None));
        for watch in watching {
            self.read_watch(&thread, watch, &mut fired).await?;
        }
        if fired {
            self.wake_soon(thread_id);
        }
        Ok(())
    }

    async fn read_watch(&self, thread: &CoordinatorThread, watch: &CoordinatorWatch, fired: &mut bool) -> Result<()> {
        use CoordinatorWatchEndReason as End;
        let Some(source) = self.options().watch_source.clone() else {
            return Ok(());
        };
        let actor = self.watch_actor(watch);
        let mut fires = watch.fires.len();
        let mut seen = watch.cursor.max(self.watch_seen(&watch.id));
        loop {
            if coordinator_deadline_passed(&watch.expires_at, &self.iso_now()) {
                self.end_watch(thread, watch, End::Expired, None).await?;
                return Ok(());
            }
            let events = source
                .events_range(&watch.run_id, Some(seen), Some(WATCH_REPLAY_PAGE))
                .await?;
            for event in &events {
                if event.seq <= seen {
                    continue;
                }
                let signal =
                    watch_signal(event).filter(|signal| signal.terminal || watch.until.contains(&signal.condition));
                let Some(signal) = signal else {
                    seen = event.seq;
                    self.0.watch_seen.borrow_mut().insert(watch.id.clone(), seen);
                    continue;
                };
                // The owner's credential as it stands now, and the run still theirs to read.
                let refused = match self.gateway().owner_in_force(&actor) {
                    false => Some(WatchDenied::Authority),
                    true => match self.gateway().watch_read(&actor, &watch.run_id).await {
                        WatchRead::Ok { .. } => None,
                        WatchRead::Denied { reason, .. } => Some(reason),
                    },
                };
                if let Some(refused) = refused {
                    let reason = match refused {
                        WatchDenied::Authority => End::Authority,
                        WatchDenied::Unreadable => End::Unreadable,
                    };
                    self.end_watch(thread, watch, reason, None).await?;
                    return Ok(());
                }
                if watch.until.contains(&signal.condition) {
                    self.fire(thread, &watch.id, event.seq, &signal).await?;
                    *fired = true;
                    fires = self.fires_of(thread, watch).await?;
                }
                seen = event.seq;
                self.0.watch_seen.borrow_mut().insert(watch.id.clone(), seen);
                if signal.terminal {
                    self.end_watch(thread, watch, End::RunFinished, None).await?;
                    return Ok(());
                }
                if exhausted(watch, fires) {
                    self.end_watch(thread, watch, End::Exhausted, None).await?;
                    return Ok(());
                }
            }
            if events.len() < WATCH_REPLAY_PAGE {
                return Ok(());
            }
        }
    }

    /// The last run-log event the watch looked at beyond its journaled cursor; -1 before any.
    pub(super) fn watch_seen(&self, watch_id: &str) -> i64 {
        self.0.watch_seen.borrow().get(watch_id).copied().unwrap_or(-1)
    }

    /// How many times the watch has fired, as the journal is now.
    pub(super) async fn fires_of(&self, thread: &CoordinatorThread, watch: &CoordinatorWatch) -> Result<usize> {
        let now = self.thread(&thread.id).await?;
        let now = now.as_ref().and_then(|now| now.watches.get(&watch.id));
        Ok(now.map_or(watch.fires.len(), |watch| watch.fires.len()))
    }

    /// `watch.fired`, durably.
    pub(super) async fn fire(
        &self,
        thread: &CoordinatorThread,
        watch_id: &str,
        event_seq: i64,
        signal: &WatchSignal,
    ) -> Result<()> {
        let fired = CoordinatorEventWatchFired {
            watch_id: watch_id.to_owned(),
            fire_id: self.new_id(IdPrefix::CoordinatorFire),
            event_seq,
            condition: signal.condition,
            event: signal.event.clone(),
            step_run_id: signal.step_run_id.clone(),
            detail: signal.detail.clone(),
        };
        self.durable(&thread.id, &thread.owner, by_daemon(fired)).await?;
        Ok(())
    }

    // ------------------------------------------------------------------------------- a watch's end

    /// End `watch` for `reason`, durably, and drop it from the index (or, on a linked daemon, stop its
    /// polls). True when this call wrote the end (a racing end lands once).
    pub(super) async fn end_watch(
        &self,
        thread: &CoordinatorThread,
        watch: &CoordinatorWatch,
        reason: CoordinatorWatchEndReason,
        by: Option<&str>,
    ) -> Result<bool> {
        let ended = CoordinatorEventWatchEnded {
            watch_id: watch.id.clone(),
            reason,
        };
        let input = match by {
            Some(principal) => by_person(principal, ended),
            None => by_daemon(ended),
        };
        let written = self.durable(&thread.id, &thread.owner, input).await?;
        self.0.watch_seen.borrow_mut().remove(&watch.id);
        // A watch on a linked daemon (#1900) is polled, never indexed: ending it, for any reason (a person's
        // cancel included), stops its polls.
        if watch.daemon.is_some() {
            self.drop_linked(&watch.id);
            return Ok(written.fresh);
        }
        let now = self.thread(&thread.id).await?;
        let mut active = now.iter().flat_map(active_watches);
        if !active.any(|other| watches(other, &watch.run_id, None)) {
            let mut watched = self.0.watched.borrow_mut();
            if let Some(threads) = watched.get_mut(&watch.run_id) {
                threads.shift_remove(&thread.id);
                if threads.is_empty() {
                    watched.remove(&watch.run_id);
                }
            }
        }
        Ok(written.fresh)
    }

    /// An expired watch fires no more (#1895); the record says so.
    pub(super) async fn expire_watches(&self, thread: &CoordinatorThread, now: &str) -> Result<()> {
        for watch in active_watches(thread) {
            if coordinator_deadline_passed(&watch.expires_at, now) {
                let reason = CoordinatorWatchEndReason::Expired;
                self.end_watch(thread, watch, reason, None).await?;
            }
        }
        Ok(())
    }

    pub(super) async fn cancel_watch(
        &self,
        params: CoordinatorWatchesCancelParams,
        who: MutationActor,
    ) -> Result<CoordinatorWatchesCancelResult> {
        self.owned(&params.thread_id, &who).await?;
        let now = || self.iso_now();
        let end = async |thread: &CoordinatorThread, watch: &CoordinatorWatch| {
            let reason = CoordinatorWatchEndReason::Cancelled;
            self.end_watch(thread, watch, reason, Some(&who.principal_id)).await
        };
        let cancel = cancel_coordinator_watch(self.journal(), &who, &params, &now, end);
        self.0.action_locks.run(&params.thread_id, cancel).await
    }

    /// `coordinator.stop`: end every active watch of `who`'s threads (#1895), each under its thread's lock.
    pub(super) async fn end_watches(&self, who: &MutationActor) {
        // An unreadable list is not logged here: ending the mandates, just before, has logged it.
        for thread_id in self.journal().list().await.unwrap_or_default() {
            let end = async {
                let thread = self.open_thread(&thread_id).await?;
                let owned = thread.iter().filter(|thread| thread.owner == who.principal_id);
                for (thread, watch) in owned.flat_map(|thread| active_watches(thread).map(move |watch| (thread, watch)))
                {
                    let reason = CoordinatorWatchEndReason::Stopped;
                    self.end_watch(thread, watch, reason, Some(&who.principal_id)).await?;
                }
                Ok(())
            };
            if let Err(error) = self.0.action_locks.run(&thread_id, end).await {
                self.warn("coordinator stop could not end a thread's watches", &thread_id, &error);
            }
        }
    }

    /// End the still-active watches named in `watch_ids` for `reason`. With the thread's action lock held.
    pub(super) async fn end_watches_of(
        &self,
        thread_id: &str,
        watch_ids: impl IntoIterator<Item = &String>,
        reason: CoordinatorWatchEndReason,
    ) -> Result<()> {
        let mut done = HashSet::new();
        for watch_id in watch_ids {
            if !done.insert(watch_id) {
                continue;
            }
            let Some(thread) = self.thread(thread_id).await? else {
                continue;
            };
            let active = |watch: &&CoordinatorWatch| watch.status == CoordinatorActiveStatus::Active;
            if let Some(watch) = thread.watches.get(watch_id).filter(active) {
                self.end_watch(&thread, watch, reason, None).await?;
            }
        }
        Ok(())
    }
}

pub(super) fn active_watches(thread: &CoordinatorThread) -> impl Iterator<Item = &CoordinatorWatch> {
    let watches = thread.watches.values();
    watches.filter(|watch| watch.status == CoordinatorActiveStatus::Active)
}

/// Whether `watch` is on `run_id` of `daemon` (this one, when `None`).
fn watches(watch: &CoordinatorWatch, run_id: &str, daemon: Option<&str>) -> bool {
    watch.run_id == run_id && watch.daemon.as_deref() == daemon
}

/// Whether a watch that has fired `fires` times may not fire again.
pub(super) fn exhausted(watch: &CoordinatorWatch, fires: usize) -> bool {
    i64::try_from(fires).unwrap_or(i64::MAX) >= watch.max_fires
}
