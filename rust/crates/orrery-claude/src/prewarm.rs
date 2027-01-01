//! Prewarmed Claude Code processes for the Claude Agent SDK route (#1143).
//!
//! Opening a session pays Claude Code's process start, module load, config, sign-in check and tool
//! registration before the first message. The SDK's `prewarm()` does all of that ahead of time in a
//! parked **spare** (about 230 to 260 MB, otherwise idle), and `claim()` later binds it to a session with
//! the per-session half of the options (working directory, extra directories, permission mode). An agent
//! opts in with `claudeCode.prewarm: N` (off when left out): Orrery then keeps up to N spares for it,
//! started after the agent's first session opens and topped up after each one.
//!
//! What a spare may serve, and why it is safe:
//!
//! - **Only an identical setup.** Everything fixed at prewarm (the agent, the executable and its version,
//!   the environment, settings sources and sandbox, Orrery's settings layer, which dialogs and hooks are
//!   registered) is a spare's key ([`claude_sdk_spare_key`]), and a session only claims a spare with its
//!   own key. A key that changes for an agent discards that agent's spares.
//! - **Only sessions whose setup does not depend on the folder or the session.** A spare is never used for
//!   a resumed session, on an SSH host, for a typed step result (#1137, Claude Code's `outputFormat` is
//!   start-only) or with file checkpoints (#1139, also start-only, and observed per session), with MCP
//!   servers (relayed per session), with delivered secrets, or with the `project` or `local` settings
//!   sources (the workspace's own settings); those open cold, as before ([`SpareNeeds::ineligible`]).
//! - **Orrery's decisions are in force before any work.** Hooks and `canUseTool` are registered at
//!   prewarm, so the spare registers stand-ins that deny every tool call and answer nothing until a session
//!   binds its own permission bridge, which it does only after it has attested the spare's process (#1124)
//!   and immediately before the claim. Nothing is sent to a spare before the claim, and the first message
//!   only with the session's first prompt.
//! - **A claim that does not go through falls back.** A refused or broken claim, or a spare that died,
//!   means no prompt ran: the session closes what it took and opens cold.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::{
    AbortController, AbortSignal, LocalBoxFuture, Logger, OrreryError, Promise, Result, Timeout, json, silent_logger,
    spawn,
};
use orrery_core::canonical_json::canonical_json_unbounded;
use orrery_guards::claude_code_options::ClaudeSdkSettingOptions;
use orrery_js::json::to_value;
use orrery_model::AgentSpecClaudeCodeSettingSources;
use orrery_sys::crypto::sha256_hex;
use orrery_sys::process;
use serde_json::{Map, Value};

use crate::adapter::{
    CanUseTool, ClaudeAdapterProgram, HookCallback, HookMatcher, Hooks, OnUserDialog, SdkError, SdkOptions,
    SpareProcess, prewarm,
};
use crate::audit_hooks::CLAUDE_SDK_AUDIT_EVENTS;
use crate::launch::Env;
use crate::launches::{ClaudeLaunch, kill_claude_launch};
use crate::process::{OwnedClaudeProcess, OwnedClaudeProcessOptions};
use crate::refusal_fallback::CLAUDE_REFUSAL_FALLBACK_DIALOG;

/// The most spares one agent may keep (`claudeCode.prewarm`).
pub const CLAUDE_SDK_PREWARM_MAX: usize = 4;
/// Spares of an agent with no session opened this long are closed until its next session.
pub const CLAUDE_SDK_SPARE_IDLE_MS: u64 = 10 * 60_000;
/// Failed prewarms or refused claims in a row after which an agent's sessions just start cold.
pub const CLAUDE_SDK_SPARE_FAILURES: u32 = 3;
/// How long a spare has to initialize.
pub const CLAUDE_SDK_PREWARM_TIMEOUT_MS: u64 = 60_000;

/// Everything fixed when a Claude Code process starts, and so everything a spare and its session must
/// agree on.
#[derive(Clone, Debug, PartialEq)]
pub struct ClaudeSdkHostLevel {
    pub agent_id: String,
    pub host_id: String,
    pub executable: String,
    /// The Claude Code version the preflight read, which attestation pins against.
    pub claude_code_version: Option<String>,
    pub env: Env,
    pub setting_options: ClaudeSdkSettingOptions,
    /// Orrery's `--settings` layer.
    pub settings: Map<String, Value>,
    /// Whether Claude Code's refusal fallback dialog is declared (#1135).
    pub dialogs: bool,
    /// Whether the observe-only audit hooks are registered (#1145).
    pub audit: bool,
}

/// What a session decides with: bound to a spare at the claim, or given to a cold start.
#[derive(Clone)]
pub struct ClaudeSdkSessionCallbacks {
    pub pre_tool_use: HookCallback,
    pub can_use_tool: CanUseTool,
    /// The observe-only audit hooks (`claude_sdk_audit_hooks`), one matcher per event, no `matcher`.
    pub audit_hooks: Hooks,
    pub user_dialog: Option<OnUserDialog>,
    /// The file edit observers of a session with file checkpoints (#1139, `FileEditObserver`): per
    /// session, so only ever given to a cold start.
    pub edit_hooks: Option<Hooks>,
}

/// The `query()` / `prewarm()` options fixed at start: one builder for both, so a spare and a cold start
/// cannot drift apart. The session adds its folder, its id and its MCP servers.
pub fn claude_sdk_host_options(
    h: &ClaudeSdkHostLevel,
    callbacks: ClaudeSdkSessionCallbacks,
    abort: AbortSignal,
    process: Rc<OwnedClaudeProcess>,
) -> SdkOptions {
    let mut plain = Map::new();
    let mut set = |name: &str, value: Value| plain.insert(name.to_owned(), value);
    set("pathToClaudeCodeExecutable", json!(h.executable));
    set("env", to_value(&h.env));
    set("permissionMode", json!("default"));
    set("settingSources", to_value(&h.setting_options.setting_sources));
    if let Some(sandbox) = &h.setting_options.sandbox {
        set("sandbox", sandbox.clone());
    }
    // The `--settings` layer outranks the user's, project and local settings files and the agent's
    // environment, so what Orrery sets there holds whatever they say.
    set("settings", h.settings.clone().into());
    // That layer goes to Claude Code as one `--settings` flag, as the SDK has always sent it. Pinned, not
    // left to the SDK's default: a later SDK defaults to sending it over stdin (`initialize`), which
    // changes how a session starts and ends and needs its own review.
    set("settingsDelivery", json!("argv"));
    // Kept, so that a later session can continue it (#1121), as Claude Code does over ACP.
    set("persistSession", json!(true));
    // Only Orrery's relayed servers (added by the session); `strictMcpConfig` keeps every other MCP config
    // out.
    set("strictMcpConfig", json!(true));
    set("systemPrompt", json!({ "type": "preset", "preset": "claude_code" }));
    let user_dialog = callbacks.user_dialog.filter(|_| h.dialogs);
    SdkOptions {
        plain,
        // Only `PreToolUse` decides; the audit hooks observe and answer nothing (#1145). The edit
        // observers (#1139) run beside it, and decide nothing either.
        hooks: claude_sdk_hooks(
            if h.audit { callbacks.audit_hooks } else { Hooks::new() },
            callbacks.pre_tool_use,
            callbacks.edit_hooks,
        ),
        can_use_tool: callbacks.can_use_tool,
        // Claude Code's offer to retry a refused turn on another model goes to a person (#1135).
        dialogs: user_dialog.map(|answer| (vec![CLAUDE_REFUSAL_FALLBACK_DIALOG.to_owned()], answer)),
        mcp_servers: IndexMap::new(),
        abort,
        process,
    }
}

fn claude_sdk_hooks(mut hooks: Hooks, pre_tool_use: HookCallback, edits: Option<Hooks>) -> Hooks {
    hooks.insert(
        "PreToolUse",
        vec![HookMatcher {
            blocks_on_failure: true,
            ..HookMatcher::observing(pre_tool_use)
        }],
    );
    for (event, matchers) in edits.unwrap_or_default() {
        hooks.entry(event).or_default().extend(matchers);
    }
    hooks
}

/// A spare's key: a digest of everything fixed at prewarm (values never kept, only the digest).
pub fn claude_sdk_spare_key(h: &ClaudeSdkHostLevel) -> String {
    let everything = json!({
        "agentId": h.agent_id,
        "hostId": h.host_id,
        "executable": h.executable,
        "claudeCodeVersion": h.claude_code_version,
        "env": h.env,
        "settingSources": to_value(&h.setting_options.setting_sources),
        "sandbox": h.setting_options.sandbox,
        "settings": h.settings,
        "dialogs": h.dialogs,
        "audit": h.audit,
    });
    sha256_hex(canonical_json_unbounded(&everything))
}

/// What a session asks of Claude Code that a spare may not have.
#[derive(Clone, Copy, Debug, Default)]
pub struct SpareNeeds<'a> {
    pub resume: bool,
    pub remote: bool,
    /// A typed step result (#1137): its `outputFormat` is fixed when Claude Code starts.
    pub typed_result: bool,
    /// File checkpoints (#1139): a start-time option, with edit observers kept per session.
    pub file_checkpoints: bool,
    /// Turn or budget caps (#1138): start-only options, and a step's own caps differ per step.
    pub caps: bool,
    /// Orrery's own tools (#1142): Claude Code's `Read` is taken away and its server added at start.
    pub orrery_tools: bool,
    /// Orrery roles as subagents (#1141): Claude Code takes their definitions at `initialize`.
    pub subagents: bool,
    /// In-turn steering (#1854): its hook answers with the guidance, where a spare's stand-in hooks only
    /// observe.
    pub live_steer: bool,
    pub mcp_servers: usize,
    pub secret_values: usize,
    pub setting_sources: &'a [AgentSpecClaudeCodeSettingSources],
}

impl SpareNeeds<'_> {
    /// Why the session may not use a spare, or `None` when it may.
    pub fn ineligible(&self) -> Option<&'static str> {
        use AgentSpecClaudeCodeSettingSources::{Local, Project};
        let workspace = |source: &AgentSpecClaudeCodeSettingSources| matches!(source, Project | Local);
        [
            (self.resume, "it continues an earlier session"),
            (self.remote, "its Claude Code runs on another machine"),
            (
                self.typed_result,
                "it asks for a typed result, which Claude Code takes only at start",
            ),
            (
                self.file_checkpoints,
                "it keeps file checkpoints, which Claude Code takes only at start",
            ),
            (
                self.caps,
                "it has turn or budget caps, which Claude Code takes only at start",
            ),
            (
                self.orrery_tools,
                "it uses Orrery's own tools, which Claude Code takes only at start",
            ),
            (
                self.subagents,
                "it defines roles as subagents, which Claude Code takes only at start",
            ),
            (
                self.live_steer,
                "it takes guidance into a running turn, through a hook a spare cannot answer with",
            ),
            (
                self.mcp_servers > 0,
                "it has MCP servers, which Orrery relays per session",
            ),
            (self.secret_values > 0, "it was delivered secrets"),
            (
                self.setting_sources.iter().any(workspace),
                "it loads the workspace's own Claude Code settings",
            ),
        ]
        .into_iter()
        .find_map(|(holds, why)| holds.then_some(why))
    }
}

/// Where a spare's hooks, `canUseTool` and dialogs go once a session takes it.
type Bound = Rc<OnceCell<ClaudeSdkSessionCallbacks>>;

/// A parked spare a session took: its process, its SDK handle and where its decisions go.
pub struct ClaudeSdkSpare {
    pub key: String,
    pub spare: Rc<dyn SpareProcess>,
    pub process: Rc<OwnedClaudeProcess>,
    /// The `abortController` the spare was started with.
    pub abort: AbortController,
    bound: Bound,
}

impl ClaudeSdkSpare {
    /// Hand the spare's hooks, `canUseTool` and dialogs to the session. Once only.
    pub fn bind(&self, callbacks: ClaudeSdkSessionCallbacks) -> Result<()> {
        self.bound
            .set(callbacks)
            .map_err(|_| OrreryError::plain("a prewarmed Claude Code process is bound once"))
    }

    fn close(self: Rc<Self>) {
        unpark(&self.process);
        self.spare.close();
        self.abort.abort_default();
        // The spare's process ends on its input; what it started goes once it has.
        spawn(async move {
            tokio::time::sleep(SPARE_EXIT_GRACE).await;
            if !self.process.exit_observed() {
                self.process.kill_tree();
            }
        });
    }
}

/// How long a closed spare has to exit on its input's end.
const SPARE_EXIT_GRACE: Duration = Duration::from_secs(5);
/// The longest [`ClaudeSdkSparePool::close`] waits for the spares' processes to exit.
const CLOSE_WAIT: Duration = Duration::from_secs(7);

/// Answers for a spare nobody has claimed: every call denied, nothing answered.
const UNCLAIMED_DENIAL: &str = "this Claude Code process has not been given to a session yet";

/// The parked spares, by process id, for a daemon that exits.
type Parked = BTreeMap<i32, Option<ClaudeLaunch>>;
static PARKED: Mutex<Option<Parked>> = Mutex::new(None);

fn parked_spares() -> MutexGuard<'static, Option<Parked>> {
    PARKED.lock().unwrap_or_else(PoisonError::into_inner)
}

fn pid_of(process: &OwnedClaudeProcess) -> Option<i32> {
    process.pid().and_then(|pid| i32::try_from(pid).ok())
}

/// A daemon that exits takes its parked spares with it, and what they started.
fn park(process: &OwnedClaudeProcess) {
    let Some(pid) = pid_of(process) else { return };
    let mut parked = parked_spares();
    if parked.is_none() {
        process::on_exit(|| {
            for (pid, launch) in parked_spares().take().unwrap_or_default() {
                // Its group; on Windows, which has none, its own process.
                let _ = process::kill(if cfg!(windows) { pid } else { -pid }, KILL);
                if let Some(launch) = launch {
                    kill_claude_launch(&launch);
                }
            }
        });
    }
    parked.get_or_insert_default().insert(pid, process.launch());
}

const KILL: i32 = 9;

fn unpark(process: &OwnedClaudeProcess) {
    if let (Some(pid), Some(parked)) = (pid_of(process), parked_spares().as_mut()) {
        parked.remove(&pid);
    }
}

struct KeyState {
    agent_id: String,
    parked: RefCell<Vec<Rc<ClaudeSdkSpare>>>,
    starting: Cell<usize>,
    /// Prewarms that failed, and claims refused, in a row: at [`CLAUDE_SDK_SPARE_FAILURES`] no more start.
    failures: Cell<u32>,
    idle: RefCell<Option<Timeout>>,
}

/// Starts one parked spare: the SDK's `prewarm`, or a test's.
pub type Prewarm = Rc<dyn Fn(SdkOptions, Duration) -> LocalBoxFuture<'static, Result<Rc<dyn SpareProcess>, SdkError>>>;

pub struct ClaudeSdkSparePoolOptions {
    pub idle_ms: u64,
    pub initialize_timeout_ms: u64,
    pub prewarm: Prewarm,
    pub logger: Rc<dyn Logger>,
    /// Where a spare's process is recorded while it runs, as a session's own is (`launches`).
    pub launches_dir: Option<String>,
}

impl ClaudeSdkSparePoolOptions {
    pub fn new(program: ClaudeAdapterProgram) -> Self {
        let program = Rc::new(program);
        Self {
            idle_ms: CLAUDE_SDK_SPARE_IDLE_MS,
            initialize_timeout_ms: CLAUDE_SDK_PREWARM_TIMEOUT_MS,
            prewarm: Rc::new(move |options, initialize_timeout| {
                let program = program.clone();
                Box::pin(async move { prewarm(&program, options, initialize_timeout).await })
            }),
            logger: silent_logger(),
            launches_dir: None,
        }
    }
}

/// How many spares are parked for a key, and how many are starting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpareStats {
    pub parked: usize,
    pub starting: usize,
}

/// The spares a daemon keeps, per key. One pool per daemon; `close()` ends them all, and a daemon that
/// exits takes them with it. Clones are the same pool.
#[derive(Clone)]
pub struct ClaudeSdkSparePool(Rc<Pool>);

struct Pool {
    options: ClaudeSdkSparePoolOptions,
    keys: RefCell<IndexMap<String, Rc<KeyState>>>,
    closed: Cell<bool>,
    /// Spares' processes no session has taken (starting or parked), and the starts still running.
    unclaimed: RefCell<Vec<Rc<OwnedClaudeProcess>>>,
    starting: RefCell<Vec<Promise<()>>>,
}

impl ClaudeSdkSparePool {
    pub fn new(options: ClaudeSdkSparePoolOptions) -> Self {
        Self(Rc::new(Pool {
            options,
            keys: RefCell::default(),
            closed: Cell::default(),
            unclaimed: RefCell::default(),
            starting: RefCell::default(),
        }))
    }

    pub fn stats(&self, key: &str) -> SpareStats {
        self.0.state(key).map_or_else(SpareStats::default, |state| SpareStats {
            parked: state.parked.borrow().len(),
            starting: state.starting.get(),
        })
    }

    /// A live parked spare with this key, taken out of the pool; `None` when there is none.
    pub fn take(&self, key: &str) -> Option<Rc<ClaudeSdkSpare>> {
        let state = self.0.state(key)?;
        loop {
            let spare = {
                let mut parked = state.parked.borrow_mut();
                if parked.is_empty() {
                    return None;
                }
                parked.remove(0)
            };
            unpark(&spare.process);
            if !spare.process.exit_observed() {
                // The session owns it from now on.
                self.0.claimed(&spare.process);
                return Some(spare);
            }
        }
    }

    /// Keep `count` spares for `h` (at most [`CLAUDE_SDK_PREWARM_MAX`]): start the missing ones in the
    /// background. Spares of the same agent with another key are discarded, and the idle clock for this
    /// key starts again.
    pub fn fill(&self, h: &ClaudeSdkHostLevel, count: i64, logger: Option<Rc<dyn Logger>>) {
        let pool = &self.0;
        if pool.closed.get() {
            return;
        }
        let key = claude_sdk_spare_key(h);
        let others: Vec<String> = pool
            .keys
            .borrow()
            .iter()
            .filter(|(other, state)| **other != key && state.agent_id == h.agent_id)
            .map(|(other, _)| other.clone())
            .collect();
        for other in others {
            pool.drop_key(&other, "its agent's setup changed");
        }
        let state = pool.state(&key).unwrap_or_else(|| {
            let state = Rc::new(KeyState {
                agent_id: h.agent_id.clone(),
                parked: RefCell::default(),
                starting: Cell::default(),
                failures: Cell::default(),
                idle: RefCell::default(),
            });
            pool.keys.borrow_mut().insert(key.clone(), state.clone());
            state
        });
        let idle = Timeout::new(pool.options.idle_ms, {
            let (pool, key) = (Rc::downgrade(pool), key.clone());
            move || {
                if let Some(pool) = pool.upgrade() {
                    pool.drop_key(&key, "no session asked for one");
                }
            }
        });
        state.idle.replace(Some(idle));
        if state.failures.get() >= CLAUDE_SDK_SPARE_FAILURES {
            return;
        }
        let logger = logger.unwrap_or_else(|| pool.options.logger.clone());
        let want = usize::try_from(count).unwrap_or(0).min(CLAUDE_SDK_PREWARM_MAX);
        for _ in (state.parked.borrow().len() + state.starting.get())..want {
            state.starting.set(state.starting.get() + 1);
            let start = pool
                .clone()
                .start(h.clone(), key.clone(), state.clone(), logger.clone());
            let mut starting = pool.starting.borrow_mut();
            starting.retain(|started| !started.is_settled());
            starting.push(Promise::spawn(start));
        }
    }

    /// A spare with this key could not take a session: counted with failed prewarms.
    pub fn claim_failed(&self, key: &str) {
        if let Some(state) = self.0.state(key) {
            state.failures.set(state.failures.get() + 1);
        }
    }

    /// Close every spare and start no more. Settles once the starts still running have ended and every
    /// spare's process has exited (each is killed with its group if it has not within 5 s, and its group
    /// killed once it has), or 7 s later at most.
    pub async fn close(&self) {
        let pool = &self.0;
        pool.closed.set(true);
        let keys: Vec<String> = pool.keys.borrow().keys().cloned().collect();
        for key in keys {
            pool.drop_key(&key, "Orrery is closing");
        }
        let starting = pool.starting.borrow().clone();
        for started in starting {
            started.await;
        }
        let unclaimed: Vec<_> = pool
            .unclaimed
            .borrow()
            .iter()
            .filter(|p| p.spawned())
            .cloned()
            .collect();
        let exits = async {
            for process in unclaimed {
                process.exited().await;
            }
        };
        let _ = tokio::time::timeout(CLOSE_WAIT, exits).await;
    }
}

impl Pool {
    fn state(&self, key: &str) -> Option<Rc<KeyState>> {
        self.keys.borrow().get(key).cloned()
    }

    /// Whether no session had taken `process`, which is nobody's to take from now on.
    fn claimed(&self, process: &Rc<OwnedClaudeProcess>) -> bool {
        let mut unclaimed = self.unclaimed.borrow_mut();
        let at = unclaimed.iter().position(|own| Rc::ptr_eq(own, process));
        at.map(|at| unclaimed.remove(at)).is_some()
    }

    fn drop_key(&self, key: &str, why: &str) {
        let Some(state) = self.keys.borrow_mut().shift_remove(key) else {
            return;
        };
        drop(state.idle.take());
        let parked = state.parked.take();
        if !parked.is_empty() {
            self.options.logger.debug(
                "closing prewarmed Claude Code processes",
                json!({ "agentId": state.agent_id, "count": parked.len(), "why": why }),
            );
        }
        for spare in parked {
            spare.close();
        }
    }

    async fn start(self: Rc<Self>, h: ClaudeSdkHostLevel, key: String, state: Rc<KeyState>, logger: Rc<dyn Logger>) {
        let process = OwnedClaudeProcess::new(OwnedClaudeProcessOptions {
            launches_dir: self.options.launches_dir.clone(),
            logger: logger.clone(),
            ..OwnedClaudeProcessOptions::new(&h.agent_id, &h.executable)
        });
        self.unclaimed.borrow_mut().push(process.clone());
        spawn({
            let (pool, process) = (self.clone(), process.clone());
            async move {
                process.exited().await;
                // A spare no session took ran nothing anyone asked for: what it started goes with it. A
                // taken one is the session's, which decides what its stop takes (#1951).
                if pool.claimed(&process) {
                    process.kill_tree();
                }
            }
        });
        let abort = AbortController::new();
        let bound = Bound::default();
        let options = claude_sdk_host_options(&h, trampolines(&bound), abort.signal(), process.clone());
        let started = (self.options.prewarm)(options, Duration::from_millis(self.options.initialize_timeout_ms)).await;
        state.starting.set(state.starting.get() - 1);
        let spare = match started {
            Ok(spare) => spare,
            Err(error) => {
                state.failures.set(state.failures.get() + 1);
                process.kill_tree();
                logger.warn(
                    "Orrery could not prewarm a Claude Code process; sessions of this agent start cold",
                    json!({ "agentId": h.agent_id, "error": error.name }),
                );
                return;
            }
        };
        state.failures.set(0);
        let parked = Rc::new(ClaudeSdkSpare {
            key: key.clone(),
            spare,
            process,
            abort,
            bound,
        });
        // Gone in the meantime: the pool closed, the key was dropped, or it failed and stopped.
        if self.closed.get() || !self.state(&key).is_some_and(|now| Rc::ptr_eq(&now, &state)) {
            parked.close();
            return;
        }
        park(&parked.process);
        state.parked.borrow_mut().push(parked.clone());
        spawn(async move {
            parked.process.exited().await;
            unpark(&parked.process);
            let gone = {
                let mut all = state.parked.borrow_mut();
                let at = all.iter().position(|own| Rc::ptr_eq(own, &parked));
                at.map(|at| all.remove(at))
            };
            drop(gone);
        });
    }
}

/// The stand-ins a spare is started with: they deny every tool call and answer nothing until a session
/// binds its own.
fn trampolines(bound: &Bound) -> ClaudeSdkSessionCallbacks {
    let pre_tool_use: HookCallback = {
        let bound = bound.clone();
        Rc::new(move |input, tool_use_id, signal| match bound.get() {
            Some(session) => (session.pre_tool_use)(input, tool_use_id, signal),
            None => answer(json!({
                "hookSpecificOutput": {
                    "hookEventName": "PreToolUse",
                    "permissionDecision": "deny",
                    "permissionDecisionReason": UNCLAIMED_DENIAL,
                },
            })),
        })
    };
    let can_use_tool: CanUseTool = {
        let bound = bound.clone();
        Rc::new(move |tool_name, input, context, signal| match bound.get() {
            Some(session) => (session.can_use_tool)(tool_name, input, context, signal),
            None => answer(json!({ "behavior": "deny", "message": UNCLAIMED_DENIAL })),
        })
    };
    let audit_hooks = CLAUDE_SDK_AUDIT_EVENTS
        .into_iter()
        .map(|event| (event, vec![HookMatcher::observing(observing(bound.clone(), event))]))
        .collect();
    let user_dialog: OnUserDialog = {
        let bound = bound.clone();
        Rc::new(
            move |request, signal| match bound.get().and_then(|session| session.user_dialog.as_ref()) {
                Some(user_dialog) => user_dialog(request, signal),
                None => answer(json!({ "behavior": "cancelled" })),
            },
        )
    };
    ClaudeSdkSessionCallbacks {
        pre_tool_use,
        can_use_tool,
        audit_hooks,
        user_dialog: Some(user_dialog),
        edit_hooks: None,
    }
}

/// Observe-only: whatever the session's hooks say, the answer is empty.
fn observing(bound: Bound, event: &'static str) -> HookCallback {
    Rc::new(move |input, tool_use_id, signal| {
        let hooks: Vec<HookCallback> = bound
            .get()
            .and_then(|session| session.audit_hooks.get(event))
            .into_iter()
            .flatten()
            .flat_map(|matcher| matcher.hooks.iter().cloned())
            .collect();
        Box::pin(async move {
            for hook in hooks {
                hook(input.clone(), tool_use_id.clone(), signal.clone()).await;
            }
            json!({})
        })
    })
}

fn answer(value: Value) -> LocalBoxFuture<'static, Value> {
    Box::pin(std::future::ready(value))
}
