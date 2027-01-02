//! Opening one Claude Code process and its `query()`: a new session, a transcript continued, or another
//! session's branched under a new id.

use std::rc::{Rc, Weak};
use std::time::Duration;

use orrery_base::{AbortController, ErrorCode, LocalBoxFuture, OrreryError, Promise, Result, Timeout, json, spawn};
use orrery_contracts::agents::{AgentSession, ForkSession, with_startup_termination};
use orrery_core::ids::{IdPrefix, new_id_at};
use orrery_guards::own_memory::claude_own_memory_settings;
use orrery_js::number;
use orrery_sys::crypto::random_uuid;
use orrery_sys::fs;
use serde_json::{Map, Value};
use tokio::time::Instant;

use super::checks::{check_start, is_session_id};
use super::handle::ClaudeSession;
use super::live::{Live, Starting, with_live};
use super::settings::Settings;
use super::stopping::Stopping;
use super::wiring::Offered;
use super::{Attest, ClaudeSdkSessionOptions, ClaudeSdkSpares};
use crate::adapter::{ClaimOptions, Query, SdkError, query};
use crate::attestation::{
    AttestAgainst, AttestClaudeSdkRuntimeOptions, ClaudeSdkRuntimeAttestation, attest_claude_sdk_runtime,
};
use crate::file_checkpoints::FileEditObserver;
use crate::host_grants::{CLAUDE_SDK_HOST_GRANT_CHECK_MS, claude_sdk_host_grants_on};
use crate::prewarm::{ClaudeSdkHostLevel, ClaudeSdkSessionCallbacks, ClaudeSdkSpare, SpareNeeds, claude_sdk_spare_key};
use crate::process::{OwnedClaudeProcess, OwnedClaudeProcessOptions};
use crate::refusal_fallback::{ClaudeSdkFallbackOfferState, claude_refusal_settings};
use crate::tool_only::{claude_sdk_tool_only_names, claude_sdk_tool_only_settings};
use crate::tool_telemetry::InProcessHookTelemetry;

/// What one Claude Code process starts from.
#[derive(Clone)]
pub(super) enum Start {
    New,
    Resume(String),
    Fork(ForkSession),
}

impl Start {
    /// Whether it names a Claude Code session: Claude Code would also resume one by its title.
    pub(super) fn names_a_session(&self) -> bool {
        match self {
            Start::Resume(id) => is_session_id(id),
            Start::New | Start::Fork(_) => true,
        }
    }
}

/// What a restarting session (#1150) hands each Claude Code process it starts: one tool-call telemetry for all
/// of them, finished by the session, and who to tell when a judged host grant no longer holds and this process
/// was stopped for it.
#[derive(Clone, Default)]
pub struct ClaudeSdkProcessHooks {
    pub session_id: Option<String>,
    pub telemetry: Option<InProcessHookTelemetry>,
    /// Claude Code was stopped for a revoked host grant; the promise says whether that is confirmed.
    pub on_host_grant_revoked: Option<Rc<dyn Fn(Promise<bool>)>>,
}

/// Why Claude Code did not take the session.
enum NotStarted {
    /// A taken spare could not serve it, by the reason's code, never the CLI's text: nothing ran in it, so the
    /// session starts cold.
    Cold(String),
    Failed(OrreryError),
}

impl From<OrreryError> for NotStarted {
    fn from(error: OrreryError) -> Self {
        Self::Failed(error)
    }
}

fn cold(code: &str) -> NotStarted {
    NotStarted::Cold(code.to_owned())
}

/// What a started Claude Code said of itself.
struct Started {
    initialized: Value,
    transcript: String,
    /// How long the claimed spare was parked.
    parked_ms: Option<f64>,
    attestation: Promise<ClaudeSdkRuntimeAttestation>,
}

pub(super) fn open_process(
    o: &Rc<ClaudeSdkSessionOptions>,
    start: Start,
    hooks: ClaudeSdkProcessHooks,
) -> LocalBoxFuture<'static, Result<Rc<dyn AgentSession>>> {
    let o = o.clone();
    Box::pin(async move { open(o, start, hooks).await })
}

async fn open(
    o: Rc<ClaudeSdkSessionOptions>,
    start: Start,
    hooks: ClaudeSdkProcessHooks,
) -> Result<Rc<dyn AgentSession>> {
    check_start(&o, &start)?;
    let host = host_level(&o).await?;
    let spares = spares_for(&o, &start, &host);
    let key = claude_sdk_spare_key(&host);
    let spare = spares.as_ref().and_then(|spares| spares.pool.take(&key));

    let live = Live::new(o.clone(), starting(&o, &start, hooks, spare));
    let offered = Offered::new(&o, live.spare.is_some());
    live.wire(&offered);
    let opening = Opening {
        started: Instant::now(),
        transcript: match &start {
            Start::Resume(id) => id.clone(),
            Start::New | Start::Fork(_) => random_uuid(),
        },
        edits: o.file_checkpoints.then(|| FileEditObserver::new(&o.cwd)),
        checking: AbortController::new(),
        live: live.clone(),
    };
    let started = match opening.run(&host, &start, &offered).await {
        Ok(started) => started,
        Err(NotStarted::Failed(error)) => {
            opening.checking.abort_default();
            // The child, its group and the relay (nothing admitted, nothing queued served) go first.
            live.terminate(true).await;
            return Err(with_startup_termination(error, live.stopping.exit_evidence()));
        }
        Err(NotStarted::Cold(why)) => {
            opening.checking.abort_default();
            return start_cold(&live, &start, &host, spares, &key, &why).await;
        }
    };
    opening.report_unverified(&started.attestation);

    // ---- the session -----------------------------------------------------------------------
    live.admitted.resolve(true);
    let mut ready = Map::from_iter([
        ("agentId".to_owned(), json!(o.agent.id)),
        ("prewarmed".to_owned(), json!(live.spare.is_some())),
        (
            "readyMs".to_owned(),
            orrery_js::json::number(number::round(opening.started.elapsed().as_secs_f64() * 1000.0)),
        ),
    ]);
    ready.extend(
        started
            .parked_ms
            .map(|ms| ("parkedMs".to_owned(), orrery_js::json::number(ms))),
    );
    // How long the open took, with or without a spare (#1143), and the spares kept topped up.
    o.logger.info("Claude Code session ready", ready.into());
    if let Some(spares) = &spares {
        spares.pool.fill(&host, spares.count, Some(o.logger.clone()));
    }
    live.settings
        .replace(Settings::listed(started.initialized.get("models")));
    if live.host_grants_on {
        live.check_host_grants_on_a_timer();
    }
    let session = ClaudeSession::new(live.clone(), started.transcript, offered.served(), opening.edits);
    // Heard once whoever opened the session could subscribe to it.
    spawn(async move {
        tokio::task::yield_now().await;
        if let Ok(sdk) = live.sdk() {
            sdk.listen(Rc::new(move |event| live.heard(event)));
        }
    });
    Ok(Rc::new(session))
}

/// What is fixed when Claude Code starts, and a prewarmed spare must match (#1143).
async fn host_level(o: &ClaudeSdkSessionOptions) -> Result<ClaudeSdkHostLevel> {
    // Read once at start: whether Claude Code is told this session takes retry offers at all.
    let offers = match &o.model_fallback_offer {
        Some(setting) => !matches!(setting.state().await, Ok(ClaudeSdkFallbackOfferState::Off) | Err(_)),
        None => false,
    };
    let mut setting_options = o.setting_options()?;
    // A refused turn stays refused (#1135): no switch to another model, and, with no dialog kinds declared, no
    // offer of one either. Claude Code's own memory follows `own_memory`.
    let mut settings = claude_refusal_settings();
    if let Some(mode) = o.own_memory {
        settings.extend(claude_own_memory_settings(mode));
    }
    if o.tool_only.is_some() {
        // A tool-only session (#1904) reads no settings file: none of their hooks, skills or servers. It loads
        // none of Claude Code's built-in plugins either: those load whatever the settings sources say. Last, so
        // nothing above turns one back on.
        setting_options.setting_sources = Vec::new();
        settings.extend(claude_sdk_tool_only_settings());
    }
    Ok(ClaudeSdkHostLevel {
        agent_id: o.agent.id.clone(),
        host_id: o.host_id.clone(),
        executable: o.preflight.executable.clone(),
        claude_code_version: Some(o.preflight.probe.version.clone()),
        env: o.preflight.env.clone(),
        setting_options,
        settings,
        // Declared only with somebody to ask and the agent's setting not off: undeclared, Claude Code ends the
        // turn with the refusal.
        dialogs: o.ask_elicitation.is_some() && offers,
        // The audit hooks are always registered: their timeline notices are always kept (#1145).
        audit: true,
    })
}

/// The spares the session may take one of, and tops up; none for one that must start its own process.
fn spares_for(o: &ClaudeSdkSessionOptions, start: &Start, host: &ClaudeSdkHostLevel) -> Option<ClaudeSdkSpares> {
    // A tool-only session (#1904) never takes a spare: a spare starts before the session's tools exist.
    let spares = o
        .spares
        .clone()
        .filter(|spares| spares.count > 0 && o.tool_only.is_none())?;
    let claude_code = o.agent.claude_code.as_ref();
    let needs = SpareNeeds {
        // A fork starts from a transcript too: never a spare.
        resume: !matches!(start, Start::New),
        remote: o.remote.is_some(),
        typed_result: o.output_schema.is_some(),
        file_checkpoints: o.file_checkpoints,
        caps: claude_code.is_some_and(|c| c.max_turns.is_some() || c.max_budget_usd.is_some()),
        // The peer tools (#376) and the memory tools (#1815) are registered at start too: such a session
        // starts cold.
        orrery_tools: o.orrery_read || o.peer_tools.is_some() || o.memory_tools.is_some(),
        subagents: !o.subagents.is_empty(),
        live_steer: o.live_steer,
        mcp_servers: o.mcp_servers.len(),
        secret_values: o.secret_values.iter().filter(|value| !value.is_empty()).count(),
        setting_sources: &host.setting_options.setting_sources,
    };
    if let Some(why) = needs.ineligible() {
        o.logger.debug(
            "this Claude Code session starts cold",
            json!({ "agentId": o.agent.id, "why": why }),
        );
        return None;
    }
    Some(spares)
}

fn starting(
    o: &Rc<ClaudeSdkSessionOptions>,
    start: &Start,
    hooks: ClaudeSdkProcessHooks,
    spare: Option<Rc<ClaudeSdkSpare>>,
) -> Starting {
    let stopping = Rc::new_cyclic(|stopping: &Weak<Stopping>| {
        let process = match &spare {
            Some(spare) => spare.process.clone(),
            None => {
                let stopping = stopping.clone();
                OwnedClaudeProcess::new(OwnedClaudeProcessOptions {
                    agent_id: o.agent.id.clone(),
                    executable: o.preflight.executable.clone(),
                    cwd: Some(o.cwd.clone()),
                    remote: o.remote.as_ref().map(|remote| remote.spawn.clone()),
                    launches_dir: o.launches_dir.clone(),
                    logger: o.logger.clone(),
                    on_sdk_abort: Some(Box::new(move || {
                        if let Some(stopping) = stopping.upgrade() {
                            stopping.stop_remote();
                        }
                    })),
                })
            }
        };
        Stopping::new(&o.agent.id, process, o.remote.clone(), o.logger.clone())
    });
    let now = u64::try_from(o.clock.now()).unwrap_or(0);
    Starting {
        // A restarted Claude Code (#1150) stays the same Orrery session, so its asks and events keep its id.
        id: hooks
            .session_id
            .unwrap_or_else(|| new_id_at(IdPrefix::AgentSession, now)),
        stopping,
        spare,
        // It shares the session's telemetry too, which the session finishes.
        own_telemetry: hooks.telemetry.is_none(),
        telemetry: o.tool_call_telemetry.then(|| hooks.telemetry.unwrap_or_default()),
        host_grants_on: claude_sdk_host_grants_on(o),
        on_host_grant_revoked: hooks.on_host_grant_revoked,
        fork_point: match start {
            Start::Fork(fork) => fork.at.clone(),
            Start::New | Start::Resume(_) => None,
        },
        tool_only_names: o
            .tool_only
            .as_ref()
            .map(|tool_only| claude_sdk_tool_only_names(&tool_only.servers)),
    }
}

/// Nothing ran in the spare: it is let go, and the session starts its own Claude Code once it is gone.
async fn start_cold(
    live: &Rc<Live>,
    start: &Start,
    host: &ClaudeSdkHostLevel,
    spares: Option<ClaudeSdkSpares>,
    key: &str,
    why: &str,
) -> Result<Rc<dyn AgentSession>> {
    let o = &live.o;
    o.logger.info(
        "a prewarmed Claude Code process could not take the session; starting one",
        json!({ "agentId": o.agent.id, "reason": why }),
    );
    if let Some(spares) = &spares {
        spares.pool.claim_failed(key);
    }
    live.terminate(true).await;
    // A cold Claude Code starts only once the spare's is known to be gone. When its exit cannot be confirmed,
    // or its cleanup reports a failure, the launch is refused and says so rather than run a second process
    // beside one that may still be there.
    let terminated = live.stopping.terminated();
    if !live.stopping.process.exit_observed() {
        let error = live.error(
            ErrorCode::AgentTransport,
            "a prewarmed Claude Code could not take the session and Orrery could not confirm it stopped; no other was \
             started",
        );
        let details = json!({ "agentId": o.agent.id, "reason": "spare-cleanup-unconfirmed", "claim": why });
        return Err(with_startup_termination(error.with_details(details), terminated));
    }
    terminated.await?;
    let cold = Rc::new(ClaudeSdkSessionOptions {
        spares: None,
        ..ClaudeSdkSessionOptions::clone(o)
    });
    // As in the TypeScript, this process is given none of a restarting session's hooks.
    let session = open_process(&cold, start.clone(), ClaudeSdkProcessHooks::default()).await?;
    if let Some(spares) = &spares {
        spares.pool.fill(host, spares.count, Some(o.logger.clone()));
    }
    Ok(session)
}

/// One open, until Claude Code took the session or did not.
struct Opening {
    live: Rc<Live>,
    started: Instant,
    /// The transcript Claude Code is to keep: Orrery chooses it for a session it starts; a claimed spare's
    /// comes with the claim.
    transcript: String,
    edits: Option<FileEditObserver>,
    /// Ends the attestation when the open is refused while it still runs.
    checking: AbortController,
}

impl Opening {
    fn o(&self) -> &ClaudeSdkSessionOptions {
        &self.live.o
    }

    fn process(&self) -> &Rc<OwnedClaudeProcess> {
        &self.live.stopping.process
    }

    fn failure(&self, what: &str) -> OrreryError {
        self.failure_with(what, [])
    }

    fn failure_with(&self, what: &str, more: impl IntoIterator<Item = (&'static str, Value)>) -> OrreryError {
        let (agent_id, executable) = (&self.o().agent.id, &self.o().preflight.executable);
        let mut details = Map::from_iter([
            ("agentId".to_owned(), json!(agent_id)),
            ("executable".to_owned(), json!(executable)),
        ]);
        details.extend(more.into_iter().map(|(name, value)| (name.to_owned(), value)));
        OrreryError::new(
            ErrorCode::AgentTransport,
            format!("agent {agent_id}: Claude Code ({executable}) {what} when the Claude Agent SDK started it"),
        )
        .with_details(details)
    }

    fn refused(&self, error: &SdkError) -> OrreryError {
        self.failure_with("refused to start a session", [("sdkError", json!(error.name))])
    }

    fn cancelled(&self) -> OrreryError {
        let agent_id = &self.o().agent.id;
        OrreryError::new(ErrorCode::Cancelled, format!("opening agent {agent_id} was cancelled"))
    }

    /// One deadline and one cancellation for the whole open, the attestation included.
    async fn bounded<T>(&self, work: impl Future<Output = T>) -> Result<T> {
        let deadline = self.started + Duration::from_millis(self.o().startup_timeout_ms);
        tokio::select! {
            biased;
            done = work => Ok(done),
            () = tokio::time::sleep_until(deadline) => {
                Err(self.failure_with("did not answer in time", [("startup", json!("timeout"))]))
            }
            _ = self.o().signal.wait() => Err(self.cancelled()),
        }
    }

    /// [`Opening::bounded`], and ended by `exit`.
    async fn before_exit<T>(
        &self,
        work: impl Future<Output = T>,
        exit: impl Future<Output = ()>,
        gone: impl FnOnce() -> NotStarted,
    ) -> Result<T, NotStarted> {
        let work = async {
            tokio::select! {
                biased;
                done = work => Some(done),
                () = exit => None,
            }
        };
        self.bounded(work).await?.ok_or_else(gone)
    }

    async fn run(&self, host: &ClaudeSdkHostLevel, start: &Start, offered: &Offered) -> Result<Started, NotStarted> {
        self.live.start_relay()?;
        let callbacks = self.live.callbacks(self.edits.as_ref())?;
        match &self.live.spare {
            Some(spare) => self.claim(spare, callbacks).await,
            None => {
                let options = self
                    .live
                    .query_options(host, callbacks, start, &self.transcript, offered)?;
                let query = query(&self.o().program, options);
                let _ = self.live.query.set(query.clone());
                let initialized = self.initialized(&query).await?;
                let attestation = self.attest();
                if self.o().runtime_attestation.required {
                    let exited = || self.failure("exited before it answered").into();
                    let exit = self.process().exited();
                    self.require_verified(self.before_exit(attestation.clone(), exit, exited).await?)?;
                    // The process that was attested must still be the one the session runs.
                    if self.process().exit_observed() {
                        return Err(self.failure("exited while Orrery checked it").into());
                    }
                    self.check_cancelled()?;
                }
                Ok(Started {
                    initialized,
                    transcript: self.transcript.clone(),
                    parked_ms: None,
                    attestation,
                })
            }
        }
    }

    async fn initialized(&self, query: &Query) -> Result<Value, NotStarted> {
        let exit = async {
            self.process().exited().await;
            // The SDK that ended it has refused the session, and its answer, which says why, is on the way.
            if query.ended_claude_code() {
                std::future::pending::<()>().await;
            }
        };
        let exited = || self.failure("exited before it answered").into();
        let answer = self.before_exit(query.initialization_result(), exit, exited).await?;
        Ok(answer.map_err(|error| self.refused(&error))?)
    }

    /// Gives the session to a prewarmed process (#1143). A spare that went away is no failure of the session:
    /// nothing ran in it, so it starts cold.
    async fn claim(&self, spare: &ClaudeSdkSpare, callbacks: ClaudeSdkSessionCallbacks) -> Result<Started, NotStarted> {
        // The spare's process is attested before it is given any work (#1124): it is the process the session
        // will run, started by Orrery as a cold one is.
        let attestation = self.attest();
        if self.o().runtime_attestation.required {
            let (exit, gone) = (self.process().exited(), || cold("spare_exited"));
            self.require_verified(self.before_exit(attestation.clone(), exit, gone).await?)?;
            self.check_cancelled()?;
        }
        if self.process().exit_observed() {
            return Err(cold("spare_exited"));
        }
        // Orrery's decisions take over from the spare's deny-everything stand-ins, then the claim.
        spare.bind(callbacks)?;
        let mut claim = Map::from_iter([
            ("cwd".to_owned(), json!(self.o().cwd)),
            ("permissionMode".to_owned(), json!("default")),
        ]);
        if !self.o().additional_directories.is_empty() {
            claim.insert(
                "additionalDirectories".to_owned(),
                json!(self.o().additional_directories),
            );
        }
        let query = spare
            .spare
            .claim(ClaimOptions(claim))
            .map_err(|_| cold("claim_not_sent"))?;
        let _ = self.live.query.set(query.clone());
        let claimed = self.bounded(spare.spare.claimed()).await?;
        let claimed = claimed.map_err(|error| cold(error.code.as_deref().unwrap_or("claim_refused")))?;
        if !is_session_id(&claimed.session_id) {
            return Err(cold("session_id_not_uuid"));
        }
        // The folder Claude Code took must be the session's.
        let cwd = &self.o().cwd;
        let expected = fs::realpath(cwd).await.unwrap_or_else(|_| cwd.clone());
        if claimed.cwd != expected {
            return Err(cold("cwd_differs"));
        }
        Ok(Started {
            initialized: self.initialized(&query).await?,
            transcript: claimed.session_id,
            parked_ms: claimed.parked_ms,
            attestation,
        })
    }

    fn check_cancelled(&self) -> Result<()> {
        if self.o().signal.aborted() {
            Err(self.cancelled())
        } else {
            Ok(())
        }
    }

    /// Which Claude Code runs (#1124), from Orrery's own side.
    fn attest(&self) -> Promise<ClaudeSdkRuntimeAttestation> {
        let wanted = self.o().runtime_attestation.clone();
        let attest: Attest = match (&self.o().remote, wanted.attest) {
            // A `claude` on another machine is not Orrery's child: what it runs is not attested (#1130).
            (Some(remote), _) => {
                let reason = format!(
                    "Claude Code runs on host {}, where Orrery does not attest it",
                    remote.host_id
                );
                let unverified = ClaudeSdkRuntimeAttestation::Unverified { reason, sha256: None };
                Rc::new(move |_| Box::pin(std::future::ready(unverified.clone())))
            }
            (None, Some(attest)) => attest,
            (None, None) => Rc::new(|asked| Box::pin(attest_claude_sdk_runtime(asked))),
        };
        let asked = AttestClaudeSdkRuntimeOptions {
            pid: self.process().pid(),
            claude_code_version: Some(self.o().preflight.probe.version.clone()),
            against: AttestAgainst {
                pairs: wanted.pairs,
                ..AttestAgainst::default()
            },
            parent_pid: None,
            signal: Some(self.checking.signal()),
        };
        Promise::spawn(async move {
            let result = attest(asked).await;
            if let Some(told) = wanted.on_result {
                told(&result);
            }
            result
        })
    }

    fn require_verified(&self, result: ClaudeSdkRuntimeAttestation) -> Result<()> {
        let ClaudeSdkRuntimeAttestation::Unverified { reason, .. } = result else {
            return Ok(());
        };
        let agent_id = &self.o().agent.id;
        Err(OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "agent {agent_id} has nativeToolHook: experimental, but the Claude Code it runs is not one Orrery \
                 verified: {reason}. Orrery refuses the session rather than run it unattested; use the pinned Claude \
                 Code (docs/agents/claude-agent-sdk.md), or remove nativeToolHook."
            ),
        )
        .with_details(json!({
            "agentId": agent_id,
            "executable": self.o().preflight.executable,
            "reason": reason,
        })))
    }

    /// Not required: the session runs whatever the result, which is only logged.
    fn report_unverified(&self, attestation: &Promise<ClaudeSdkRuntimeAttestation>) {
        if self.o().runtime_attestation.required {
            return;
        }
        let (attestation, live) = (attestation.clone(), self.live.clone());
        spawn(async move {
            if let ClaudeSdkRuntimeAttestation::Unverified { reason, .. } = attestation.await {
                live.o.logger.warn(
                    "the Claude Code this session runs is not one Orrery verified",
                    json!({ "agentId": live.agent_id(), "reason": reason }),
                );
            }
        });
    }
}

impl Live {
    /// A command may use a granted host between tool calls (#1150), so the grants are checked on a timer too,
    /// while a turn runs: also while the session closes, until [`Live::terminate`] is done.
    fn check_host_grants_on_a_timer(self: &Rc<Self>) {
        let live = Rc::downgrade(self);
        let again = Timeout::new(CLAUDE_SDK_HOST_GRANT_CHECK_MS, move || {
            with_live(&live, |live| {
                let granted = live.bridge.get().is_some_and(|bridge| bridge.host_grants() > 0);
                if live.active_turn().is_some() && granted {
                    let live = live.clone();
                    spawn(async move { live.host_grants_hold().await });
                }
                live.check_host_grants_on_a_timer();
            });
        });
        self.host_grant_check.replace(Some(again));
    }
}
