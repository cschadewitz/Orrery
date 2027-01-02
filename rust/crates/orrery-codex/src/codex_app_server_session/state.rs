//! What an open session keeps between calls: its connection, its turn, its subagents and the marks
//! they leave on the session.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use indexmap::{IndexMap, IndexSet};
use orrery_base::{
    AbortController, AbortSignal, Clock, ErrorCode, Listeners, Logger, OrreryError, Promise, Resolver, Result,
    Subscription, Timeout,
};
use orrery_contracts::acp::SessionUpdate;
use orrery_contracts::agents::{
    AgentProcessHandle, AgentReportInput, AgentSpec, JudgePermission, LiveControlScope, SessionConfigOption,
    SessionSecretPlan, SessionUpdateEvent, SshTransport, TurnDeliverable,
};
use orrery_guards::judged_lane::{JudgedAdvice, JudgedLane, ReloadPolicy};
use orrery_guards::permissions::PermissionEvalContext;
use serde_json::{Map, Value, json};
use tokio::sync::Notify;

use crate::codex_app_server_account::{CodexAccountIdentity, CodexRateLimits};
use crate::codex_app_server_asks::CodexMcpCall;
use crate::codex_app_server_client::{CodexAppServerClient, CodexRpcError};
use crate::codex_app_server_remote::CodexSshAccepted;

use super::options::{CodexRecoveryLimits, OpenCodexAppServerSessionOptions};

pub(super) type Cleanup = Box<dyn Fn() -> Promise<Result<()>>>;

/// One app-server process and Orrery's connection to it.
pub(super) struct Connection {
    pub proc: Rc<dyn AgentProcessHandle>,
    stop: Cleanup,
    /// Set once the handshake begins.
    pub client: OnceCell<CodexAppServerClient>,
    /// The account Codex reported at the handshake, or at its latest re-read.
    pub account: RefCell<Option<CodexAccountIdentity>>,
    /// Codex sent `account/updated` that Orrery has not re-read the account for yet.
    pub account_updated: Cell<bool>,
    /// Codex reported a thread on this connection connected to an environment other than `local`.
    pub foreign_environment: Cell<bool>,
    /// Codex reported Orrery's gate, the thread's only executor, disconnected (#1171).
    pub executor_lost: Cell<bool>,
    /// The verified Codex version whose image Orrery attested for this process (#1162).
    pub image_version: RefCell<Option<String>>,
    /// The agent's MCP servers as this process's threads are given them, secrets filled (#1163).
    pub mcp_servers: Option<Map<String, Value>>,
    /// MCP servers Orrery did not configure that Codex reported starting on this connection (#1163).
    pub foreign_mcp: RefCell<Vec<String>>,
    /// Codex's requests to a person still open here, by request id: Codex can withdraw one.
    pub open_forms: RefCell<HashMap<String, AbortController>>,
}

impl Connection {
    pub fn new(
        proc: Rc<dyn AgentProcessHandle>,
        stop: Cleanup,
        mcp_servers: Option<Map<String, Value>>,
    ) -> Rc<Connection> {
        Rc::new(Connection {
            proc,
            stop,
            client: OnceCell::new(),
            account: RefCell::default(),
            account_updated: Cell::default(),
            foreign_environment: Cell::default(),
            executor_lost: Cell::default(),
            image_version: RefCell::default(),
            mcp_servers,
            foreign_mcp: RefCell::default(),
            open_forms: RefCell::default(),
        })
    }

    /// The client, once the handshake began.
    pub fn client(&self) -> Result<&CodexAppServerClient> {
        self.client
            .get()
            .ok_or_else(|| OrreryError::plain("the app-server's connection is not open yet"))
    }

    /// Stop the process: it goes on whether or not the promise is waited on.
    pub fn cleanup(&self) -> Promise<Result<()>> {
        (self.stop)()
    }

    /// Send a request. It is written before this returns.
    pub fn request(
        &self,
        method: &str,
        params: impl Into<Option<Value>>,
    ) -> impl Future<Output = Result<Value>> + 'static {
        self.request_within(method, params, None)
    }

    pub fn request_within(
        &self,
        method: &str,
        params: impl Into<Option<Value>>,
        timeout_ms: impl Into<Option<u64>>,
    ) -> impl Future<Output = Result<Value>> + 'static {
        let sent = self
            .client()
            .map(|client| client.request_within(method, params, timeout_ms));
        async move { sent?.await }
    }

    pub fn request_and_forget(&self, method: &str, params: Value) {
        if let Some(client) = self.client.get() {
            client.request_and_forget(method, params);
        }
    }

    /// Why the connection ended, once it has.
    pub fn closed(&self) -> Option<OrreryError> {
        self.client.get().and_then(CodexAppServerClient::closed)
    }

    pub fn close(&self) {
        if let Some(client) = self.client.get() {
            client.close();
        }
    }

    pub fn close_because(&self, reason: &str) {
        if let Some(client) = self.client.get() {
            client.close_because(reason);
        }
    }

    pub fn close_on_protocol_error(&self, what: &str) {
        if let Some(client) = self.client.get() {
            client.close_on_protocol_error(what);
        }
    }

    pub fn image_version(&self) -> String {
        self.image_version.borrow().clone().unwrap_or_default()
    }
}

/// A subagent thread Codex started for this session's thread, or for one of them (#1183).
pub(super) struct CodexSubagent {
    pub thread_id: String,
    /// Codex's own name for it, shown to people.
    pub path: String,
    /// Its running turn, and the session thread's turn that turn is for.
    pub turn_id: RefCell<Option<String>>,
    pub root_turn_id: RefCell<Option<String>>,
    /// Aborted once that turn ends or is stopped.
    pub turn_live: RefCell<Option<AbortController>>,
}

impl CodexSubagent {
    pub fn new(thread_id: &str, path: &str) -> Rc<CodexSubagent> {
        Rc::new(CodexSubagent {
            thread_id: thread_id.to_owned(),
            path: path.to_owned(),
            turn_id: RefCell::default(),
            root_turn_id: RefCell::default(),
            turn_live: RefCell::default(),
        })
    }

    pub fn turn_id(&self) -> Option<String> {
        self.turn_id.borrow().clone()
    }

    /// Whether its running turn is for `root`, the session thread's turn.
    pub fn works_for(&self, root: &str) -> bool {
        self.turn_id.borrow().is_some() && self.root_turn_id.borrow().as_deref() == Some(root)
    }

    pub fn abort_turn(&self) {
        let live = self.turn_live.borrow().clone();
        if let Some(live) = live {
            live.abort_default();
        }
    }

    /// Its turn is over: nothing it asks for is answered from now on.
    pub fn turn_over(&self) {
        self.abort_turn();
        self.turn_live.take();
        self.turn_id.take();
        self.root_turn_id.take();
    }
}

/// How a subagent's turn itself is fenced among the commands of cancelled turns.
pub(super) fn subagent_turn_key(turn_id: &str) -> String {
    format!("{turn_id}\0(subagent turn)")
}

/// The item a turn-and-item key names.
pub(super) fn item_of(key: &str) -> &str {
    key.split('\0').nth(1).unwrap_or_default()
}

/// At most this many subagent threads are followed in a session; any beyond are not (their asks are
/// declined).
pub const CODEX_SUBAGENT_LIMIT: usize = 64;

/// What a turn's step says of its protected values (#363).
#[derive(Clone, Debug)]
pub(super) struct Protection {
    pub sensitive: bool,
    pub values: Vec<String>,
}

/// An MCP tool call Codex started. `Rc`, so an ask can tell that very call from a later one under
/// the same id.
pub(super) struct RunningMcpCall {
    pub call: CodexMcpCall,
    pub asked: Cell<bool>,
}

/// A turn as Codex reported its end, and whether its time limit had already passed by then.
#[derive(Clone)]
pub(super) struct FinishedTurn {
    pub turn: Value,
    pub timed_out: bool,
}

/// The turn running on the session's thread.
pub(super) struct ActiveTurn {
    /// Codex's turn id, once `turn/start` answers.
    pub turn_id: RefCell<Option<String>>,
    /// Turns Codex finished while `turn/start` had not answered yet; dropped with the turn.
    pub finished_early: RefCell<HashMap<String, FinishedTurn>>,
    /// Agent message items that streamed deltas, so their completion does not repeat the text.
    pub streamed: RefCell<HashSet<String>>,
    /// The text of the turn's last completed agent message that is not commentary (#1172).
    pub final_answer: RefCell<Option<String>>,
    /// Final answers that came before turn/start answered with the turn's id, by the turn each
    /// names: only the one for this turn's id counts, once it is known (#1172).
    pub early_answers: RefCell<HashMap<String, String>>,
    /// A review turn (#1176): Codex's own code review, read-only, whose asks are all declined.
    pub review: bool,
    /// The review's findings as Codex wrote them up (its exitedReviewMode item), by the turn each
    /// names.
    pub reviews: RefCell<HashMap<String, String>>,
    pub cancel_reason: RefCell<Option<String>>,
    /// The cancel was for the turn's own time limit.
    pub timed_out: Cell<bool>,
    /// Aborted when the turn is cancelled or ends: an ask still open then is no longer answered by
    /// anyone.
    pub asks: AbortController,
    /// Settles once turn/start answered with the turn's id, or the turn ended without one.
    pub turn_id_known: Promise<()>,
    know_turn_id: Resolver<()>,
    /// The file change items Codex started in this turn, by turn and item id: what its file change
    /// asks are about.
    pub file_changes: RefCell<HashMap<String, Vec<Value>>>,
    /// The MCP tool calls Codex started in this turn and has not finished, by turn and item id
    /// (#1163).
    pub mcp_calls: RefCell<IndexMap<String, Rc<RunningMcpCall>>>,
    /// The step's deliverables for this turn (`PromptOptions::turn`), for `report_deliverable`
    /// (#1173).
    pub deliverables: Vec<TurnDeliverable>,
    /// What the turn's step says of its protected values (#363), for what the judge may be shown
    /// (#1187): absent when the prompt came without a step's context, and then nothing of the turn
    /// is disclosed to a judge.
    pub protection: Option<Protection>,
    /// The command items in flight when this turn's cancel was asked for, or started after it, by
    /// turn and item id (#1299): the work the cancel has to be shown to have ended.
    pub cancel_owned: RefCell<IndexSet<String>>,
    /// How Codex reported each owned command ended (its item's final status).
    pub cancel_ended: RefCell<HashMap<String, String>>,
    /// Waiting on an account re-read, before any turn/start: a cancel ends the wait, nothing else.
    pub waking: RefCell<Option<Resolver<()>>>,
    pub grace: RefCell<Option<Timeout>>,
    /// The turn already failed (the cancel grace ran out, or the connection ended).
    pub failed: Cell<bool>,
    /// Codex's finished turn, or why there is none.
    pub ended: Promise<Result<FinishedTurn>>,
    end: Resolver<Result<FinishedTurn>>,
}

impl ActiveTurn {
    pub fn new(review: bool, deliverables: Vec<TurnDeliverable>, protection: Option<Protection>) -> Rc<ActiveTurn> {
        let (turn_id_known, know_turn_id) = Promise::with_resolver();
        let (ended, end) = Promise::with_resolver();
        Rc::new(ActiveTurn {
            turn_id: RefCell::default(),
            finished_early: RefCell::default(),
            streamed: RefCell::default(),
            final_answer: RefCell::default(),
            early_answers: RefCell::default(),
            review,
            reviews: RefCell::default(),
            cancel_reason: RefCell::default(),
            timed_out: Cell::default(),
            asks: AbortController::new(),
            turn_id_known,
            know_turn_id,
            file_changes: RefCell::default(),
            mcp_calls: RefCell::default(),
            deliverables,
            protection,
            cancel_owned: RefCell::default(),
            cancel_ended: RefCell::default(),
            waking: RefCell::default(),
            grace: RefCell::default(),
            failed: Cell::default(),
            ended,
            end,
        })
    }

    pub fn turn_id(&self) -> Option<String> {
        self.turn_id.borrow().clone()
    }

    pub fn is_turn(&self, id: &str) -> bool {
        self.turn_id.borrow().as_deref() == Some(id)
    }

    /// The turn's id, waited for while `turn/start` has not answered: an ask can come before it.
    pub async fn known_turn_id(&self) -> Option<String> {
        if self.turn_id.borrow().is_none() {
            self.turn_id_known.clone().await;
        }
        self.turn_id()
    }

    pub fn know_turn_id(&self) {
        self.know_turn_id.resolve(());
    }

    pub fn cancelled(&self) -> bool {
        self.cancel_reason.borrow().is_some()
    }

    pub fn done(&self, turn: FinishedTurn) {
        self.end.resolve(Ok(turn));
    }

    pub fn fail(&self, error: OrreryError) {
        self.failed.set(true);
        self.end.resolve(Err(error));
    }
}

/// Codex's usage limits for one bucket, with the sequence number of their last update, so a stale
/// read never overwrites a newer one.
pub(super) struct LimitBucket {
    pub limits: CodexRateLimits,
    pub seq: u64,
}

/// Each snapshot as Codex sent it, unmerged, with its sequence number.
pub(super) struct LimitReport {
    pub seq: u64,
    pub snapshot: Value,
}

/// A person's words that wait for the next prompt (#1174).
pub(super) struct HeldWords {
    pub text: String,
    /// Guidance a step sent as a live control is the step's own, and is dropped unsent when the step
    /// lets go of the session (`checkpoint().restore()`).
    pub scope: Option<LiveControlScope>,
}

/// The judge's lanes, each only when given its own judge alongside the read judge.
#[derive(Default)]
pub(super) struct Lanes {
    /// Command advice from a plain-language rule's judge, as on the ACP route (#702): it answers
    /// nothing.
    pub command: Option<Rc<dyn JudgedLane>>,
    /// The network judge (#1184): only on this machine.
    pub network: Option<JudgePermission>,
    /// The advice kinds (#1187): a recommendation on an MCP server's form or a delegated task, never
    /// an answer.
    pub elicitation: Option<JudgedAdvice>,
    pub prompt: Option<JudgedAdvice>,
    /// The judged read lane (#1186): only with Orrery's read admitted, and on this machine, whose
    /// file system the targets are verified on.
    pub read: Option<Rc<dyn JudgedLane>>,
}

/// What a session was opened with, and what the open worked out from it. None of it changes.
pub(super) struct Setup {
    pub opts: OpenCodexAppServerSessionOptions,
    pub id: String,
    /// The SSH host `codex app-server` runs on (#1166), checked and bound by the host before Orrery
    /// speaks to it (`codex_ssh_launch`).
    pub remote: Option<Rc<dyn SshTransport>>,
    /// Whether the handshake asks for Codex's experimental API: the one session-level switch for
    /// every feature that needs it. Orrery's own tools do (#1173): thread/start refuses dynamic
    /// tools without it in 0.180.0. So does the exec gate (#1171): environment/add,
    /// environment/status and thread/start `environments` are experimental. A session that asks for it
    /// for either also lists and stops its background terminals (#1652); that alone does not ask for it.
    pub experimental_api: bool,
    pub image_target: String,
    pub secret_plan: SessionSecretPlan,
    pub mcp_names: Vec<String>,
    /// Every secret value the session's app-servers were given, for redaction.
    pub values: Rc<RefCell<Vec<String>>>,
    pub spec: AgentSpec,
    /// The `PATH` Codex is started with (#1286), fixed once here: the one Orrery checks before each
    /// start, and the one each start is given explicitly (or withheld, when there is none), so a
    /// restart never inherits another. A secret cannot set it (refused at the open).
    pub child_path: Option<String>,
    /// The `$TMPDIR` Codex sees, which a workspace-write sandbox lets it write unless excluded.
    pub tmpdir: Option<String>,
    /// Everything logged passes the session's secret values through redaction first: a stderr tail
    /// or a provider message can carry them.
    pub logger: Rc<dyn Logger>,
    pub clock: Rc<dyn Clock>,
    pub limits: CodexRecoveryLimits,
    pub cancel_grace_ms: u64,
    /// Orrery's policy for this agent, read again for every ask, sidecars included.
    pub policy_for_ask: ReloadPolicy,
    /// Rules Orrery writes are workspace-relative; Orrery's own files go ahead of every rule (C4-01).
    pub eval_scope: PermissionEvalContext,
    pub lanes: Lanes,
}

pub(super) struct Session {
    pub setup: Setup,
    pub thread_id: RefCell<String>,
    pub active: RefCell<Option<Rc<ActiveTurn>>>,
    /// Command items Codex started and has not reported finished, by turn and item id (#1299).
    pub open_commands: RefCell<IndexSet<String>>,
    /// Commands from a cancelled turn whose end Codex has not reported (#1299). While any remains,
    /// old work may still run, so no new prompt (and so no restart and resume) is taken.
    pub unsettled: RefCell<IndexSet<String>>,
    /// Told whenever Codex reports a command started or finished.
    pub command_news: Notify,
    /// Turns Orrery cancelled: a command Codex reports starting in one of them is never left
    /// untracked.
    pub cancelled_turns: RefCell<HashSet<String>>,
    /// The subagent threads Codex started for this session's thread, or for one of them (#1183), by
    /// thread id. Only their notifications and asks are taken from another thread than the session's.
    pub subagents: RefCell<IndexMap<String, Rc<CodexSubagent>>>,
    /// What Codex last said the thread has used, until a turn's end has put it in the log (#345).
    pub token_usage: RefCell<Option<Value>>,
    /// Each subagent turn Orrery saw start, and the session thread's turn it was for.
    pub subagent_turns: RefCell<HashMap<String, Option<String>>>,
    /// Set once Codex reported a command it was asked to stop as completed (#1299): the person
    /// expected it to stop and may need to reconcile what it changed, so the session takes no
    /// further prompt, whether or not the command has since ended.
    pub cancel_not_carried_out: Cell<bool>,
    /// The thread's sandbox as Orrery checked it, which a command step runs in (#1180).
    pub checked_sandbox: RefCell<Option<Value>>,
    /// Whether a command step is running: at most one, and never beside a turn (#1180).
    pub running_command: Cell<bool>,
    /// Whether Codex may have run a command in this session, whose sandbox can leave directories
    /// behind (#1068). Set by a turn or a command step, not by a command Codex reports: Codex can
    /// report one only after it runs, and a cancel and close can come first.
    pub may_have_run: Cell<bool>,
    /// A person's reasons for declining that are known not to have reached the turn they were about
    /// (#1174): it ended first, or Codex answered the steer with an error. Each goes to the model
    /// ahead of the next prompt, and stays here until a `turn/start` carrying it is accepted.
    pub undelivered: RefCell<Vec<Rc<HeldWords>>>,
    /// The session thread's turns, oldest first, as far as this session knows them (#1175): a
    /// resumed or forked thread's history, then each turn Codex took. A fork or a rewind names one.
    pub turn_ids: RefCell<Vec<String>>,
    /// Set while a rewind is under way: no prompt starts meanwhile (#1175).
    pub rewinding: Cell<bool>,
    /// Set once the session cannot take another prompt: Codex may still be running a turn.
    pub broken: RefCell<Option<OrreryError>>,

    /// The account the session started on, which every later answer is compared to.
    pub session_account: RefCell<Option<CodexAccountIdentity>>,
    /// Set while Codex reports the user signed out or on another account, or while Orrery could not
    /// confirm the account after Codex reported a change: new turns are refused.
    pub account_problem: RefCell<Option<OrreryError>>,
    /// The account re-read in progress after `account/updated`; new turns wait for it.
    pub account_check: RefCell<Option<Promise<()>>>,
    /// Bumped per account re-read, so only the latest answer counts.
    pub account_reads: Cell<u64>,
    /// Bumped when the account is read again or a new process is installed: a usage-limit read
    /// begun before it describes another account or process, and is dropped.
    pub account_gen: Cell<u64>,
    /// Codex's usage limits per bucket (`limitId`), for the live connection and account only.
    pub limit_buckets: RefCell<IndexMap<String, LimitBucket>>,
    pub limit_seq: Cell<u64>,
    /// The evidence a failed turn is read against, so a window known only from before the turn never
    /// names its failure.
    pub limit_reports: RefCell<Vec<LimitReport>>,

    /// The live app-server; `None` after it exited, until the next prompt restarts it.
    pub conn: RefCell<Option<Rc<Connection>>>,
    /// The connection that exited last, whose process the restart waits on.
    pub lost: RefCell<Option<Rc<Connection>>>,
    /// Every app-server this session started; `terminated` waits on all of their exits.
    pub owned: RefCell<Vec<Rc<Connection>>>,
    /// The replacement being started, until it is installed or given up.
    pub starting: RefCell<Option<Rc<Connection>>>,
    /// The restart in progress, which close waits out.
    pub restarting: RefCell<Option<Promise<Result<()>>>>,
    /// Ends a restart's backoff early, when the prompt is cancelled or the session stops.
    pub wake_restart: RefCell<Option<Resolver<()>>>,
    /// When each exit or failed restart happened, for the crash-loop budget.
    pub crashes: RefCell<VecDeque<i64>>,
    /// On an SSH host: what the host reported at the latest start, read before any thread on it.
    pub remote_start: RefCell<Option<CodexSshAccepted>>,
    pub closing: Cell<bool>,
    /// Whether the open finished: from then on an exit is recovered rather than the open's failure.
    pub open: Cell<bool>,
    pub terminating: RefCell<Option<Promise<Result<()>>>>,
    /// Watches for the caller's word that its gate or the gate's executor is gone (#1171).
    pub watching_executor: RefCell<Option<orrery_base::AbortListener>>,
    pub closed: Promise<()>,
    pub say_closed: Resolver<()>,
    pub terminated: Promise<Result<()>>,
    pub say_terminated: Resolver<Result<()>>,

    pub listeners: Listeners<SessionUpdateEvent>,
    /// The listener the session was opened with, for as long as the session lives.
    _first_listener: Option<Subscription>,
    /// Who takes the hook runs and file diffs Codex reports (#1182): diagnostics, never a decision.
    pub report_listeners: Listeners<AgentReportInput>,
    /// Whether this session declared the peer tools on the thread it started (#376). A resumed or
    /// forked thread keeps whatever dynamic tools its first session declared, and Codex does not say
    /// which: Orrery does not assume them. Its peer tools are not served
    /// (`served_local_mcp_servers` is empty) and a call to one is refused, so the participant is
    /// checkpoint-only, and a node that needs the tools is refused at session open.
    pub peer_tools_declared: Cell<bool>,
    /// Whether this session declared the memory tools (#1815) on the thread it started.
    pub memory_tools_declared: Cell<bool>,

    pub config_options: RefCell<Vec<SessionConfigOption>>,
    pub model: RefCell<Option<String>>,
    pub effort: RefCell<Option<String>>,
}

impl Session {
    pub fn new(setup: Setup) -> Rc<Session> {
        let (closed, say_closed) = Promise::with_resolver();
        let (terminated, say_terminated) = Promise::with_resolver();
        let listeners = Listeners::new();
        let told = setup.opts.on_update.clone();
        let first_listener = told.map(|told| listeners.subscribe(move |event| told(event)));
        Rc::new(Session {
            setup,
            thread_id: RefCell::default(),
            active: RefCell::default(),
            open_commands: RefCell::default(),
            unsettled: RefCell::default(),
            command_news: Notify::new(),
            cancelled_turns: RefCell::default(),
            subagents: RefCell::default(),
            token_usage: RefCell::default(),
            subagent_turns: RefCell::default(),
            cancel_not_carried_out: Cell::default(),
            checked_sandbox: RefCell::default(),
            running_command: Cell::default(),
            may_have_run: Cell::default(),
            undelivered: RefCell::default(),
            turn_ids: RefCell::default(),
            rewinding: Cell::default(),
            broken: RefCell::default(),
            session_account: RefCell::default(),
            account_problem: RefCell::default(),
            account_check: RefCell::default(),
            account_reads: Cell::default(),
            account_gen: Cell::default(),
            limit_buckets: RefCell::default(),
            limit_seq: Cell::default(),
            limit_reports: RefCell::default(),
            conn: RefCell::default(),
            lost: RefCell::default(),
            owned: RefCell::default(),
            starting: RefCell::default(),
            restarting: RefCell::default(),
            wake_restart: RefCell::default(),
            crashes: RefCell::default(),
            remote_start: RefCell::default(),
            closing: Cell::default(),
            open: Cell::default(),
            terminating: RefCell::default(),
            watching_executor: RefCell::default(),
            closed,
            say_closed,
            terminated,
            say_terminated,
            listeners,
            _first_listener: first_listener,
            report_listeners: Listeners::new(),
            peer_tools_declared: Cell::default(),
            memory_tools_declared: Cell::default(),
            config_options: RefCell::default(),
            model: RefCell::default(),
            effort: RefCell::default(),
        })
    }

    pub fn opts(&self) -> &OpenCodexAppServerSessionOptions {
        &self.setup.opts
    }

    pub fn agent_id(&self) -> &str {
        &self.setup.opts.agent.id
    }

    pub fn logger(&self) -> &dyn Logger {
        &*self.setup.logger
    }

    pub fn now(&self) -> i64 {
        self.setup.clock.now()
    }

    pub fn thread_id(&self) -> String {
        self.thread_id.borrow().clone()
    }

    /// The secret values to redact now.
    pub fn values(&self) -> Vec<String> {
        self.setup.values.borrow().clone()
    }

    pub fn conn(&self) -> Option<Rc<Connection>> {
        self.conn.borrow().clone()
    }

    pub fn is_live(&self, c: &Rc<Connection>) -> bool {
        self.conn.borrow().as_ref().is_some_and(|live| Rc::ptr_eq(live, c))
    }

    pub fn active(&self) -> Option<Rc<ActiveTurn>> {
        self.active.borrow().clone()
    }

    pub fn is_active(&self, turn: &Rc<ActiveTurn>) -> bool {
        self.active.borrow().as_ref().is_some_and(|live| Rc::ptr_eq(live, turn))
    }

    /// The session's failure.
    pub fn broken(&self) -> Option<OrreryError> {
        self.broken.borrow().clone()
    }

    pub fn is_broken(&self) -> bool {
        self.broken.borrow().is_some()
    }

    /// Whether `turn` still runs on `c`, and what it asks for may be answered.
    pub fn turn_is_live(&self, c: &Rc<Connection>, turn: &Rc<ActiveTurn>) -> bool {
        self.is_live(c)
            && self.is_active(turn)
            && !turn.cancelled()
            && !turn.asks.signal().aborted()
            && !self.closing.get()
            && !self.is_broken()
    }

    /// The turn an ask that came on `c` could be about.
    pub fn live_turn(&self, c: &Rc<Connection>) -> Option<Rc<ActiveTurn>> {
        self.active().filter(|turn| self.turn_is_live(c, turn))
    }

    pub fn subagent(&self, thread_id: &str) -> Option<Rc<CodexSubagent>> {
        self.subagents.borrow().get(thread_id).cloned()
    }

    /// The subagents whose running turn is for `root`, the session thread's turn.
    pub fn subagents_of(&self, root: &str) -> Vec<Rc<CodexSubagent>> {
        let subagents = self.subagents.borrow();
        subagents.values().filter(|sub| sub.works_for(root)).cloned().collect()
    }

    pub fn turn_was_cancelled(&self, turn_id: &str) -> bool {
        self.cancelled_turns.borrow().contains(turn_id)
    }

    /// Stop a subagent's running turn: Codex is asked to interrupt it, and a command it starts from
    /// then on is not Orrery's to let run.
    pub fn stop_subagent_turn(&self, c: Option<&Rc<Connection>>, sub: &CodexSubagent) {
        let Some(turn_id) = sub.turn_id() else { return };
        if !self.cancelled_turns.borrow_mut().insert(turn_id.clone()) {
            return;
        }
        sub.abort_turn();
        // Until Codex reports this turn ended it may start more work: no prompt is taken meanwhile.
        self.unsettled.borrow_mut().insert(subagent_turn_key(&turn_id));
        if let Some(c) = c {
            c.request_and_forget(
                "turn/interrupt",
                json!({ "threadId": sub.thread_id, "turnId": turn_id }),
            );
        }
    }

    pub fn emit(&self, update: SessionUpdate) {
        let event = SessionUpdateEvent::new(self.thread_id(), update, self.now());
        self.listeners.emit(&event);
    }

    pub fn report(&self, report: &AgentReportInput) {
        self.report_listeners.emit(report);
    }

    /// An `OrreryError` about this agent: `agent <id>: <why>`, with the agent's id and `details`.
    pub fn refusal(&self, code: ErrorCode, why: &str, details: Value) -> OrreryError {
        self.opts().refused(code, why, details)
    }
}

/// The code of a failure, for a log line that must not repeat what the provider said.
pub(super) fn failure_code(error: &OrreryError) -> Value {
    if let Some(refused) = CodexRpcError::of(error) {
        return refused.code.into();
    }
    if error.is_orrery() {
        return error.code().as_str().into();
    }
    "unknown".into()
}

/// `String(signal.reason ?? "cancelled")`.
pub(super) fn reason_of(signal: Option<&AbortSignal>) -> String {
    signal
        .and_then(AbortSignal::reason)
        .map_or_else(|| "cancelled".to_owned(), |reason| reason.to_js_string())
}
