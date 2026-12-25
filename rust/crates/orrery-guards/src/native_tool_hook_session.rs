//! Installing Orrery's pre-tool hook (`claude_pre_tool_hook`) in an opted-in agent's session:
//! the Claude ACP adapter (#704) or the Codex ACP adapter (#705).
//!
//! `nativeToolHook: experimental` (the hook is not guard-qualified; `on` is refused until it is,
//! [`native_tool_hook_not_qualified`]) is a promise that the agent's tool calls are checked, so every
//! session this cannot guard is refused, never opened without the hook. Only Orrery's session factory
//! installs it; any other way of opening such an agent is refused ([`native_tool_hook_refused`]).
//! When installed, the session factory holds the session away
//! from Orrery's host services, and from the MCP servers Orrery runs for it, until its runtime is
//! admitted, and Orrery checks every relayed MCP request again when it is dispatched.
//!
//! The two adapters take the hook at different moments, and Orrery knows which adapter it runs,
//! and at what version, only once the agent has answered `initialize`:
//!
//! - **Before the agent starts** (`prepare`): Orrery writes the session's context file (the
//!   rules, sidecars, workspace and protected paths the hook decides with) with owner-only
//!   permissions into a private directory Orrery protects from agents, and builds the
//!   environment that hands Codex its hook: `CODEX_CONFIG`, which the Codex ACP adapter passes
//!   to Codex as session flags. The hook goes there with its trust recorded beside it
//!   (`hooks.state`, keyed and hashed the way Codex 0.180 keys and hashes it), so Codex runs it
//!   without asking anybody to trust it and without writing to the user's Codex config. An
//!   agent that is not Codex ignores the variable.
//! - **After `initialize`** (`session_meta`):
//!   - **The Claude adapter** gets the hook in `session/new`'s
//!     `_meta.claudeCode.options.settings`, as an object, plus a session-start hook that
//!     records the process id of the Claude Code that ran it.
//!   - **The Codex adapter** has had it since it started; Orrery asks the adapter
//!     (`_codex/hooks/list`) and refuses the session unless Codex reports exactly Orrery's hook
//!     as trusted and enabled, and runs the hook once, through the same shell Codex will use,
//!     on a call it must block, and refuses unless it blocks and signs a receipt for that very
//!     call with the key in the session's context file ([`probe_codex_hook`]). A Codex that hashed
//!     differently, a config that turned the hook off, or a shell that cannot run it would otherwise
//!     let every call through. Orrery also attests the Codex the adapter actually started, before
//!     the session is created.
//!   - **Anything else** is refused: another adapter, an agent that does not say who it is, an
//!     adapter version or a platform the acceptance tests do not run
//!     (`*_HOOK_VERIFIED_PAIRS`, `*_HOOK_VERIFIED_PLATFORMS`).
//! - **The runtime is attested on Orrery's own evidence**, never on what the adapter or the
//!   runtime says about itself. A report only points at a process; Orrery executes nothing it
//!   names. From its own side Orrery checks that the process is a live descendant of the agent
//!   process it started, and hashes the image that process actually runs (`/proc/<pid>/exe`,
//!   the kernel's handle on the running file, not a path) against the digest pinned for the
//!   adapter's verified pair on this platform and architecture. For Claude that happens in
//!   `verify_runtime`, after the session starts and before it is given work; for Codex it
//!   happens in `session_meta`, before the session is created.
//!
//! The verified pairs are the ones `claude-hook-acceptance.yml` and `codex-hook-acceptance.yml`
//! install and run against the real agent. Another version may behave differently (an older
//! Claude Code may ignore `onFailure: "block"`; another Codex may hash its hooks differently),
//! so a session there would only look guarded.
//!
//! The hook runs on the agent's machine, so this applies to agents on the daemon's own host.
//! The factory refuses an opted-in agent on an SSH host before anything starts. `cleanup`
//! removes the context file and the runtime record when the session ends.
//!
//! In the TypeScript the hook is a Node program beside the daemon, which a build may lack and which the
//! desktop app's Electron needs a variable to run. Here it is the daemon's own program with a hidden
//! argument (`pre_tool_hook_program`), so neither can happen.

mod codex;
mod process;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use orrery_base::node_path::join;
use orrery_base::{AbortSignal, ErrorCode, JsonObject, LocalBoxFuture, OrreryError, Promise, Result};
use orrery_contracts::acp::Implementation;
use orrery_contracts::agents::{ProtectedPaths, SessionMeta, SessionMetaContext};
use orrery_js::json::{parse, stringify};
use orrery_model::permission::ConfiguredPermissionPolicy;
use orrery_model::{AgentSpec, AgentSpecNativeToolHook};
use orrery_sys::crypto::{random_bytes, random_uuid};
use orrery_sys::fs::{RmOptions, WriteOptions, mkdir_all_mode, read_text, rm, write_file_with};
use serde_json::{Value, json};

pub use codex::*;
pub use process::{HookEnvironment, codex_hook_environment, codex_runtime_process, process_image_digest};

use crate::claude_pre_tool_hook::{
    ClaudeHookContext, ClaudePreToolHookCommand, claude_pre_tool_hook_settings, claude_runtime_attestation_file,
};
use crate::codex_hook_list::codex_hook_list_problem;
use crate::codex_image::{CODEX_VERIFIED_IMAGES, ImagesByTarget, codex_image_target, codex_image_target_for, pin};
use crate::hook_telemetry::{HookTelemetrySpool, OpenHookTelemetrySpoolOptions, open_hook_telemetry_spool};
use crate::pre_tool_hook_program::PRE_TOOL_HOOK_ENTRY;

/// Whether the agent asks for Orrery's hook at all: `experimental`, or `on`, which is refused.
pub fn native_tool_hook_requested(agent: &AgentSpec) -> bool {
    match agent.native_tool_hook {
        Some(AgentSpecNativeToolHook::On | AgentSpecNativeToolHook::Experimental) => true,
        Some(AgentSpecNativeToolHook::Off) | None => false,
    }
}

/// The refusal for `nativeToolHook: on` (#704 review). `on` is kept for a guard-qualified hook,
/// which no agent has yet, so a config that set it before the hook shipped stays inactive until
/// its owner opts in again with `experimental`, explicitly accepting an unqualified hook.
pub fn native_tool_hook_not_qualified(agent: &AgentSpec) -> Option<OrreryError> {
    if agent.native_tool_hook != Some(AgentSpecNativeToolHook::On) {
        return None;
    }
    let id = &agent.id;
    let message = format!(
        "agent {id} has nativeToolHook: on, which is kept for a guard-qualified hook, and no agent is qualified yet. \
         Orrery refuses the session rather than run it with less than that. To use Orrery's experimental, unqualified \
         hook, set nativeToolHook: experimental (see docs/agent-hook-coverage.md for what it does not cover); \
         to run the agent without a hook, remove nativeToolHook."
    );
    Some(OrreryError::new(ErrorCode::NotSupported, message).with_details(json!({ "agentId": id })))
}

/// Where Orrery would open an agent without installing its hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HooklessOpen {
    /// The opener called directly rather than through the session factory (`orrery ping` with no daemon
    /// answering, an ephemeral bootstrap).
    OutsideFactory,
    /// Remote delegation, whose agents run on another daemon.
    RemoteDelegation,
}

/// The refusal for `nativeToolHook` wherever Orrery would open the agent without installing
/// its hook (#704). Each such place refuses the agent before anything starts.
pub fn native_tool_hook_refused(agent: &AgentSpec, at: HooklessOpen) -> Option<OrreryError> {
    let hook = agent.native_tool_hook.filter(|_| native_tool_hook_requested(agent))?;
    let id = &agent.id;
    let why = match at {
        HooklessOpen::RemoteDelegation => {
            "it is an orrery-daemon agent, and Orrery's tool hook does not apply to a remote daemon's agents"
        }
        HooklessOpen::OutsideFactory => {
            "Orrery installs its hook only in sessions its daemon or a workflow run opens, not in this one-off session \
             (to check this agent, ping it through a running daemon)"
        }
    };
    let message = format!(
        "agent {id} has nativeToolHook: {hook}, but {why}. \
         Orrery refuses the session rather than run it unguarded; remove nativeToolHook to run it without the hook."
    );
    Some(OrreryError::new(ErrorCode::NotSupported, message).with_details(json!({ "agentId": id })))
}

/// An adapter version, the agent it runs, and that agent's executable image for each
/// `<platform>-<arch>` the acceptance run covers.
#[derive(Clone, Copy, Debug)]
pub struct HookVerifiedPair {
    pub adapter: &'static str,
    pub runtime: &'static str,
    pub images: ImagesByTarget<'static>,
}

/// The names the Claude ACP adapter reports in `initialize`'s `agentInfo`.
pub const CLAUDE_ADAPTER_NAMES: [&str; 2] = [
    "@agentclientprotocol/claude-agent-acp",
    "@zed-industries/claude-code-acp",
];

/// The adapter and Claude Code pairs whose installed hook behaviour `claude-hook-acceptance.yml`
/// observes, each one installed and run there: the adapter version `initialize` reports, the
/// Claude Code version it runs, and the SHA-256 of that Claude Code's executable image for each
/// `<platform>-<arch>` the acceptance run covers. Orrery hashes the image the session's runtime
/// process actually runs and accepts only the pinned digest of the adapter's pair; the
/// adapter's own report says nothing about the runtime (an environment variable can point it
/// at another Claude Code). Adding a pair or an image is a reviewed change to both.
pub const CLAUDE_HOOK_VERIFIED_PAIRS: [HookVerifiedPair; 1] = [HookVerifiedPair {
    adapter: "0.109.1",
    runtime: "2.1.330",
    // @anthropic-ai/claude-agent-sdk-linux-x64@0.3.330, `claude`.
    images: &[(
        "linux-x64",
        "f390eaa0814e6a1bff74cbb47acb74cb9c89d30ced809fe0af5af00c7bfe8ebb",
    )],
}];

/// The platforms (`process.platform`) that workflow runs the acceptance test on.
pub const CLAUDE_HOOK_VERIFIED_PLATFORMS: [&str; 1] = ["linux"];

/// The name the Codex ACP adapter reports in `initialize`'s `agentInfo`.
pub const CODEX_ADAPTER_NAMES: [&str; 1] = ["@agentclientprotocol/codex-acp"];

/// The Codex adapter and Codex pairs `codex-hook-acceptance.yml` installs and runs: the adapter
/// version `initialize` reports, the Codex version it runs, and the SHA-256 of that Codex's
/// executable image for each `<platform>-<arch>` the acceptance run covers. Orrery hashes the
/// image the Codex process the adapter started actually runs and accepts only the pinned
/// digest; `CODEX_PATH` can point the adapter at another Codex, and nothing Codex says about
/// itself is taken as evidence. Adding a pair or an image is a reviewed change to both.
pub const CODEX_HOOK_VERIFIED_PAIRS: [HookVerifiedPair; 1] = [HookVerifiedPair {
    adapter: "2.18.0",
    runtime: "0.180.0",
    // Those of the version above, which a test holds it to.
    images: CODEX_VERIFIED_IMAGES[0].1,
}];

/// The platforms that workflow runs on.
pub const CODEX_HOOK_VERIFIED_PLATFORMS: [&str; 1] = ["linux"];

/// What this machine says about itself and its processes, where a test says otherwise.
#[derive(Clone, Default)]
pub struct NativeToolHookChecks {
    /// The platform and architecture the agent runs on, by Node's names; this machine's by default.
    pub platform: Option<String>,
    pub arch: Option<String>,
    /// How a process's image is attested; [`process_image_digest`] by default.
    pub image_digest: Option<ImageDigest>,
    /// How the Codex process an adapter runs is found; [`codex_runtime_process`] by default.
    pub codex_process: Option<Rc<dyn Fn(Option<u32>) -> Answer<u32>>>,
    /// The shell Codex runs hooks in; [`codex_hook_shell`] by default.
    pub codex_shell: Option<Rc<dyn Fn() -> std::result::Result<HookShell, String>>>,
    /// The environment Codex runs hooks in; [`codex_hook_environment`] by default.
    pub codex_environment: Option<Rc<dyn Fn(u32) -> Answer<HookEnvironment>>>,
    /// The single deadline for a Codex session's admission checks; `CODEX_ADMISSION_DEADLINE_MS` by
    /// default.
    pub codex_admission_deadline_ms: Option<u64>,
}

/// What a check found, or why it could not.
type Answer<T> = LocalBoxFuture<'static, std::result::Result<T, String>>;
pub type ImageDigest = Rc<dyn Fn(u32, Option<u32>) -> Answer<String>>;

#[derive(Clone)]
pub struct NativeToolHookSessionOptions {
    pub agent_id: String,
    pub permissions: ConfiguredPermissionPolicy,
    pub permission_files: Vec<String>,
    pub workspace_cwd: String,
    pub additional_directories: Vec<String>,
    pub protected_paths: Option<ProtectedPaths>,
    /// Orrery's own memory tools the session is offered (#1398, #1401), allowed unless a rule asks about
    /// or denies them.
    pub memory_tools: Vec<String>,
    /// Orrery's own peer tools the session is offered (#376), decided as `memory_tools` are.
    pub peer_tools: Vec<String>,
    /// A directory only Orrery uses, protected from agents; the context file is written here.
    pub context_dir: String,
    /// The daemon's own program, absolute, which is the hook when it is started with
    /// [`PRE_TOOL_HOOK_ENTRY`]. Where it was when the daemon started: an update may have replaced it.
    pub runtime: String,
    /// The run's cancellation. A Codex session's admission checks stop when it aborts, and the
    /// open fails with `CANCELLED`.
    pub signal: Option<AbortSignal>,
    /// `CODEX_CONFIG` in the environment the agent is spawned with (the daemon's, then the agent's
    /// own), which the Codex hook's builds on.
    pub codex_config: Option<String>,
    /// Whether the hook records each call it answers (#1000): makes a telemetry spool
    /// beside the context file and gives the hook its path. Off unless the agent keeps it.
    pub keep_tool_call_telemetry: bool,
    pub checks: NativeToolHookChecks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeToolHookStatus {
    Pending,
    Claude,
    ClaudeVerified,
    Codex,
}

/// Orrery's hook in a Codex app-server session, from [`NativeToolHookSession::codex_app_server`] (#1161).
#[derive(Clone)]
pub struct CodexAppServerHook {
    /// The `-c` flags that install it, placed before the `app-server` subcommand.
    pub session_flags: Vec<String>,
    /// The command `hooks/list` must report for Orrery's hook (`CODEX_HOOK_KEY`).
    pub command: String,
    /// The admission checks against the app-server process Orrery started (by its id): the fail-closed
    /// line and the probe, in the environment that process gives hooks, under one deadline joined
    /// with the session's cancellation. Fails (refusing the session) unless the hook blocks as it must.
    pub admit: CodexAppServerAdmit,
}

pub type CodexAppServerAdmit = Rc<dyn Fn(Option<u32>, Option<AbortSignal>) -> LocalBoxFuture<'static, Result<()>>>;

/// What `prepare` made for the session.
#[derive(Clone)]
struct Prepared {
    file: String,
    codex_command: String,
    /// The key the hook signs its probe receipt with; written into the context file only.
    probe_key: String,
    /// `None` when the agent's own `CODEX_CONFIG` leaves no room for the hook.
    codex_config: Option<String>,
}

/// The hook, ready to be installed in one opted-in session.
#[derive(Clone)]
pub struct NativeToolHookSession(Rc<Inner>);

struct Inner {
    options: NativeToolHookSessionOptions,
    status: Cell<NativeToolHookStatus>,
    prepared: RefCell<Option<Prepared>>,
    /// The context file, from before it is written: a write that fails (a full disk) can leave a part of it.
    file: RefCell<Option<String>>,
    adapter_version: RefCell<Option<String>>,
    agent_process: Cell<Option<u32>>,
    spool: RefCell<Option<HookTelemetrySpool>>,
}

impl NativeToolHookSession {
    pub fn new(options: NativeToolHookSessionOptions) -> Self {
        Self(Rc::new(Inner {
            options,
            status: Cell::new(NativeToolHookStatus::Pending),
            prepared: RefCell::default(),
            file: RefCell::default(),
            adapter_version: RefCell::default(),
            agent_process: Cell::default(),
            spool: RefCell::default(),
        }))
    }

    /// Which agent took the hook, and whether its runtime has been attested.
    pub fn status(&self) -> NativeToolHookStatus {
        self.0.status.get()
    }

    /// The session's telemetry spool (#1000), once `prepare` has made one: only when the agent keeps
    /// tool-call telemetry. The session factory hands it to the session as `hook_telemetry`.
    pub fn telemetry(&self) -> Option<HookTelemetrySpool> {
        self.0.spool.borrow().clone()
    }

    /// Write the context file and build the agent's extra environment. Call once, before spawning.
    pub async fn prepare(&self) -> Result<HookEnvironment> {
        let options = &self.0.options;
        let probe_key = hex::encode(random_bytes::<32>());
        let mut protected = options.protected_paths.clone().unwrap_or_default();
        let no_access = protected.no_access.clone();
        // The hook program is read-only to the agent's native tools too, beside Orrery's own files.
        protected.read_only.push(options.runtime.clone());
        let mut context = ClaudeHookContext {
            agent_id: options.agent_id.clone(),
            permissions: options.permissions.clone(),
            permission_files: options.permission_files.clone(),
            workspace_cwd: options.workspace_cwd.clone(),
            additional_directories: options.additional_directories.clone(),
            protected_paths: Some(protected),
            // Signs the hook's receipt for the startup probe of a Codex session.
            probe_key: Some(probe_key.clone()),
            telemetry: None,
            memory_tools: options.memory_tools.clone(),
            peer_tools: options.peer_tools.clone(),
        };
        mkdir_all_mode(&options.context_dir, 0o700).await?;
        if options.keep_tool_call_telemetry {
            // Beside the context, in Orrery's agent-denied directory; refused (and the session with
            // it) when that directory is not one.
            let spool = open_hook_telemetry_spool(OpenHookTelemetrySpoolOptions {
                dir: options.context_dir.clone(),
                protected_paths: ProtectedPaths {
                    no_access,
                    ..ProtectedPaths::default()
                },
                on_report: None,
            })
            .await?;
            context.telemetry = Some(spool.target().clone());
            self.0.spool.replace(Some(spool));
        }
        let file = join(&[&options.context_dir, &format!("{}.json", random_uuid())]);
        self.0.file.replace(Some(file.clone()));
        write_file_with(&file, stringify(&context.to_json()), WriteOptions::new_file(0o600)).await?;
        let codex_command = codex_pre_tool_hook_command(&options.runtime, PRE_TOOL_HOOK_ENTRY, &file);
        let codex_config = codex_hook_config(options.codex_config.as_deref(), &codex_command);
        let env = codex_config
            .iter()
            .map(|config| ("CODEX_CONFIG".to_owned(), config.clone()));
        let env = env.collect();
        self.0.prepared.replace(Some(Prepared {
            file,
            codex_command,
            probe_key,
            codex_config,
        }));
        Ok(env)
    }

    /// [`Self::decide_session_meta`] for `OpenSessionOptions::session_meta`.
    pub fn session_meta(&self) -> SessionMeta {
        let session = self.clone();
        Rc::new(move |context| {
            let session = session.clone();
            Box::pin(async move { session.decide_session_meta(context).await })
        })
    }

    /// What the session's metadata carries for the agent that answered `initialize`. Fails (refusing the
    /// session) unless the hook is in force.
    pub async fn decide_session_meta(&self, context: SessionMetaContext) -> Result<Option<JsonObject>> {
        let inner = &self.0;
        let prepared = inner.prepared("the hook was not prepared before the agent started")?;
        let Some(agent) = &context.agent_info else {
            return Err(inner.refuse("the agent did not say at initialize which adapter it is"));
        };
        inner.agent_process.set(context.agent_pid);

        if CLAUDE_ADAPTER_NAMES.contains(&agent.name.as_str()) {
            inner.verified(agent, &CLAUDE_HOOK_VERIFIED_PAIRS, &CLAUDE_HOOK_VERIFIED_PLATFORMS)?;
            // The image is pinned per architecture; one the acceptance run does not cover is refused.
            inner.pinned_for(&CLAUDE_HOOK_VERIFIED_PAIRS, &agent.version, "Claude Code")?;
            inner.status.set(NativeToolHookStatus::Claude);
            inner.adapter_version.replace(Some(agent.version.clone()));
            let args = |rest: &[&str]| {
                [&[PRE_TOOL_HOOK_ENTRY], rest]
                    .concat()
                    .into_iter()
                    .map(str::to_owned)
                    .collect()
            };
            let settings = claude_pre_tool_hook_settings(&ClaudePreToolHookCommand {
                command: inner.options.runtime.clone(),
                args: args(&[&prepared.file]),
                attest_args: Some(args(&["--attest", &prepared.file])),
            })?;
            let meta = json!({ "claudeCode": { "options": { "settings": settings } } });
            return Ok(meta.as_object().cloned());
        }

        if CODEX_ADAPTER_NAMES.contains(&agent.name.as_str()) {
            inner.verified(agent, &CODEX_HOOK_VERIFIED_PAIRS, &CODEX_HOOK_VERIFIED_PLATFORMS)?;
            inner.pinned_for(&CODEX_HOOK_VERIFIED_PAIRS, &agent.version, "Codex")?;
            if prepared.codex_config.is_none() {
                return Err(inner.refuse(
                    "the agent's own CODEX_CONFIG already sets hooks, or is not a JSON object, so Orrery cannot add its own",
                ));
            }
            let admission = inner.admission(Some(&context.signal));
            let codex = self.codex_under_adapter(&admission, &context, &prepared).await?;
            inner.check_codex(&admission, codex, &prepared).await?;
            inner.status.set(NativeToolHookStatus::Codex);
            inner.adapter_version.replace(Some(agent.version.clone()));
            return Ok(None);
        }

        let why = format!("it runs {}, which does not take Orrery's hook", agent.name);
        Err(inner.refuse_with(&why, json!({ "adapter": agent.name })))
    }

    /// The Codex process the adapter runs, once Codex lists the hook as in force and its image is the
    /// one pinned.
    async fn codex_under_adapter(
        &self,
        admission: &Admission,
        context: &SessionMetaContext,
        prepared: &Prepared,
    ) -> Result<u32> {
        let inner = &self.0;
        let mut params = JsonObject::new();
        params.insert("cwd".to_owned(), json!(inner.options.workspace_cwd));
        let listed = (context.ext)("_codex/hooks/list".to_owned(), params);
        let listed = match admission.step(listed).await? {
            Ok(listed) => listed,
            Err(error) if admission.signal.aborted() => return Err(error),
            Err(error) => {
                return Err(inner.refuse(&format!("the adapter could not list its hooks ({})", error.message())));
            }
        };
        if let Some(problem) = codex_hook_list_problem(listed.get("hooks"), &prepared.codex_command) {
            return Err(inner.refuse(&problem));
        }
        // The adapter has started Codex by now (it answered from it); attest that process.
        let agent_pid = context.agent_pid;
        let found = match &inner.options.checks.codex_process {
            Some(find) => admission.step(find(agent_pid)).await?,
            None => admission.step(codex_runtime_process(agent_pid)).await?,
        };
        let pid = found
            .map_err(|why| inner.refuse(&format!("Orrery could not tell which Codex the adapter runs ({why})")))?;
        let version = context
            .agent_info
            .as_ref()
            .map(|agent| agent.version.clone())
            .unwrap_or_default();
        let attesting = self.clone();
        let attested = async move {
            let session = attesting.0;
            session.attest(&CODEX_HOOK_VERIFIED_PAIRS, &version, pid, "Codex").await
        };
        admission.step(attested).await??;
        Ok(pid)
    }

    /// The hook for a Codex that Orrery starts itself as `codex app-server` (#1161), after `prepare`:
    /// the `-c` session flags that install it, trusted, with hosted web search off; the command
    /// Codex's `hooks/list` must report as Orrery's hook; and the admission checks, run against the
    /// app-server process Orrery started (whose image Orrery has already attested, #1162). Fails
    /// (refusing the session) on a platform the hook is not verified on, or before `prepare`.
    pub fn codex_app_server(&self) -> Result<CodexAppServerHook> {
        let prepared = self.0.prepared("the hook was not prepared before Codex started")?;
        let platform = self.0.platform();
        if !CODEX_HOOK_VERIFIED_PLATFORMS.contains(&platform.as_str()) {
            let verified = CODEX_HOOK_VERIFIED_PLATFORMS.join(", ");
            let why = format!("Orrery has verified the hook with Codex only on {verified}, not {platform}");
            return Err(self.0.refuse_with(&why, json!({ "platform": platform })));
        }
        let command = prepared.codex_command.clone();
        let session = self.clone();
        Ok(CodexAppServerHook {
            session_flags: codex_hook_session_flags(&command),
            command,
            admit: Rc::new(move |pid, cancelled| {
                let (session, prepared) = (session.clone(), prepared.clone());
                Box::pin(async move {
                    // The process is Orrery's own child, its image already attested (#1162): no search
                    // below an adapter, and the probe runs in the environment that process gives hooks.
                    let inner = &session.0;
                    let admission = inner.admission(cancelled.as_ref());
                    let pid =
                        pid.ok_or_else(|| inner.refuse("Orrery does not know the Codex app-server's process id"))?;
                    inner.check_codex(&admission, pid, &prepared).await?;
                    inner.status.set(NativeToolHookStatus::Codex);
                    Ok(())
                })
            }),
        })
    }

    /// Check, once the session has started and before it is given work, that the runtime it runs
    /// is the image pinned for the adapter's version. Claude only: Codex's runtime is attested in
    /// `session_meta`, before the session is created, so this does nothing there. Fails (refusing
    /// the session) when the runtime did not report itself, is not under the agent Orrery started,
    /// or runs another image.
    pub async fn verify_runtime(&self) -> Result<()> {
        let inner = &self.0;
        if self.status() == NativeToolHookStatus::Codex {
            return Ok(());
        }
        let not_installed = "the hook was not installed in the session";
        let prepared = inner.prepared(not_installed)?;
        let version = inner.adapter_version.borrow().clone();
        let version = version.filter(|_| self.status() == NativeToolHookStatus::Claude);
        let version = version.ok_or_else(|| inner.refuse(not_installed))?;
        let report = read_text(claude_runtime_attestation_file(&prepared.file)).await;
        let report = report.ok().and_then(|report| parse(&report).ok());
        let report = report
            .ok_or_else(|| inner.refuse("the Claude Code runtime did not report itself when the session started"))?;
        let pid = report.get("pid").and_then(Value::as_f64);
        let Some(pid) = pid.filter(|_| report.get("version").and_then(Value::as_f64) == Some(1.0)) else {
            return Err(inner.refuse("the Claude Code runtime's report is unreadable"));
        };
        // No process has any other number.
        let whole = pid.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&pid);
        if !whole {
            return Err(inner.unattested("Claude Code", &process::not_the_runtime(pid), json!(pid)));
        }
        inner
            .attest(&CLAUDE_HOOK_VERIFIED_PAIRS, &version, pid as u32, "Claude Code")
            .await?;
        inner.status.set(NativeToolHookStatus::ClaudeVerified);
        Ok(())
    }

    /// Remove the context file and the runtime record, if written, after the telemetry spool's
    /// last drain. Safe to call more than once.
    pub async fn cleanup(&self) -> Result<()> {
        // The hook writes nothing once the agent is gone; the last lines are read before the
        // context goes. `finish` never fails and is idempotent.
        if let Some(spool) = self.telemetry() {
            use orrery_contracts::agents::HookTelemetrySource as _;
            spool.finish().await;
        }
        self.0.prepared.take();
        let Some(file) = self.0.file.take() else {
            return Ok(());
        };
        let record = claude_runtime_attestation_file(&file);
        rm(file, RmOptions::force()).await?;
        rm(record, RmOptions::force()).await?;
        Ok(())
    }
}

/// One deadline for every startup check of a Codex session, joined with the run's cancellation and the
/// session's own end: when any fires, the step running is stopped and nothing further starts.
struct Admission {
    session: Rc<Inner>,
    deadline: AbortSignal,
    signal: AbortSignal,
}

impl Admission {
    /// `step`'s answer, unless the admission ends first. The step is a task of its own, which sees the
    /// admission end for itself and stops what it started.
    async fn step<T: 'static>(&self, step: impl Future<Output = T> + 'static) -> Result<T> {
        let (answer, answered) = Promise::with_resolver();
        let step = Promise::spawn(async move { answered.resolve(Rc::new(Cell::new(Some(step.await)))) });
        let ended = self.signal.race(answer).await;
        drop(step);
        match ended.map(|answer: Rc<Cell<Option<T>>>| answer.take()) {
            Ok(Some(answer)) => Ok(answer),
            Ok(None) | Err(_) => Err(self.stopped()),
        }
    }

    fn stopped(&self) -> OrreryError {
        let options = &self.session.options;
        if options.signal.as_ref().is_some_and(AbortSignal::aborted) {
            let message = "the run was cancelled while Orrery checked the agent's hook";
            return OrreryError::new(ErrorCode::Cancelled, message)
                .with_details(json!({ "agentId": options.agent_id }));
        }
        let (why, admission) = match self.deadline.aborted() {
            true => (
                "Orrery's startup checks of the hook did not finish within their deadline",
                "timeout",
            ),
            false => (
                "the session ended before Orrery's startup checks of the hook finished",
                "cancelled",
            ),
        };
        self.session.refuse_with(why, json!({ "admission": admission }))
    }
}

impl Inner {
    fn prepared(&self, otherwise: &str) -> Result<Prepared> {
        self.prepared.borrow().clone().ok_or_else(|| self.refuse(otherwise))
    }

    fn platform(&self) -> String {
        let (platform, _) = self.machine();
        platform
    }

    /// `<platform>-<arch>`.
    fn target(&self) -> String {
        let (platform, arch) = self.machine();
        codex_image_target_for(&platform, &arch)
    }

    fn machine(&self) -> (String, String) {
        let own = codex_image_target();
        let (platform, arch) = own.split_once('-').unwrap_or((&own, ""));
        let checks = &self.options.checks;
        let or = |checked: &Option<String>, own: &str| checked.clone().unwrap_or_else(|| own.to_owned());
        (or(&checks.platform, platform), or(&checks.arch, arch))
    }

    fn refuse(&self, why: &str) -> OrreryError {
        self.refuse_with(why, json!({}))
    }

    fn refuse_with(&self, why: &str, details: Value) -> OrreryError {
        let id = &self.options.agent_id;
        let message = format!(
            "agent {id} has nativeToolHook: experimental, but {why}, so Orrery cannot check its tool calls. \
             Orrery refuses the session rather than run it unguarded; remove nativeToolHook to run it without the hook."
        );
        let mut all = json!({ "agentId": id });
        for (name, value) in details.as_object().into_iter().flatten() {
            all[name] = value.clone();
        }
        OrreryError::new(ErrorCode::NotSupported, message).with_details(all)
    }

    /// Whether this is an adapter version, on a platform, that the acceptance tests cover.
    fn verified(&self, agent: &Implementation, pairs: &[HookVerifiedPair], platforms: &[&str]) -> Result<()> {
        let (name, version) = (&agent.name, &agent.version);
        let versions: Vec<_> = pairs.iter().map(|pair| pair.adapter).collect();
        if !versions.contains(&version.as_str()) {
            let known = versions.join(", ");
            return Err(self.refuse_with(
                &format!("it runs {name} {version}, and Orrery has verified the hook only with {known}"),
                json!({ "adapter": name, "version": version, "verified": versions }),
            ));
        }
        let platform = self.platform();
        if !platforms.contains(&platform.as_str()) {
            let known = platforms.join(", ");
            return Err(self.refuse_with(
                &format!("Orrery has verified the hook with {name} only on {known}, not {platform}"),
                json!({ "platform": platform }),
            ));
        }
        Ok(())
    }

    /// Fails unless this machine's image of the adapter's agent is pinned.
    fn pinned_for(&self, pairs: &[HookVerifiedPair], adapter: &str, agent: &str) -> Result<()> {
        let target = self.target();
        let pair = pairs.iter().find(|pair| pair.adapter == adapter);
        if pair.and_then(|pair| pin(pair.images, &target)).is_some() {
            return Ok(());
        }
        let why = format!("Orrery has no verified {agent} image for {target}");
        Err(self.refuse_with(&why, json!({ "platform": target })))
    }

    fn unattested(&self, agent: &str, why: &str, pid: Value) -> OrreryError {
        self.refuse_with(
            &format!("Orrery could not attest the {agent} the session runs ({why})"),
            json!({ "pid": pid }),
        )
    }

    /// Hold the digest of what a process really runs to the pinned image for one adapter version.
    async fn attest(&self, pairs: &[HookVerifiedPair], adapter: &str, pid: u32, agent: &str) -> Result<()> {
        let target = self.target();
        let pair = pairs.iter().find(|pair| pair.adapter == adapter);
        let Some((pair, pinned)) = pair.and_then(|pair| Some((pair, pin(pair.images, &target)?))) else {
            return Err(self.refuse(&format!(
                "Orrery has no verified {agent} image for adapter {adapter} on {target}"
            )));
        };
        let image = match &self.options.checks.image_digest {
            Some(digest) => digest(pid, self.agent_process.get()).await,
            None => process_image_digest(pid, self.agent_process.get()).await,
        };
        let image = image.map_err(|why| self.unattested(agent, &why, json!(pid)))?;
        if image == pinned {
            return Ok(());
        }
        let short = |digest: &str| digest.chars().take(12).collect::<String>();
        let runtime = pair.runtime;
        Err(self.refuse_with(
            &format!(
                "the {agent} the session runs is not the one Orrery verified with adapter {adapter} \
                 ({agent} {runtime}, image {}…, not {}…)",
                short(pinned),
                short(&image)
            ),
            json!({ "adapter": adapter, "image": image, "pinned": pinned }),
        ))
    }

    fn admission(self: &Rc<Self>, cancelled: Option<&AbortSignal>) -> Admission {
        let checks = &self.options.checks;
        let after = checks
            .codex_admission_deadline_ms
            .unwrap_or(CODEX_ADMISSION_DEADLINE_MS);
        let deadline = AbortSignal::timeout(Duration::from_millis(after));
        let ends = std::iter::once(&deadline).chain(cancelled).chain(&self.options.signal);
        Admission {
            session: self.clone(),
            signal: AbortSignal::any(ends),
            deadline,
        }
    }

    /// The Codex admission both routes share, once the Codex process that will run the hook is known:
    /// the probe runs in the environment that very process will give the hook, the fail-closed line is
    /// checked, and the hook must block a call it must block with its receipt.
    async fn check_codex(&self, admission: &Admission, pid: u32, prepared: &Prepared) -> Result<()> {
        let options = &self.options;
        // The probe runs in the environment Codex itself will give the hook, not in a copy of
        // what Orrery meant to give the agent.
        let env = match &options.checks.codex_environment {
            Some(read) => admission.step(read(pid)).await?,
            None => admission.step(codex_hook_environment(pid)).await?,
        };
        let not_as_codex = |why: String| {
            self.refuse(&format!(
                "Orrery could not run its startup check as Codex runs the hook: {why}"
            ))
        };
        let env = env.map_err(not_as_codex)?;
        let shell = match &options.checks.codex_shell {
            Some(shell) => shell(),
            None => codex_hook_shell(),
        };
        let shell = shell.map_err(not_as_codex)?;
        let line = check_codex_fail_closed_line(CheckCodexFailClosedLine {
            runtime: options.runtime.clone(),
            cwd: options.workspace_cwd.clone(),
            shell: shell.clone(),
            env: Some(env.clone()),
            signal: Some(admission.signal.clone()),
        });
        if let Err(FailClosedProblem { check, detail }) = admission.step(line).await? {
            let why =
                format!("the fail-closed line around the hook does not block on this install ({check}: {detail})");
            return Err(self.refuse_with(&why, json!({ "failClosedCheck": check })));
        }
        let probe = probe_codex_hook(ProbeCodexHook {
            command: prepared.codex_command.clone(),
            cwd: options.workspace_cwd.clone(),
            context_file: prepared.file.clone(),
            probe_key: prepared.probe_key.clone(),
            shell,
            env: Some(env),
            timeout_ms: None,
            signal: Some(admission.signal.clone()),
        });
        let probe = admission.step(probe).await?;
        if !probe.blocked {
            let detail = &probe.detail;
            let why = format!("the hook did not block a call it must block when run as Codex runs it ({detail})");
            return Err(self.refuse_with(&why, json!({ "probe": probe.diagnostics.to_json() })));
        }
        Ok(())
    }
}
