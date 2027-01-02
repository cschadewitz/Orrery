//! A watch's turn (#1895): started for the fires no turn answered yet, and what is withheld from it.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_base::{OrreryError, Result, Timeout};
use orrery_core::ids::IdPrefix;
use orrery_model::coordinator::*;
use orrery_model::*;
use orrery_protocol::OperatorTarget;

use super::watching::active_watches;
use super::{CoordinatorService, CoordinatorServiceConfig, Live, RunningTurn, Wake, WakeFire, by_daemon, daemon_grant};
use crate::gateway::{LinkedWatchEnd, WatchDenied, WatchRead};
use crate::watches::wake_prompt;

/// How long a fire waits for its next turn after the first, and after the second, that failed under it
/// (#2676).
const RETELL_AFTER_MS: [i64; 2] = [60_000, 5 * 60_000];

/// When `fire_id` may have a turn (#2676): at once, or some time after the last turn that failed under it.
fn retell_at(thread: &CoordinatorThread, fire_id: &str) -> i64 {
    let named = |turn: &&CoordinatorTurn| turn.fires.iter().flatten().any(|id| id == fire_id);
    let turns = thread.turns.values().filter(|turn| coordinator_tell_failed(turn));
    let failed: Vec<_> = turns.filter(named).collect();
    let last = failed
        .iter()
        .rev()
        .find(|turn| turn.status == CoordinatorTurnStatus::Failed);
    let Some(ended) = last.and_then(|turn| coordinator_instant(turn.ended_at.as_deref()?)) else {
        return 0;
    };
    let [first, later] = RETELL_AFTER_MS;
    ended + if failed.len() == 1 { first } else { later }
}

/// Whether two stores are the same one (#1900).
pub(super) fn same_store(a: &OperatorTarget, b: &CoordinatorWatchTarget) -> bool {
    a.workspace_id == b.workspace_id && a.instance_id == b.instance_id
}

/// Fires that are kept out of every prompt: why, and what their watches end for.
struct RefusedFires {
    fires: Vec<CoordinatorPendingFire>,
    reason: CoordinatorFireWithheldReason,
    end: CoordinatorWatchEndReason,
}

impl RefusedFires {
    fn unread(fires: Vec<CoordinatorPendingFire>, reason: WatchDenied) -> Self {
        let (reason, end) = match reason {
            WatchDenied::Authority => (
                CoordinatorFireWithheldReason::Authority,
                CoordinatorWatchEndReason::Authority,
            ),
            WatchDenied::Unreadable => (
                CoordinatorFireWithheldReason::Unreadable,
                CoordinatorWatchEndReason::Unreadable,
            ),
        };
        RefusedFires { fires, reason, end }
    }

    /// A linked daemon's fires; no `why` is the owner's authority.
    fn linked(fires: Vec<CoordinatorPendingFire>, why: Option<LinkedWatchEnd>) -> Self {
        RefusedFires {
            fires,
            reason: withheld_reason(why),
            end: why.map_or(CoordinatorWatchEndReason::Authority, CoordinatorWatchEndReason::from),
        }
    }
}

/// A linked daemon's link that changed is said so (#1900); anything else is the owner's authority.
fn withheld_reason(why: Option<LinkedWatchEnd>) -> CoordinatorFireWithheldReason {
    match why {
        Some(LinkedWatchEnd::LinkChanged | LinkedWatchEnd::RelayEnded) => CoordinatorFireWithheldReason::LinkChanged,
        Some(LinkedWatchEnd::Authority | LinkedWatchEnd::Unreadable) | None => CoordinatorFireWithheldReason::Authority,
    }
}

impl Wake {
    /// The turn's prompt body: its action notices, then the fires still to be told.
    pub(super) fn text(&self) -> String {
        let fires: Vec<_> = self.fires.borrow().iter().map(|fire| fire.pending.clone()).collect();
        let text = wake_prompt(&fires);
        match &self.notices {
            Some(notices) => format!("{notices}\n\n{text}"),
            None => text,
        }
    }
}

impl CoordinatorService {
    /// Wake `thread_id` for its unanswered fires, without waiting. Never fails.
    pub(super) fn wake_soon(&self, thread_id: &str) {
        if !self.watching() {
            return;
        }
        let (me, thread_id) = (self.clone(), thread_id.to_owned());
        orrery_base::spawn(async move {
            if let Err(error) = me.wake(&thread_id).await {
                me.warn("coordinator could not wake a thread", &thread_id, &error);
            }
        });
    }

    /// Start a turn for `thread_id`'s fires that no turn answered yet (#1895), if none is running: the
    /// daemon's own turn, from its own journal. It runs as the owner's credential the watches were set under,
    /// checked again now (in force, still theirs, `coordinator.use`, and each fire's run read again as it
    /// stands); a fire that fails is withheld (`watch.withheld`) and its watch ends (`authority`,
    /// `unreadable`). The turn's prompt is composed at dispatch (`run_turn`), after a last synchronous check
    /// of each fire. Within the thread's wake-up rate: past it, the fires wait for the window to allow
    /// another turn. They wait too while every coordinator session is answering in another thread, and,
    /// after a turn that failed under them, for `RETELL_AFTER_MS` (#2676). A turn already running takes
    /// them when it ends.
    async fn wake(&self, thread_id: &str) -> Result<()> {
        let Some(config) = self.agent_config() else {
            return Ok(());
        };
        let Some(first) = self.open_thread(thread_id).await? else {
            return Ok(());
        };
        let live = self.live_for(&first);
        let again = {
            let _turn = live.lock.lock().await;
            live.waking.set(true);
            let started = self.wake_live(&live, &config).await;
            live.waking.set(false);
            // Held for a turn that did not start after all.
            if live.turn.borrow().is_none() {
                self.release_reserved(&live);
            }
            started?
        };
        if again {
            self.wake_soon(thread_id);
        }
        Ok(())
    }

    /// With the thread's turns held back. Whether the thread is to be woken afresh.
    async fn wake_live(&self, live: &Rc<Live>, config: &CoordinatorServiceConfig) -> Result<bool> {
        let thread_id = &*live.thread_id;
        if live.turn().is_some() || self.closed() {
            return Ok(false);
        }
        let idle = |thread: &CoordinatorThread| thread.running_turn.is_none();
        let Some(thread) = self.open_thread(thread_id).await?.filter(idle) else {
            return Ok(false);
        };
        // A fire whose turn failed waits before the next one (#2676); the others need not.
        let now = self.now();
        let (pending, later): (Vec<_>, Vec<_>) = coordinator_pending_fires(&thread)
            .into_iter()
            .partition(|pending| retell_at(&thread, &pending.fire.id) <= now);
        if let Some(at) = later.iter().map(|later| retell_at(&thread, &later.fire.id)).min() {
            self.wake_after(thread_id, at - now);
        }
        let Some(oldest) = pending.first() else {
            return Ok(false);
        };
        if self.wakes_later(&thread) {
            return Ok(false);
        }
        // One credential per turn: the fires of watches set under the first one's.
        let under = |watch: &CoordinatorWatch| self.gateway().carried_on(&watch.credential_id);
        let credential_id = under(&oldest.watch);
        let (batch, others): (Vec<_>, Vec<_>) = pending
            .into_iter()
            .partition(|fire| under(&fire.watch) == credential_id);
        let mut actor = MutationActor::new(thread.owner.clone());
        actor.credential_id = Some(credential_id.clone());
        if batch.iter().any(|fire| fire.watch.owner != thread.owner) || !self.gateway().owner_in_force(&actor) {
            // The credential no longer holds: none of its fires reaches a prompt, and its watches end.
            let refused = RefusedFires::unread(batch, WatchDenied::Authority);
            self.withhold_unanswered(thread_id, &refused).await?;
            let end = async {
                let now = self.open_thread(thread_id).await?;
                let Some(now) = now else { return Ok(()) };
                for watch in active_watches(&now).filter(|watch| under(watch) == credential_id) {
                    self.end_watch(&now, watch, refused.end, None).await?;
                }
                Ok::<_, OrreryError>(())
            };
            self.0.action_locks.run(thread_id, end).await?;
            // Other credentials' fires get their own turn.
            return Ok(!others.is_empty());
        }
        let (readable, refused) = self.read_again(&thread, &actor, &batch).await;
        if !refused.is_empty() {
            for refused in &refused {
                self.withhold_unanswered(thread_id, refused).await?;
            }
            // The rest wake the thread afresh, from the journal as it is now.
            return Ok(true);
        }
        // Every coordinator session is answering in another thread: the fires wait for one, untold.
        if !self.session_ahead(live, config).await || self.closed() {
            return Ok(false);
        }
        let mut turn = RunningTurn::new(
            self.new_id(IdPrefix::CoordinatorTurn),
            CoordinatorTurnCause::Watch,
            live.session_key.borrow().clone(),
            actor,
        );
        let mut started = CoordinatorEventTurnStarted::new(turn.id.clone(), turn.cause, turn.session_id.clone());
        started.fires = Some(batch.iter().map(|fire| fire.fire.id.clone()).collect());
        self.append(live, by_daemon(started)).await?;
        let notices = self.action_notices(live, &mut turn.held_notices).await?;
        turn.wake = Some(Wake {
            fires: readable.into(),
            notices,
        });
        // The prompt is composed at dispatch, from the fires still readable then.
        self.start_turn(live, turn, config.clone(), String::new());
        Ok(false)
    }

    /// The wake-up rate: at most so many watch turns in the window; then the thread waits for the oldest to
    /// leave it, and this says so.
    fn wakes_later(&self, thread: &CoordinatorThread) -> bool {
        let since = self.now() - COORDINATOR_RATE_WINDOW_MS;
        let turns = thread.turns.values();
        let mut starts: Vec<_> = turns
            .filter(|turn| turn.cause == CoordinatorTurnCause::Watch)
            .filter_map(|turn| coordinator_instant(&turn.started_at))
            .filter(|at| *at > since)
            .collect();
        starts.sort_unstable();
        let most = usize::try_from(COORDINATOR_WAKEUPS_PER_HOUR).unwrap_or_default();
        let Some(oldest) = starts.len().checked_sub(most).and_then(|first| starts.get(first)) else {
            return false;
        };
        let wait = oldest + COORDINATOR_RATE_WINDOW_MS - self.now();
        self.wake_after(&thread.id, wait + 1_000);
        true
    }

    /// Wake `thread_id` in `ms`, in place of any time it was to be woken at before.
    fn wake_after(&self, thread_id: &str, ms: i64) {
        if !self.watching() {
            return;
        }
        let (me, woken) = (self.weak(), thread_id.to_owned());
        let wait = u64::try_from(ms).unwrap_or_default().max(1_000);
        let timer = Timeout::new(wait, move || {
            if let Some(me) = me.get() {
                let timer = me.0.wake_timers.borrow_mut().remove(&woken);
                me.wake_soon(&woken);
                drop(timer);
            }
        });
        let before = self.0.wake_timers.borrow_mut().insert(thread_id.to_owned(), timer);
        drop(before);
    }

    /// Each fire's run, read again as the credential stands now: a fire was checked when it was recorded, and
    /// its turn may start much later. A run no longer theirs to read is withheld. A watch on a linked daemon
    /// (#1900) is checked here without a connection: the owner's grant, the link still theirs and still one
    /// they may name, and the thread's approval of that daemon still naming the store the watch was set
    /// against. Its run was read on a verified connection when it fired, and the grant is asked again at
    /// dispatch.
    async fn read_again(
        &self,
        thread: &CoordinatorThread,
        actor: &MutationActor,
        batch: &[CoordinatorPendingFire],
    ) -> (Vec<WakeFire>, Vec<RefusedFires>) {
        type Place<'a> = (Option<&'a str>, &'a str);
        let place = |fire: &CoordinatorPendingFire| (fire.watch.daemon.clone(), fire.watch.run_id.clone());
        let mut places: IndexMap<_, Vec<CoordinatorPendingFire>> = IndexMap::new();
        for fire in batch {
            places.entry(place(fire)).or_default().push(fire.clone());
        }
        let mut grants: HashMap<_, String> = HashMap::new();
        let mut refused = Vec::new();
        for (key, fires) in places {
            let (daemon, run_id): Place<'_> = (key.0.as_deref(), &key.1);
            let Some(daemon) = daemon else {
                match self.gateway().watch_read(actor, run_id).await {
                    WatchRead::Ok { grant, .. } => drop(grants.insert(key, grant)),
                    WatchRead::Denied { reason, .. } => refused.push(RefusedFires::unread(fires, reason)),
                }
                continue;
            };
            let grant = self.gateway().watch_grant(actor);
            let approved = daemon_grant(thread, daemon);
            let target = fires.first().and_then(|fire| fire.watch.target.as_ref());
            let same =
                matches!((&approved, target), (Some(approved), Some(target)) if same_store(&approved.target, target));
            let why = match same {
                false => Some(LinkedWatchEnd::LinkChanged),
                true => self
                    .gateway()
                    .linked_watch_refusal(actor, daemon, &thread.owner, grant.as_deref()),
            };
            match (why, grant) {
                (None, Some(grant)) => drop(grants.insert(key, grant)),
                (why, _) => refused.push(RefusedFires::linked(fires, why)),
            }
        }
        let readable = batch.iter().filter_map(|fire| {
            let grant = grants.get(&place(fire))?.clone();
            let pending = fire.clone();
            Some(WakeFire { pending, grant })
        });
        (readable.collect(), refused)
    }

    /// Keep fires which no turn answered out of every prompt (#1895): each is recorded withheld
    /// (`watch.withheld`), and its watch, if still active, ends for the same reason. Under the thread's action
    /// lock, from the journal as it is then.
    async fn withhold_unanswered(&self, thread_id: &str, refused: &RefusedFires) -> Result<()> {
        let withhold = async {
            let Some(thread) = self.open_thread(thread_id).await? else {
                return Ok(());
            };
            for CoordinatorPendingFire { watch, fire } in &refused.fires {
                let fires = thread.watches.get(&watch.id).map(|watch| &watch.fires);
                let now = fires.and_then(|fires| fires.iter().find(|now| now.id == fire.id));
                if now.is_none_or(|now| now.turn_id.is_some() || now.withheld.is_some()) {
                    continue;
                }
                let withheld = CoordinatorEventWatchWithheld::new(watch.id.clone(), fire.id.clone(), refused.reason);
                self.durable(thread_id, &thread.owner, by_daemon(withheld)).await?;
            }
            let watches = refused.fires.iter().map(|fire| &fire.watch.id);
            self.end_watches_of(thread_id, watches, refused.end).await
        };
        self.0.action_locks.run(thread_id, withhold).await
    }

    /// The fires of `turn`, a watch's, that may no longer be told to its agent (#1895): the owner's
    /// credential no longer in force, or its grant not the one each fire's run was read under at wake.
    /// Synchronous and never fails, so the prompt can follow its answer with no await between.
    pub(super) fn fires_withheld(&self, turn: &RunningTurn, wake: &Wake) -> Vec<WakeFire> {
        let fires = wake.fires.borrow();
        let withheld = fires.iter().filter(|fire| {
            !self.gateway().owner_in_force(&turn.actor)
                || !self.gateway().watch_grant_holds(&turn.actor, Some(&fire.grant))
                // A watch on a linked daemon (#1900): the link still the owner's, and still one they may name.
                || self.link_refusal(turn, fire).is_some()
        });
        withheld.cloned().collect()
    }

    /// Why a linked daemon's fire may no longer be told; `None` for one of this daemon's runs.
    fn link_refusal(&self, turn: &RunningTurn, fire: &WakeFire) -> Option<LinkedWatchEnd> {
        let daemon = fire.pending.watch.daemon.as_deref()?;
        let owner = &turn.actor.principal_id;
        self.gateway()
            .linked_watch_refusal(&turn.actor, daemon, owner, Some(&fire.grant))
    }

    /// Records that `fires`, which `turn` answers, were left out of its prompt (`watch.withheld`,
    /// `authority`) and ends their watches; they are dropped from the turn either way. A record that cannot
    /// be written leaves the journal claiming more was told than was, never less.
    pub(super) async fn withhold_fires(&self, live: &Live, turn: &RunningTurn, wake: &Wake, fires: Vec<WakeFire>) {
        let ids: HashSet<_> = fires.iter().map(|fire| &fire.pending.fire.id).collect();
        wake.fires
            .borrow_mut()
            .retain(|fire| !ids.contains(&fire.pending.fire.id));
        let withhold = async {
            for fire in &fires {
                let CoordinatorPendingFire { watch, fire: fired } = &fire.pending;
                let (reason, end) = match self.link_refusal(turn, fire) {
                    Some(link @ (LinkedWatchEnd::LinkChanged | LinkedWatchEnd::RelayEnded)) => {
                        (withheld_reason(Some(link)), link.into())
                    }
                    _ => (withheld_reason(None), CoordinatorWatchEndReason::Authority),
                };
                let mut withheld = CoordinatorEventWatchWithheld::new(watch.id.clone(), fired.id.clone(), reason);
                withheld.turn_id = Some(turn.id.clone());
                self.durable(&live.thread_id, &live.owner, by_daemon(withheld)).await?;
                self.end_watches_of(&live.thread_id, [&watch.id], end).await?;
            }
            Ok(())
        };
        if let Err(error) = self.0.action_locks.run(&live.thread_id, withhold).await {
            self.warn("coordinator could not record a withheld fire", &live.thread_id, &error);
        }
    }
}
