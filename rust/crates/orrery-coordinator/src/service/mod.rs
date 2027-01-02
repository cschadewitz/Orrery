//! `CoordinatorService` (#1881; incubating flag `coordinator`, ADR 0014): the coordinator's methods
//! with an agent behind them. It replaces the stub (#1880) behind the same `CoordinatorModel`, and
//! keeps the stub's thread reads and writes (open, list, get, close, the person's message) by
//! delegating to it over the same journal and change hub.
//!
//! A turn: `coordinator.send` records the person's message, writes `turn.started` and returns its
//! id; the turn then runs in the background. The thread's host session is opened if it is not live
//! (`CoordinatorHost`), and prompted. Its text streams to the owner as `coordinator.update`,
//! coalesced per turn every `updateIntervalMs`, and lands in the journal as one `message.agent` when
//! the turn ends. Each tool call reaches the gateway through the session's binding, and is journaled
//! as `tool.called` before it runs and `tool.result` after, as digests and identifiers. The turn ends
//! with `turn.finished`: completed, cancelled (`coordinator.cancelTurn`, `coordinator.stop`, closing
//! the thread or the daemon) or failed with the code that ended it.
//!
//! Sessions: one per thread at most, up to `coordinator.maxLiveSessions` at once. Opening one when
//! every slot is held closes the least recently used idle one first. A session with no turn for
//! `coordinator.idleCloseMinutes` is closed; the thread stays, and its next turn asks the route to
//! load the earlier session (`resumeSessionId`) and, where it opens a fresh one instead, primes it
//! from the journal. The journal is the source of truth; the agent's transcript is a cache.
//!
//! A read that completes late is not delivered as live. When the gateway answers, the call is checked
//! again: if the turn it was made in has ended (cancelled, stopped, closed, or finished without it)
//! or the session it came through was closed (its binding revoked), the result is withheld. The
//! agent is answered `RUN_STATE`, and the journal records the call as an error (`turn-ended` or
//! `session-ended`) with no result digest or refs. The gateway makes the same check of the owner's
//! credential.
//!
//! A result that passes is journaled (`tool.result`: what was produced) and then checked a last time,
//! at delivery: the captured turn and session must still be current and the owner's credential must
//! still hold the method it was read through (`CoordinatorTools::holds`). Only then is the body
//! returned, with no await in between, and `tool.delivered` records `delivered`; otherwise it records
//! `withheld` and the agent gets `RUN_STATE` or `AUTH_INVALID`. The call stays outstanding until that
//! settles. A turn that ends with calls still outstanding records each of them before
//! `turn.finished`: one with no result yet as an error result, one whose result is being journaled
//! as `withheld` once it lands; their answers are then dropped.
//!
//! Nothing is settled at delivery. A read that hands something over durably does it before it
//! answers, so before every one of these checks, and in a form a withheld result cannot strand: a
//! principal participant's inbox (#1890, `peers-principal.ts`) marks its batch received when it reads
//! it, and every read by the same authorized thread returns its received, unacknowledged messages
//! again (same ids, flagged `redelivery`) until the thread acknowledges them. So a result withheld
//! here, or lost with the daemon after its journal write, leaves the batch to the next read, and the
//! last check stays synchronous and immediately before the return.
//!
//! Restart: the journal is read back first (`ready`). A turn still marked running was cut off when
//! the daemon went away: it is written `turn.interrupted` (`daemon-restart`), after its unanswered
//! tool calls are written as errors (`interrupted`) and its results with no delivery record as
//! `unknown`. Reads are never repeated.
//!
//! The action gate (#1885). A tool that changes anything is never called on the agent's say-so: the
//! gateway answers `gated`, the service writes `action.proposed` (with the exact arguments, durably,
//! keyed by the new action id) and answers the call `waiting`. The thread's owner reads it
//! (`coordinator.actions.list`) and decides it (`coordinator.actions.decide`), holding
//! `coordinator.use` and the method's own permission at that moment; nothing is recorded for a
//! refused decider. An approval names the argument digest it approves and is journaled durably
//! before anything else happens; the call is then made as the approver:
//!
//! 1. the approval is re-read from the journal: still approved, never started, decided by the thread's
//!    owner, before its `executeBy` (`coordinator_deadline_passed`, the shared instant comparator), and
//!    its arguments still hash to the digest the call, the proposal and the approval all name;
//! 2. `action.started` is appended durably under the action's key, carrying the idempotency key
//!    derived from the action id; only the writer that lands it fresh makes the call, so a second
//!    decider, sweep or recovery never makes it again;
//! 3. the gateway makes the call (`CoordinatorTools::execute`), checking the approver's current
//!    credential, `coordinator.use`, the method's permission and the tool's offer again, and the
//!    guarded table checks scope, ownership and resources at the receiving side; the approval's
//!    `executeBy` goes with it and is asked again after the gateway's awaits and immediately before
//!    the handler, so a slow start, discovery or read refuses the call there instead of starting it
//!    late, recorded `failed` (`lapsed`) with `attempted: false`: no effect was attempted;
//! 4. `action.executed` (durable) records how it came out, and the call's `tool.result` follows. An
//!    answer that does not fit the tool's contract is `unknown` (`receipt-malformed`), never `ok`:
//!    the call may have taken effect, and like any settled action it is never made again.
//!
//! A denial answers the call `denied` with the person's note, and an action nobody decided expires at
//! `expiresAt` (24 hours by default, `coordinator.actionExpiryMinutes`) into `expired`, never a yes;
//! an approval whose call never started lapses at its `executeBy` the same way. The agent hears how
//! its waiting calls came out at the start of its next turn, notes included.
//!
//! After a restart, recovery settles what the journal shows before the daemon takes any call: a call
//! that was started and has no `action.executed` is recorded `unknown` under its idempotency key and
//! never made again; an approval whose call never started is not made by itself (the approver's
//! credential is not in the journal) and lapses at its `executeBy`; and a settled action whose call
//! still shows `waiting` gets its result. The coordinator never answers a permission ask.
//!
//! Workflow drafts (#1891) take one approval per draft. An executed, ok `create_workflow_draft` or
//! `open_workflow_draft` whose receipt names the approver's own draft (`draft_receipt`) covers that
//! draft in this thread: the service reads it from the journal at each call (`draft_grant`, the
//! latest such action for the workflow, decided by the thread's owner, with no later executed
//! discard of it) and hands it to the gateway, which makes the call as the person with a check the
//! draft service asks at the effect boundary, inside the draft's lock: the turn is still running
//! (`withheld`), no draft action of the workflow has started since the approval was read (counted
//! in `draft_epochs` before each such action's `action.started`), the person may still act, and the
//! draft is still the approved one. Such a call is journaled like a read, with `coveredBy` on its
//! `tool.result`; once it passed its check, it is journaled as it came out even if the turn ended
//! meanwhile (the turn's end waits for it), and its delivery is checked against the person's
//! authority to act (`CoordinatorTools::holds` with `act`).
//!
//! Summaries (#1906): once the messages a thread has not summarized hold `coordinator.summaryAfterChars`
//! characters, the turn that crossed it ends by asking the same session's model for a summary of the
//! conversation so far, after the answer is journaled and before `turn.finished`. Nothing is
//! delivered into the turn by then, so the model can call no tool while it summarizes; its words are
//! not streamed to the person. The summary is journaled by the daemon as `thread.summarized`, labelled
//! `writtenBy: "model"`, and a fresh session is primed from it (marked as the model's notes, not a
//! record, and never as instructions) and the messages after it. A summary that fails, times out or is
//! cancelled is skipped, and one that failed or timed out closes the session (it may be broken or still
//! busy); the next turn over the threshold asks again.
//!
//! Retention (#1906): a closed thread is purged `coordinator.retentionDays` after it closed (the
//! journal's own purge: only ids, owner, event types and times remain). It runs once recovery is done
//! and then every hour, never on a `--read-only` daemon. A thread holding an action that is not settled,
//! or one that executed with an `unknown` outcome not yet reconciled (`coordinator_purge_blocker` in
//! core), is kept, and looked at again on the next sweep.
//!
//! Project memory (#1905, with `project-memory` on too): a session that opens fresh is primed with
//! the same brief a step gets, composed for the thread's owner (memory.rs). Before that prompt is
//! sent the journal records `memory.briefed`: the brief's digest, entries and size, never its text. A
//! brief that cannot be composed or journaled is left out of the prompt, never sent unrecorded. At
//! dispatch, after the journal append and the read of the thread's history, the owner's credential,
//! project memory and the brief's scope are asked once more with no await before the prompt; if any
//! changed, or the turn ended, the prompt goes without the brief and the journal records
//! `memory.withheld`. A session the route loaded already holds its brief and gets none.
//!
//! Mandates (#1894, protocol 2.88). `request_mandate` is an action like any change, so asking for a
//! mandate is always a card. Approving it (possibly narrowed) is carried out like any approved call:
//! `action.started`, then, with the approver's credential, the request and the limits checked again,
//! `mandate.granted` (the approver and the credential they approved with), then `action.executed`.
//! Afterwards, every call that changes something is proposed as an action as before, and then, under
//! the thread's action lock, checked against the thread's active mandates as the journal has them now
//! (`coordinator_mandate_covers`, the reducer's own rule) and against the mandate approver's credential
//! as it stands now (`CoordinatorTools::may_use_mandate`). A covered action is decided by the mandate
//! (`action.decided` with `mandateId`, which the journal counts as a use, with an `executeBy` no later
//! than the mandate's expiry) and made at once through the same execute path as an approved card,
//! as the approver, with `via.mandate`; its answer goes back to the agent in the same call, after the
//! same delivery checks as a read. `mandate.used` records what it started (the runs its run tools may
//! then act on). Anything not covered, or whose approver may no longer make the call, is an ordinary
//! card: a mandate fails closed. Revoking (`coordinator.mandates.revoke`), `coordinator.stop` and
//! closing the thread end mandates under the same lock, so they take effect at the next call. An
//! expiry and the last use are recorded (`mandate.ended`) by the sweep and after the use, but coverage
//! never waits for those records. A restart that finds a grant started and not finished records it
//! `ok` if the mandate was granted and `failed` (nothing attempted) if not: the journal is its only
//! effect.
//!
//! Watches (#1895, watches.rs). `watch_run`, in a turn a person's message started, reads the run as
//! the owner (narrowed) and journals `watch.set` with the run log's last sequence number and the
//! turn's credential; `notify_user` journals `user.notified` for the owner alone, rate limited. The
//! service subscribes to the run-log feed and, under the thread's action lock, reads each watched run
//! on from the watch's cursor in order: before each fire (and before a run's end ends the watch) the
//! owner's credential is checked as it stands (`owner_in_force`, then the run read again), and a watch
//! whose check fails ends (`authority`, `unreadable`) instead of firing. A fire is journaled durably
//! under its run-log event, so a replay and the live feed never fire twice. The daemon then starts
//! one turn (`cause: "watch"`) for the fires no turn answered, once the thread is idle, within
//! `COORDINATOR_WAKEUPS_PER_HOUR`, as the credential the watches were set under (checked again, and
//! each fire's run read again as it stands then), and tells it only its own classification of the
//! events (`wake_prompt`). At dispatch, after the session's setup and the prompt's preparation, each
//! fire is asked once more, synchronously, with no await before the prompt: the credential in force
//! with the very grant its run was read under at wake (`watch_grant_holds`). A fire that fails either
//! check is recorded withheld (`watch.withheld`), its watch ends (`authority`, `unreadable`), and no
//! prompt names it; a turn left with no fire sends no prompt (`fires-withheld`). No turn starts for a fire
//! while every coordinator session is answering in another thread: it waits for one to be free. A turn that
//! failed, or that a restart or the daemon's close cut off, before it notified or proposed anything told
//! nothing, and its fires get another turn, `COORDINATOR_WATCH_TELLS_MAX` at most (#2676). That turn may only read, call
//! `notify_user` and turn a watch off: anything else is refused before the gateway, and a change a
//! mandate can cover is decided by an active mandate under the action lock or refused, with nothing
//! left waiting as a card (`action.withdrawn` if the mandate stopped covering it while it was
//! recorded). Watches end with their run, their time, their most fires, `coordinator.stop` and the
//! thread; after a restart they catch up from the journal, and unanswered fires wake the thread. A
//! `--read-only` daemon runs none.
//!
//! Watches on linked daemons (#1900). `watch_run` with `daemon` (a linked daemon this thread approved;
//! the first use is a card, as for any routed call, and never one from a watch's turn) reads the run
//! there through `LinkedDaemons::session` (a verified connection of its own, the binding checked again
//! before each call) and records the daemon and the store it was read from on `watch.set`. Such a watch
//! is polled (`poll_linked`), never by a probe and never by this daemon's feed: the read is made outside
//! the thread's lock and recorded under it. A daemon that cannot be reached is the watch's state
//! (`watch.link`, once per change, with when it was last heard), polled again with backoff, never the
//! run's end; it ends `unreachable` after `COORDINATOR_LINKED_WATCH_UNREACHABLE_MINUTES`, and once the
//! daemon answers again the run is read on from the cursor, so each event fires once. A link, store,
//! ownership or approval that no longer holds ends it (`link-changed`, `relay-ended`, `authority`), and
//! an app relay's watch ends when the relay does. Each fire is checked as a local one is: the owner's
//! grant and the link's ownership before it is recorded, at wake (with the thread's approval of the
//! daemon and its store), and synchronously at dispatch (`linked_watch_refusal`).
//!
//! The wire `coordinator.tools.call` refuses every caller (`session-credential-required`): the
//! coordinator's session reaches the gateway in process, no other host serves its tools (ADR 0014),
//! and no person's credential makes a call on the agent's behalf. `coordinator.tools.list` answers the
//! thread's owner with what the gateway offers them.
//!
//! From packages/daemon/src/coordinator/service.ts.

mod actions;
mod calls;
mod grants;
mod linked;
mod mandates;
mod notices;
mod prompts;
mod recovery;
mod sessions;
mod turns;
mod waking;
mod watching;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use indexmap::{IndexMap, IndexSet};
use orrery_base::{
    AbortController, Clock, Logger, OrreryError, Promise, Result, Subscription, Timeout, finish, iso_from_ms, json,
    silent_logger, system_clock,
};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_js::string;
use orrery_model::coordinator::*;
use orrery_model::*;
use orrery_protocol::*;
use orrery_store::CoordinatorJournal;
use tokio::sync::Mutex;
use tokio::task::AbortHandle;
use tokio::time::MissedTickBehavior;

pub use self::grants::{daemon_grant, draft_grant, view_grant};
use self::linked::LinkedPoll;
pub use self::recovery::{CoordinatorKeptThread, CoordinatorRetentionSweep, KeptReason};
use crate::coordinator_model::{
    CoordinatorChange, CoordinatorChangeHub, CoordinatorChangeSource, CoordinatorDaemons, CoordinatorModel,
    CoordinatorViewer, StubCoordinatorModel, list_coordinator_actions, list_coordinator_mandates, not_found, required,
    revoke_coordinator_mandate,
};
use crate::gateway::{CoordinatorMandateLimits, CoordinatorTools};
use crate::host::{CoordinatorHost, CoordinatorHostConfig, HostedSession, ReservedSession};
use crate::memory::CoordinatorMemory;
use crate::watches::{CoordinatorWatchSource, LINKED_WATCH_POLL_MS};

/// The `coordinator:` config section the service reads. Absent fields take the config's defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct CoordinatorServiceConfig {
    pub host: CoordinatorHostConfig,
    pub summary_after_chars: Option<i64>,
    pub retention_days: Option<i64>,
    /// How long a proposed action waits for a person; 24 hours when unset.
    pub action_expiry_minutes: Option<i64>,
    /// `coordinator.mandates` (#1894). Absent: mandates are off.
    pub mandates: Option<CoordinatorMandateLimits>,
    /// The turn limit of a one-off workflow that names none (#2445).
    pub one_off_max_turns: Option<i64>,
}

impl CoordinatorServiceConfig {
    /// The agent that hosts the coordinator, when one is configured.
    fn agent(&self) -> Option<&str> {
        self.host.agent.as_deref()
    }
}

pub struct CoordinatorServiceOptions {
    pub journal: Rc<dyn CoordinatorJournal>,
    pub gateway: Rc<dyn CoordinatorTools>,
    /// Absent: no agent can be opened, so a message starts no turn (the stub's behaviour).
    pub host: Option<Rc<CoordinatorHost>>,
    /// The `coordinator:` section in force; read at each open.
    pub config: Rc<dyn Fn() -> Option<CoordinatorServiceConfig>>,
    pub clock: Rc<dyn Clock>,
    pub logger: Rc<dyn Logger>,
    /// This daemon's project memory (#1905), with `project-memory` on: a fresh session is primed with
    /// its brief. The same object the gateway answers the memory tools with.
    pub memory: Option<Rc<CoordinatorMemory>>,
    /// How often a running turn's output is pushed. 100 ms, as `agent.update`.
    pub update_interval_ms: u64,
    /// How long a cancelled turn may take to end before its session is closed under it. 10 s.
    pub cancel_grace_ms: u64,
    /// How long a summary may take before it is given up. 60 s.
    pub summary_timeout_ms: u64,
    /// Purge closed threads past retention. False on a `--read-only` daemon.
    pub retention: bool,
    /// How often retention is swept after the first sweep. One hour.
    pub retention_sweep_ms: u64,
    /// How long after its approval an action's call may start (its `executeBy`). 5 minutes.
    pub execute_within_ms: i64,
    /// How often pending actions are checked for expiry once `start` ran. 60 s.
    pub sweep_interval_ms: u64,
    /// The run-log feed watches read (#1895): the engine's live events and its replay. Absent: no watch
    /// fires (a watch already set waits in the journal for a daemon that has one).
    pub watch_source: Option<Rc<dyn CoordinatorWatchSource>>,
    /// Run watches and their turns. False on a `--read-only` daemon.
    pub watches: bool,
    /// How often a watch on a linked daemon polls it while it answers (#1900). 30 s.
    pub linked_watch_poll_ms: i64,
}

impl CoordinatorServiceOptions {
    /// Everything else at its default.
    pub fn new(
        journal: Rc<dyn CoordinatorJournal>,
        gateway: Rc<dyn CoordinatorTools>,
        config: Rc<dyn Fn() -> Option<CoordinatorServiceConfig>>,
    ) -> Self {
        CoordinatorServiceOptions {
            journal,
            gateway,
            host: None,
            config,
            clock: system_clock(),
            logger: silent_logger(),
            memory: None,
            update_interval_ms: 100,
            cancel_grace_ms: 10_000,
            summary_timeout_ms: 60_000,
            retention: true,
            retention_sweep_ms: 60 * 60_000,
            execute_within_ms: 5 * 60_000,
            sweep_interval_ms: 60_000,
            watch_source: None,
            watches: true,
            linked_watch_poll_ms: LINKED_WATCH_POLL_MS,
        }
    }
}

const DEFAULT_ACTION_EXPIRY_MINUTES: i64 = 24 * 60;

struct RunningTurn {
    id: String,
    /// A person's message, or a watch that fired (#1895): a watch's turn may only read and notify.
    cause: CoordinatorTurnCause,
    /// The session key the turn was started for (`turn.started`); only that session writes into it.
    session_id: String,
    /// The person whose message started it: tool calls run as their credential, narrowed.
    actor: MutationActor,
    abort: AbortController,
    done: RefCell<Promise<()>>,
    pending: RefCell<Vec<CoordinatorUpdateItem>>,
    flush: RefCell<Option<Timeout>>,
    /// The calls made in the turn whose delivery has not settled, in the order they were made.
    outstanding: RefCell<IndexMap<String, Rc<Outstanding>>>,
    /// `tool.delivered` records of calls whose delivery settled: the turn's end waits for them.
    settling: RefCell<Vec<Promise<()>>>,
    /// Set as the turn starts to end: a call answered after this is withheld.
    ended: Cell<bool>,
    /// The held `message_agent` actions (#1888) whose outcome this turn's prompt tells: recorded
    /// `action.notified` only once that prompt was answered, so a turn that stops first tells them again.
    held_notices: Vec<String>,
    /// A watch's turn (#1895): what woke it.
    wake: Option<Wake>,
}

/// The fires a watch's turn is to tell the agent of, and the action notices to put first. The prompt
/// is composed from what remains of `fires` at dispatch, after the synchronous last check.
struct Wake {
    fires: RefCell<Vec<WakeFire>>,
    notices: Option<String>,
}

/// A fire a watch's turn answers, and the owner's grant its run was read under when it woke (#1895).
#[derive(Clone)]
struct WakeFire {
    pending: CoordinatorPendingFire,
    grant: String,
}

/// A call whose delivery has not settled. Nothing yet while the gateway reads; then whether its
/// `tool.result` landed, while that result is written.
#[derive(Default)]
struct Outstanding {
    journaled: RefCell<Option<Promise<bool>>>,
}

impl RunningTurn {
    fn new(id: String, cause: CoordinatorTurnCause, session_id: String, actor: MutationActor) -> Self {
        RunningTurn {
            id,
            cause,
            session_id,
            actor,
            abort: AbortController::new(),
            done: RefCell::new(Promise::resolved(())),
            pending: RefCell::default(),
            flush: RefCell::default(),
            outstanding: RefCell::default(),
            settling: RefCell::default(),
            ended: Cell::new(false),
            held_notices: Vec::new(),
            wake: None,
        }
    }

    fn aborted(&self) -> bool {
        self.abort.signal().aborted()
    }

    /// Whether the turn ended or is being stopped.
    fn over(&self) -> bool {
        self.ended.get() || self.aborted()
    }

    fn call(&self, call_id: &str) -> Option<Rc<Outstanding>> {
        self.outstanding.borrow().get(call_id).cloned()
    }

    /// `outstanding.delete(call_id)`
    fn settled(&self, call_id: &str) {
        self.outstanding.borrow_mut().shift_remove(call_id);
    }
}

struct Live {
    thread_id: String,
    owner: String,
    hosted: RefCell<Option<HostedSession>>,
    opening: RefCell<Option<Promise<Result<HostedSession>>>>,
    /// Revoked with the session it was made for.
    binding: RefCell<Option<Rc<SessionBinding>>>,
    /// The key of the thread's current agent session, or of the next one to open: it names the session
    /// on `turn.started` and on every agent event, and changes whenever a session is closed.
    session_key: RefCell<String>,
    /// The agent's own id for the thread's last session, asked for again on the next open.
    resume_id: RefCell<Option<String>>,
    /// The model the thread's last session reported when it ended.
    model: RefCell<Option<String>>,
    /// The agent of the thread's last session.
    model_of: RefCell<Option<String>>,
    idle: RefCell<Option<Timeout>>,
    last_used: Cell<i64>,
    turn: RefCell<Option<Rc<RunningTurn>>>,
    /// A watch's turn is being started (#2676): its session is not idle, though no turn runs yet.
    waking: Cell<bool>,
    /// The slot a watch's turn took before it started, for the session that turn opens (#2676).
    reserved: RefCell<Option<ReservedSession>>,
    /// Serializes send, cancel and close on the thread.
    lock: Mutex<()>,
}

impl Live {
    fn turn(&self) -> Option<Rc<RunningTurn>> {
        self.turn.borrow().clone()
    }

    fn hosted(&self) -> Option<HostedSession> {
        self.hosted.borrow().clone()
    }
}

/// One hosted session's door to the gateway, and the session key it writes under.
struct SessionBinding {
    revoked: Cell<bool>,
    session_key: String,
}

/// Runs one thing after another per key, in the order they came.
#[derive(Default)]
struct Locks(RefCell<HashMap<String, Rc<Mutex<()>>>>);

impl Locks {
    async fn run<T>(&self, key: &str, work: impl Future<Output = T>) -> T {
        // A Tokio mutex is fair: it goes to whoever has waited longest.
        let lock = self.0.borrow_mut().entry(key.to_owned()).or_default().clone();
        let result = {
            let _turn = lock.lock().await;
            work.await
        };
        let mut locks = self.0.borrow_mut();
        // The map's and this one: nobody else waits, so nobody needs the entry.
        if Rc::strong_count(&lock) == 2 {
            locks.remove(key);
        }
        result
    }

    /// Once everything that is queued now has ended.
    async fn idle(&self) {
        let locks: Vec<_> = self.0.borrow().values().cloned().collect();
        for lock in locks {
            drop(lock.lock().await);
        }
    }
}

/// `setInterval`. Dropping it is `clearInterval`.
struct Interval(AbortHandle);

impl Interval {
    fn new(ms: u64, run: impl Fn() + 'static) -> Self {
        let period = std::time::Duration::from_millis(ms.max(1));
        let task = orrery_base::spawn(async move {
            let mut ticks = tokio::time::interval(period);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
            // The first tick is at once.
            ticks.tick().await;
            loop {
                ticks.tick().await;
                run();
            }
        });
        Interval(task.abort_handle())
    }
}

impl Drop for Interval {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The coordinator with an agent behind it: see the module's comment.
#[derive(Clone)]
pub struct CoordinatorService(Rc<Service>);

struct Service {
    options: CoordinatorServiceOptions,
    /// Settles once restart recovery has run; every method waits for it.
    ready: RefCell<Promise<()>>,
    hub: Rc<CoordinatorChangeHub>,
    threads: StubCoordinatorModel,
    /// In the order they were first used.
    live: RefCell<IndexMap<String, Rc<Live>>>,
    /// Serializes every action write of a thread: decisions, calls, expiry, close.
    action_locks: Locks,
    /// How many draft actions (create, open, discard) have been started per thread and workflow
    /// (#1891): a covered call whose count changed since it read its approval is refused at its effect.
    draft_epochs: RefCell<HashMap<String, u64>>,
    sweeper: RefCell<Option<Interval>>,
    closed: Cell<bool>,
    sweep_timer: RefCell<Option<Interval>>,
    /// The sweep in progress: sweeps never overlap.
    sweeping: RefCell<Option<Promise<CoordinatorRetentionSweep>>>,
    /// The threads with an active watch on each run (#1895), rebuilt from the journals at start.
    watched: RefCell<HashMap<String, IndexSet<String>>>,
    /// The last run-log event each active watch has looked at, beyond its journaled cursor.
    watch_seen: RefCell<HashMap<String, i64>>,
    /// Watch catch-ups waiting for their thread's action lock: one per thread and run is enough.
    watch_queued: RefCell<HashSet<(String, String)>>,
    /// The polls of watches on linked daemons (#1900), by watch id.
    linked_polls: RefCell<HashMap<String, Rc<LinkedPoll>>>,
    /// A thread's next wake-up, once its wake-up rate allows one.
    wake_timers: RefCell<HashMap<String, Timeout>>,
    /// The threads whose fires wait for a coordinator slot (#2676), the longest waiting first.
    slot_waiters: RefCell<IndexSet<String>>,
    watching: RefCell<Option<Subscription>>,
}

/// The service, from a timer or a feed that must not keep it alive.
struct WeakService(Weak<Service>);

impl WeakService {
    fn get(&self) -> Option<CoordinatorService> {
        self.0.upgrade().map(CoordinatorService)
    }
}

/// `text`, at most `max` UTF-16 units of it.
fn clip(text: &str, max: i64) -> String {
    string::slice(text, 0, Some(isize::try_from(max).unwrap_or(isize::MAX)))
}

/// A code as the journal holds it: absent when it is empty, and at most 64 units.
fn short_code(code: Option<&str>) -> Option<String> {
    code.filter(|code| !code.is_empty()).map(|code| clip(code, 64))
}

/// An event the daemon writes.
fn by_daemon(payload: impl Into<CoordinatorEventPayload>) -> CoordinatorEventInput {
    CoordinatorEventInput::new(CoordinatorOriginDaemon {}, payload)
}

/// An event a person's own call writes.
fn by_person(principal: &str, payload: impl Into<CoordinatorEventPayload>) -> CoordinatorEventInput {
    let principal = principal.to_owned();
    CoordinatorEventInput::new(CoordinatorOriginPerson { principal }, payload)
}

impl CoordinatorService {
    pub fn new(options: CoordinatorServiceOptions) -> Self {
        let hub = Rc::new(CoordinatorChangeHub::default());
        let threads =
            StubCoordinatorModel::new(options.journal.clone(), Some(options.clock.clone()), Some(hub.clone()));
        let service = CoordinatorService(Rc::new(Service {
            options,
            ready: RefCell::new(Promise::resolved(())),
            hub,
            threads,
            live: RefCell::default(),
            action_locks: Locks::default(),
            draft_epochs: RefCell::default(),
            sweeper: RefCell::default(),
            closed: Cell::new(false),
            sweep_timer: RefCell::default(),
            sweeping: RefCell::default(),
            watched: RefCell::default(),
            watch_seen: RefCell::default(),
            watch_queued: RefCell::default(),
            linked_polls: RefCell::default(),
            wake_timers: RefCell::default(),
            slot_waiters: RefCell::default(),
            watching: RefCell::default(),
        }));
        let me = service.clone();
        *service.0.ready.borrow_mut() = Promise::spawn(async move { me.recover().await });
        if service.0.options.retention {
            let me = service.clone();
            orrery_base::spawn(async move {
                me.ready().await;
                me.sweep_retention().await;
            });
            let me = service.weak();
            let sweep = move || {
                if let Some(me) = me.get() {
                    drop(me.sweep_retention());
                }
            };
            *service.0.sweep_timer.borrow_mut() = Some(Interval::new(service.0.options.retention_sweep_ms, sweep));
        }
        service
    }

    /// Settles once restart recovery has run.
    pub async fn ready(&self) {
        let ready = self.0.ready.borrow().clone();
        ready.await;
    }

    fn weak(&self) -> WeakService {
        WeakService(Rc::downgrade(&self.0))
    }

    fn options(&self) -> &CoordinatorServiceOptions {
        &self.0.options
    }

    fn journal(&self) -> &dyn CoordinatorJournal {
        &*self.0.options.journal
    }

    fn gateway(&self) -> &dyn CoordinatorTools {
        &*self.0.options.gateway
    }

    fn config(&self) -> Option<CoordinatorServiceConfig> {
        (self.0.options.config)()
    }

    fn now(&self) -> i64 {
        self.0.options.clock.now()
    }

    fn iso_now(&self) -> String {
        self.0.options.clock.iso_now()
    }

    /// The time `ms` from now, as the journal writes it.
    fn iso_in(&self, ms: i64) -> String {
        iso_from_ms(self.now() + ms)
    }

    fn new_id(&self, prefix: IdPrefix) -> String {
        new_id_at(prefix, u64::try_from(self.now()).unwrap_or_default())
    }

    fn closed(&self) -> bool {
        self.0.closed.get()
    }

    /// A warning that names `error`.
    fn warn(&self, message: &str, thread_id: &str, error: &OrreryError) {
        self.0
            .options
            .logger
            .warn(message, json!({ "threadId": thread_id, "error": error.to_js_string() }));
    }

    /// Every thread's id, or `None` once the logger was told why there is no list.
    async fn thread_ids(&self, unlisted: &str) -> Option<Vec<String>> {
        match self.journal().list().await {
            Ok(ids) => Some(ids),
            Err(error) => {
                let fields = json!({ "error": error.to_js_string() });
                self.0.options.logger.warn(unlisted, fields);
                None
            }
        }
    }

    /// The thread as its journal is now.
    async fn thread(&self, thread_id: &str) -> Result<Option<CoordinatorThread>> {
        Ok(self.journal().state(thread_id).await?.thread)
    }

    /// The thread as its journal is now, while it is open.
    async fn open_thread(&self, thread_id: &str) -> Result<Option<CoordinatorThread>> {
        let thread = self.thread(thread_id).await?;
        Ok(thread.filter(|thread| thread.status == CoordinatorThreadStatus::Open))
    }

    /// The caller's thread, or not found.
    async fn owned(&self, thread_id: &str, actor: &MutationActor) -> Result<CoordinatorThread> {
        // A journal that cannot be read as this thread (another thread's copy, a line that is not an
        // event) is, to the caller, not their thread.
        match self.thread(thread_id).await {
            Ok(Some(thread)) if thread.owner == actor.principal_id => Ok(thread),
            Ok(_) => Err(not_found(thread_id)),
            Err(error) if error.is(orrery_base::ErrorCode::CoordinatorInvalid) => Err(not_found(thread_id)),
            Err(error) => Err(error),
        }
    }

    fn publish(&self, owner: &str, change: CoordinatorChange) {
        self.0.hub.publish(change, owner);
    }

    /// Tells `owner` that their open thread moved to `event`.
    fn publish_event(&self, owner: &str, thread_id: &str, event: &CoordinatorEvent) {
        self.publish(
            owner,
            CoordinatorChange::Changed {
                thread_id: thread_id.to_owned(),
                seq: event.seq,
                status: CoordinatorThreadStatus::Open,
                at: event.at.clone(),
            },
        );
    }

    /// Journal `input` in `thread_id` and tell its owner.
    async fn append_to(&self, thread_id: &str, owner: &str, input: CoordinatorEventInput) -> Result<CoordinatorEvent> {
        let event = self.journal().append(thread_id, input).await?;
        self.publish_event(owner, thread_id, &event);
        Ok(event)
    }

    async fn append(&self, live: &Live, input: CoordinatorEventInput) -> Result<CoordinatorEvent> {
        self.append_to(&live.thread_id, &live.owner, input).await
    }

    /// Start the expiry sweep. The server calls it once the guarded method table is bound.
    pub fn start(&self) {
        if self.0.sweeper.borrow().is_some() || self.closed() {
            return;
        }
        let me = self.weak();
        let sweep = move || {
            if let Some(me) = me.get() {
                orrery_base::spawn(async move { me.sweep().await });
            }
        };
        *self.0.sweeper.borrow_mut() = Some(Interval::new(self.options().sweep_interval_ms, sweep));
        let me = self.clone();
        orrery_base::spawn(async move { me.sweep().await });
        let me = self.clone();
        orrery_base::spawn(async move { me.start_watches().await });
    }

    /// End every turn and close every session: the daemon is stopping.
    pub async fn shutdown(&self) {
        let me = self.clone();
        finish(async move {
            let service = &*me.0;
            service.closed.set(true);
            service.sweep_timer.take();
            let sweeping = service.sweeping.borrow().clone();
            if let Some(sweeping) = sweeping {
                sweeping.await;
            }
            service.sweeper.take();
            service.watching.take();
            service.linked_polls.take();
            service.wake_timers.take();
            me.ready().await;
            me.close_all(COORDINATOR_DAEMON_CLOSING, None).await;
            // A call in flight records how it came out before the daemon goes.
            service.action_locks.idle().await;
        })
        .await;
    }

    // ------------------------------------------------------------------------------- the methods

    async fn close_thread(
        &self,
        params: CoordinatorThreadsCloseParams,
        who: MutationActor,
    ) -> Result<CoordinatorThreadResult> {
        let thread_id = params.thread_id.clone();
        self.owned(&thread_id, &who).await?;
        let live = self.0.live.borrow().get(&thread_id).cloned();
        if let Some(live) = live {
            let _turn = live.lock.lock().await;
            // A thread closes only once its turn has ended (the journal refuses it otherwise).
            self.end_turn(&live, "thread-closed").await;
            self.close_session(&live).await;
        }
        self.0.live.borrow_mut().shift_remove(&thread_id);
        // After any decision or call of the thread in flight, so an approved call's outcome lands first.
        let close = self.0.threads.close(params, Some(&who));
        let closed = self.0.action_locks.run(&thread_id, close).await?;
        // Its watches ended with it (#1895): nothing wakes a closed thread.
        self.unwatch_thread(&thread_id);
        Ok(closed)
    }

    async fn send_message(&self, params: CoordinatorSendParams, who: MutationActor) -> Result<CoordinatorSendResult> {
        let CoordinatorSendParams { thread_id, text } = params.clone();
        let thread = self.owned(&thread_id, &who).await?;
        let live = self.live_for(&thread);
        let _turn = live.lock.lock().await;
        if live.turn().is_some() || self.owned(&thread_id, &who).await?.running_turn.is_some() {
            return Err(OrreryError::new(
                orrery_base::ErrorCode::CoordinatorInvalid,
                format!("a turn is already running in thread {thread_id}"),
            )
            .with_details(json!({ "threadId": thread_id, "reason": "turn-running" })));
        }
        let sent = self.0.threads.send(params, Some(&who)).await?;
        let Some(config) = self.agent_config() else {
            return Ok(sent);
        };
        let mut turn = RunningTurn::new(
            self.new_id(IdPrefix::CoordinatorTurn),
            CoordinatorTurnCause::Message,
            live.session_key.borrow().clone(),
            who,
        );
        let started = CoordinatorEventTurnStarted::new(turn.id.clone(), turn.cause, turn.session_id.clone());
        self.append(&live, by_daemon(started)).await?;
        // How the agent's waiting calls came out, told at the start of this turn.
        let notices = self.action_notices(&live, &mut turn.held_notices).await?;
        let turn_id = turn.id.clone();
        let text = match notices {
            Some(notices) => format!("{notices}\n\n{text}"),
            None => text,
        };
        self.start_turn(&live, turn, config, text);
        Ok(CoordinatorSendResult {
            turn_id: Some(turn_id),
            ..sent
        })
    }

    /// The config, when an agent can be opened with it.
    fn agent_config(&self) -> Option<CoordinatorServiceConfig> {
        let config = self.config().filter(|config| config.agent().is_some());
        config.filter(|_| self.options().host.is_some() && !self.closed())
    }

    async fn cancel_named_turn(
        &self,
        params: CoordinatorCancelTurnParams,
        who: MutationActor,
    ) -> Result<CoordinatorCancelTurnResult> {
        self.owned(&params.thread_id, &who).await?;
        let live = self.0.live.borrow().get(&params.thread_id).cloned();
        // Only the named turn, and only while it runs here; anything else answers as the journal does.
        let running = |live: &Rc<Live>| live.turn().is_some_and(|turn| turn.id == params.turn_id);
        let Some(live) = live.filter(running) else {
            return self.0.threads.cancel_turn(params, Some(&who)).await;
        };
        self.end_turn(&live, "cancelled").await;
        let CoordinatorCancelTurnParams { thread_id, turn_id } = params;
        let turn_status = self
            .owned(&thread_id, &who)
            .await?
            .turns
            .get(&turn_id)
            .map(|turn| turn.status);
        // The turn may have ended on its own first: then it was not cancelled.
        let cancelled = turn_status == Some(CoordinatorTurnStatus::Cancelled);
        Ok(CoordinatorCancelTurnResult {
            thread_id,
            turn_id,
            cancelled,
            reason: (!cancelled).then_some(CoordinatorCancelRefusal::Ended),
            turn_status,
            as_of: self.iso_now(),
        })
    }

    async fn stop_all(&self, who: MutationActor) -> Result<CoordinatorStopResult> {
        // Only the caller's own threads: another principal's sessions and turns are neither stopped nor
        // counted.
        let (sessions_closed, turns_cancelled) = self.close_all("stopped", Some(&who.principal_id)).await;
        let mandates_ended = self.end_mandates(&who).await?;
        self.end_watches(&who).await;
        Ok(CoordinatorStopResult {
            sessions_closed,
            turns_cancelled,
            mandates_ended,
            as_of: self.iso_now(),
        })
    }
}

#[async_trait(?Send)]
impl CoordinatorModel for CoordinatorService {
    async fn list(
        &self,
        params: CoordinatorThreadsListParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorThreadsListResult> {
        self.ready().await;
        let host = CoordinatorHostView {
            agent_id: self.config().and_then(|config| config.host.agent),
            model: None,
        };
        let listed = self.0.threads.list(params, actor).await?;
        Ok(CoordinatorThreadsListResult {
            host: Some(host),
            ..listed
        })
    }

    async fn get(
        &self,
        params: CoordinatorThreadsGetParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorThreadResult> {
        self.ready().await;
        Ok(self.with_host(self.0.threads.get(params, actor).await?))
    }

    async fn open(
        &self,
        params: CoordinatorThreadsOpenParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorThreadResult> {
        self.ready().await;
        Ok(self.with_host(self.0.threads.open(params, actor).await?))
    }

    async fn close(
        &self,
        params: CoordinatorThreadsCloseParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorThreadResult> {
        self.ready().await;
        let (me, who) = (self.clone(), required(actor)?.clone());
        finish(async move { me.close_thread(params, who).await }).await
    }

    async fn send(
        &self,
        params: CoordinatorSendParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorSendResult> {
        self.ready().await;
        let (me, who) = (self.clone(), required(actor)?.clone());
        finish(async move { me.send_message(params, who).await }).await
    }

    async fn cancel_turn(
        &self,
        params: CoordinatorCancelTurnParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorCancelTurnResult> {
        self.ready().await;
        let (me, who) = (self.clone(), required(actor)?.clone());
        finish(async move { me.cancel_named_turn(params, who).await }).await
    }

    async fn stop(&self, actor: Option<&MutationActor>) -> Result<CoordinatorStopResult> {
        self.ready().await;
        let (me, who) = (self.clone(), required(actor)?.clone());
        finish(async move { me.stop_all(who).await }).await
    }

    async fn tools_list(
        &self,
        params: CoordinatorToolsListParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorToolsListResult> {
        self.ready().await;
        let who = required(actor)?;
        self.owned(&params.thread_id, who).await?;
        Ok(CoordinatorToolsListResult {
            tools: self.gateway().list(who).await?,
            as_of: self.iso_now(),
        })
    }

    async fn tools_call(
        &self,
        params: CoordinatorToolsCallParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorToolsCallResult> {
        self.ready().await;
        self.owned(&params.thread_id, required(actor)?).await?;
        // No route serves the coordinator's tools over the wire (ADR 0014, "The host route"), so no
        // credential that could make this call exists.
        Err(OrreryError::new(
            orrery_base::ErrorCode::NotSupported,
            "coordinator.tools.call answers only a coordinator session's own tool credential, which this daemon does not issue; its session reaches the gateway in process",
        )
        .with_details(json!({ "threadId": params.thread_id, "reason": "session-credential-required" })))
    }

    fn daemons(&self) -> Option<&dyn CoordinatorDaemons> {
        Some(self)
    }

    async fn actions_list(
        &self,
        params: CoordinatorActionsListParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorActionsListResult> {
        self.ready().await;
        let who = required(actor)?;
        if let Some(thread_id) = &params.thread_id {
            self.owned(thread_id, who).await?;
            let (me, thread_id) = (self.clone(), thread_id.clone());
            finish(async move { me.expire_due(&thread_id).await }).await;
        }
        list_coordinator_actions(self.journal(), who, &params, self.iso_now()).await
    }

    async fn actions_decide(
        &self,
        params: CoordinatorActionsDecideParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorActionsDecideResult> {
        self.ready().await;
        let (me, who) = (self.clone(), required(actor)?.clone());
        finish(async move { me.decide(params, who).await }).await
    }

    async fn mandates_list(
        &self,
        params: CoordinatorMandatesListParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorMandatesListResult> {
        self.ready().await;
        let who = required(actor)?;
        if let Some(thread_id) = &params.thread_id {
            self.owned(thread_id, who).await?;
        }
        list_coordinator_mandates(self.journal(), who, &params, self.iso_now()).await
    }

    async fn mandates_revoke(
        &self,
        params: CoordinatorMandatesRevokeParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorMandatesRevokeResult> {
        self.ready().await;
        let (me, who) = (self.clone(), required(actor)?.clone());
        // Under the action lock: a call the mandate is deciding or making finishes first, and the next one
        // sees it ended.
        finish(async move {
            let now = || me.iso_now();
            let announce = |event: &CoordinatorEvent| me.publish_event(&who.principal_id, &params.thread_id, event);
            let revoke = revoke_coordinator_mandate(me.journal(), &who, &params, &now, &announce);
            me.0.action_locks.run(&params.thread_id, revoke).await
        })
        .await
    }

    /// `coordinator.watches.cancel` (2.91): the owner ends one of their thread's watches from the thread
    /// view. Under the action lock, so a fire being recorded or a wake reading its fires finishes first,
    /// and the next sees it ended: its fires that no turn was told of are dropped with it (fail closed).
    /// A person's call alone; the agent turns its own watch off through `watch_run`.
    async fn watches_cancel(
        &self,
        params: CoordinatorWatchesCancelParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorWatchesCancelResult> {
        self.ready().await;
        let (me, who) = (self.clone(), required(actor)?.clone());
        finish(async move { me.cancel_watch(params, who).await }).await
    }

    fn changes_for(&self, viewer: CoordinatorViewer) -> CoordinatorChangeSource {
        self.0.hub.source(viewer)
    }
}

#[async_trait(?Send)]
impl CoordinatorDaemons for CoordinatorService {
    /// The daemons the caller's coordinator can reach (#1898): this one as the caller, narrowed, sees it,
    /// and each linked daemon as this daemon's coordinator credential there reads it.
    async fn daemons_list(
        &self,
        _params: CoordinatorDaemonsListParams,
        actor: Option<&MutationActor>,
    ) -> Result<CoordinatorDaemonsListResult> {
        self.ready().await;
        self.gateway().daemons(required(actor)?).await
    }
}
