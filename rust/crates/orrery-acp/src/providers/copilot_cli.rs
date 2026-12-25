//! GitHub Copilot CLI over its own ACP server (`copilot --acp`, #709).
//!
//! Orrery talks to Copilot through the generic ACP session like any other agent. This module holds
//! only what is specific to Copilot, and every part of it closes a route by which Copilot would
//! otherwise run tools without Orrery's policy seeing them. Each was observed on the real Copilot
//! CLI (`copilot-cli-acceptance.yml`, docs/agent-support.md):
//!
//! - **Launch profile.** Flags and variables that grant approval up front (`--allow-all`,
//!   `--yolo`, `COPILOT_ALLOW_ALL`, autopilot, …) are refused, as is a GitHub token written into
//!   Orrery's config or inherited from the daemon's environment (it silently replaces the login
//!   the person chose). Copilot's own state directory must be named (`COPILOT_HOME`), and auto-update must
//!   be off so the build Orrery checked is the build that runs.
//! - **Executable.** The SHA-256 of the executable must be a pinned build for this platform
//!   (`COPILOT_CLI_VERIFIED_BUILDS`), checked before every session.
//! - **Copilot's profile.** `COPILOT_HOME` is inspected before every session, deny by default:
//!   saved approvals, trusted folders, non-cosmetic settings, hooks, MCP servers, plugins and
//!   anything unrecognised are refused (`copilot_home_problems`).
//! - **Slash commands.** Copilot runs a prompt that starts with `/` as one of its own commands,
//!   over ACP too, and `/allow-all on`, `/yolo`, `/permissions allow-all` and `/autopilot on`
//!   turn its permission asks off for the rest of the session without any notice to the client.
//!   A prompt that starts with a slash command is refused before it is sent.
//! - **Session options.** Copilot advertises an `allow_all` option and an autopilot mode. Orrery
//!   refuses to set either, refuses a session that opens with either on, and ends a session that
//!   reports either turned on.
//! - **"Always" answers.** Copilot's "Always allow" approves the whole command name (`touch`,
//!   whatever its arguments) for the rest of the session, without asking again. Orrery answers an
//!   ask with "Allow once" instead, whatever was chosen, so every later call is asked about
//!   again and decided by Orrery's own policy, which keeps its own "always" rules.
//!
//! What stays outside, because Copilot never asks: commands Copilot classifies as read-only, file
//! reads inside the workspace, and text typed into a shell it already started. See the matrix.
//!
//! - this module: the builds, the launch profile and the guard;
//! - `home`: what `COPILOT_HOME` may hold, and who may change it.

mod home;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::node_path;
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::acp::{ContentBlock, PermissionOptionKind, RequestPermissionRequest};
use orrery_contracts::agents::{
    AgentSession, ConfigOptionValue, OpenSessionOptions, PromptInput, SecretDelivery, SpawnAgentOptions,
};
use orrery_guards::secrets::plan_session_secrets;
use orrery_js::{regexp, string};
use orrery_model::secrets::{literal_env, secret_refs};
use orrery_model::{AgentSpec, AgentType, EnvValue, HostSpec};
use orrery_sys::fs;

use super::grants::{GrantRules, guard_grants};
use super::guard::ProviderGuard;
use super::launch::{
    CheckedHost, Environment, FileDigest, Variables, bounded_ask, daemon_environment, delivered, flag_name, inherited,
    is_absolute_anywhere, is_local, is_package_runner, node_arch, node_platform, program_name, sha256_digest,
};

pub use home::copilot_home_problems;

/// One Copilot CLI build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CopilotCliBuild {
    pub version: &'static str,
    pub platform: &'static str,
    pub sha256: &'static str,
}

/// The Copilot CLI builds Orrery has run its acceptance suite against, by platform, as the SHA-256
/// of the executable npm installs from `@github/copilot-<platform>`. Any other executable,
/// version or platform is refused: the routes this module closes are behaviour of one build,
/// and another can add one. Moving the pin is a reviewed change here and in
/// `copilot-cli-acceptance.yml` together.
pub const COPILOT_CLI_VERIFIED_BUILDS: &[CopilotCliBuild] = &[
    CopilotCliBuild {
        version: "1.0.114",
        platform: "linux-x64",
        sha256: "990cc6cf4e171ef88b6e3c873f7b62c0dc044b223a7ace518ac284baf2578fc6",
    },
    CopilotCliBuild {
        version: "1.0.114",
        platform: "darwin-arm64",
        sha256: "be83aa2f10d85e76063c33995382a33c5fa6893d48343a8a6c897a9e825f15c6",
    },
    CopilotCliBuild {
        version: "1.0.114",
        platform: "win32-x64",
        sha256: "3a6bd0d2ec3db07d36009f732aa21afdfa0437003c59484198a794ea5a1a061d",
    },
];
/// The versions in `COPILOT_CLI_VERIFIED_BUILDS`.
pub const COPILOT_CLI_VERIFIED_VERSIONS: &[&str] = &["1.0.114"];

/// Launch options that grant, widen or bypass Copilot's own permission asks.
const GRANTING_FLAGS: &[&str] = &[
    "--allow-all",
    "--allow-all-tools",
    "--allow-all-paths",
    "--allow-all-urls",
    "--yolo",
    "--allow-tool",
    "--allow-url",
    "--autopilot",
    "--assisted-approval",
    "--no-sandbox",
    "--trust-folder",
    "--add-dir",
];
/// Options that change what Orrery is talking to, or resume somebody else's session.
const TRANSPORT_FLAGS: &[&str] = &["--port", "--resume", "--continue", "--prompt", "-p"];
/// Variables that carry a credential. A literal in Orrery's config is refused; a secret reference is
/// fine.
pub const COPILOT_TOKEN_VARIABLES: &[&str] = &[
    "COPILOT_GITHUB_TOKEN",
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "COPILOT_PROVIDER_API_KEY",
];
/// Variables that would turn permission asks off, by their documented truthy spellings.
const GRANTING_VARIABLES: &[&str] = &[
    "COPILOT_ALLOW_ALL",
    "COPILOT_PLAN_THEN_AUTOPILOT",
    "COPILOT_ASSISTED_APPROVAL",
];
const HOME: &str = "COPILOT_HOME";
const AUTO_UPDATE: &str = "COPILOT_AUTO_UPDATE";

/// The documented false spellings of a boolean variable; absence counts as false too.
fn is_falsey(value: &str) -> bool {
    let value = string::trim(value).to_lowercase();
    ["false", "0", "no", "off", "n", ""].contains(&value.as_str())
}

/// Copilot's executable name: `copilot` (Linux, macOS) or `copilot.exe` (Windows).
pub fn is_copilot_cli_agent(agent: &AgentSpec) -> bool {
    if agent.r#type == AgentType::OrreryDaemon {
        return false;
    }
    let name = program_name(&agent.command);
    if name == "copilot" {
        return true;
    }
    // A package runner that would fetch Copilot at launch is Copilot too, and is refused below.
    is_package_runner(&name) && agent.args.iter().any(|arg| arg.starts_with("@github/copilot"))
}

/// One launch of Copilot, as its host would start it.
pub struct CopilotLaunch<'a> {
    pub agent: &'a AgentSpec,
    /// The daemon's own environment, less what Orrery withholds for secrets.
    pub ambient: &'a Variables,
    pub local: bool,
    /// The session's own overrides (`OpenSessionOptions::env`), laid over the agent's env as the host
    /// does.
    pub session_env: &'a Variables,
    /// The variables a secret fills. The host sets these last, over the session's overrides, so
    /// their values are never known here. A start passes its actual deliveries
    /// (`SpawnAgentOptions::secrets`).
    pub from_secrets: &'a HashSet<String>,
}

/// What is wrong with this launch profile, as the host would start it: the agent's `env` over
/// `ambient`. Empty when none of the known hazards is present; it says nothing about the version,
/// which is checked against the executable itself.
pub fn copilot_cli_profile_problems(launch: &CopilotLaunch<'_>) -> Vec<String> {
    let CopilotLaunch { agent, local, .. } = *launch;
    let mut problems: Vec<String> = Vec::new();
    let mut problem = |text: &str| problems.push(text.to_owned());
    if program_name(&agent.command) != "copilot" {
        problem(
            "command: start the copilot executable itself (an absolute path), not a package runner that fetches a \
             version at launch",
        );
    } else if !is_absolute_anywhere(&agent.command) {
        problem("command: give the copilot executable as an absolute path, so PATH order cannot swap it");
    }
    if !local {
        problem("host: Copilot is supported on this computer only; its environment on another host cannot be checked");
    }

    let flags: Vec<&str> = agent.args.iter().map(|arg| flag_name(arg)).collect();
    for required in ["--acp", "--no-auto-update"] {
        if !flags.contains(&required) {
            problem(&format!("args: {required} is missing"));
        }
    }
    for flag in GRANTING_FLAGS.iter().filter(|flag| flags.contains(flag)) {
        problem(&format!("args: {flag} approves tools without asking Orrery"));
    }
    for flag in TRANSPORT_FLAGS.iter().filter(|flag| flags.contains(flag)) {
        problem(&format!("args: {flag} is not supported"));
    }
    if let Some(at) = flags.iter().position(|flag| *flag == "--mode") {
        let value = match agent.args.get(at).and_then(|arg| arg.split_once('=')) {
            Some((_, value)) => Some(value),
            None => agent.args.get(at + 1).map(String::as_str),
        };
        if value != Some("interactive") {
            problem(&format!("args: --mode {} is not supported", value.unwrap_or_default()));
        }
    }
    problems.extend(variable_problems(launch));
    problems
}

/// What is wrong with the environment the host gives the process: the daemon's environment (less what
/// is withheld), the agent's literal env, the session's overrides, and last the secrets, whose values
/// are not known here. A variable a secret fills is opaque whatever was written before it.
fn variable_problems(launch: &CopilotLaunch<'_>) -> Vec<String> {
    let CopilotLaunch {
        agent,
        ambient,
        session_env,
        from_secrets,
        ..
    } = *launch;
    let mut problems = Vec::new();
    let mut configured = literal_env(&agent.env);
    configured.extend(session_env.clone());
    let effective = |name: &str| configured.get(name).or_else(|| ambient.get(name)).map(String::as_str);
    if cfg!(windows) {
        // Windows folds case when spawning. A second spelling can override the value checked here.
        let mut seen = HashSet::new();
        for key in ambient.keys().chain(configured.keys()).chain(from_secrets) {
            let upper = key.to_uppercase();
            let controls = [HOME, AUTO_UPDATE]
                .iter()
                .chain(GRANTING_VARIABLES)
                .chain(COPILOT_TOKEN_VARIABLES)
                .any(|control| *control == upper);
            if *key != upper && controls && seen.insert(key) {
                problems.push(format!("env: use only the uppercase spelling {upper} on Windows"));
            }
        }
    }
    let hidden = |variable: &str| from_secrets.contains(variable);
    for variable in [HOME, AUTO_UPDATE].iter().chain(GRANTING_VARIABLES) {
        if hidden(variable) {
            problems.push(format!(
                "env: {variable} comes from a secret, so Orrery cannot check it; write it out"
            ));
        }
    }
    for variable in GRANTING_VARIABLES {
        if let Some(value) = effective(variable)
            && !hidden(variable)
            && !is_falsey(value)
        {
            let origin = if configured.contains_key(*variable) {
                ""
            } else {
                " (inherited from the daemon's environment)"
            };
            problems.push(format!("env: {variable} approves tools without asking Orrery{origin}"));
        }
    }
    if !hidden(AUTO_UPDATE) && !effective(AUTO_UPDATE).is_some_and(is_falsey) {
        problems.push("env: set COPILOT_AUTO_UPDATE to \"false\"".to_owned());
    }
    let home = configured.get(HOME).map_or("", String::as_str);
    if !hidden(HOME) && !is_absolute_anywhere(home) {
        problems.push("env: set COPILOT_HOME to an absolute directory that only this agent's Copilot uses".to_owned());
    } else if !home.is_empty() {
        // The spelling Copilot gets must be the path Orrery inspects: no `.`, `..`, doubled or trailing
        // separators.
        let resolved = node_path::resolve(&[home]);
        if home != resolved {
            problems.push(format!(
                "env: write COPILOT_HOME as {resolved}, the path Orrery checks and Copilot opens"
            ));
        }
    }
    for variable in COPILOT_TOKEN_VARIABLES
        .iter()
        .chain(&["COPILOT_PROVIDER_API_KEY_COMMAND"])
    {
        let written = matches!(agent.env.get(*variable), Some(EnvValue::String(_)));
        if session_env.contains_key(*variable) || written {
            problems.push(format!(
                "env: {variable} is written into Orrery's config; refer to it as a secret instead"
            ));
        } else if !hidden(variable) && ambient.get(*variable).is_some_and(|value| !value.is_empty()) {
            problems.push(format!(
                "env: {variable} is inherited from the daemon's environment and would replace the Copilot sign-in; \
                 define it as a secret (which withholds it) or start Orrery without it"
            ));
        }
    }
    problems
}

thread_local! {
    /// Digests already taken, by resolved path, inode, size and change times.
    static DIGESTS: RefCell<HashMap<String, String>> = RefCell::default();
}

/// The executable the command names, resolved through links, must be a regular file whose
/// SHA-256 is a verified build for this platform. This identifies the bytes at the path when
/// Orrery checks; a file swapped between the check and the spawn, or a verified build started
/// through a wrapper, is not caught (docs/agent-support.md, "Executable identity").
async fn check_executable(agent: &AgentSpec, digest: &FileDigest, platform: &str) -> Result<()> {
    let id = &agent.id;
    let builds: Vec<_> = COPILOT_CLI_VERIFIED_BUILDS
        .iter()
        .filter(|build| build.platform == platform)
        .collect();
    if builds.is_empty() {
        let platforms: Vec<_> = COPILOT_CLI_VERIFIED_BUILDS.iter().map(|build| build.platform).collect();
        return Err(OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "Copilot CLI is verified on {}, not on {platform}; agent '{id}' was not started.",
                platforms.join(", ")
            ),
        )
        .with_details(json!({ "agentId": id, "platform": platform })));
    }
    if platform == "win32-x64" && !regexp!(r"^[a-z]:[\\/].*[\\/]copilot\.exe$", "i").test(&agent.command) {
        return Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            "Give the full Windows drive path to copilot.exe",
        )
        .with_details(json!({ "agentId": id })));
    }
    let (path, key) = executable_identity(&agent.command).await.map_err(|error| {
        OrreryError::new(
            ErrorCode::AgentTransport,
            format!(
                "Copilot CLI executable for agent '{id}' cannot be read: {}",
                error.message()
            ),
        )
        .with_details(json!({ "agentId": id }))
    })?;
    let known = DIGESTS.with_borrow(|digests| digests.get(&key).cloned());
    let sum = match known {
        Some(sum) => sum,
        None => {
            let sum = digest(path).await?;
            DIGESTS.with_borrow_mut(|digests| digests.insert(key, sum.clone()));
            sum
        }
    };
    if builds.iter().any(|build| build.sha256 == sum) {
        return Ok(());
    }
    let versions: Vec<_> = builds.iter().map(|build| build.version).collect();
    Err(OrreryError::new(
        ErrorCode::NotSupported,
        format!(
            "Agent '{id}' is not a verified Copilot CLI build (SHA-256 {}…). Orrery opens only Copilot CLI {} for \
             {platform}, as npm installs it; keep auto-update off.",
            string::slice(&sum, 0, Some(12)),
            versions.join(", ")
        ),
    )
    .with_details(json!({ "agentId": id, "sha256": sum, "platform": platform })))
}

/// The regular file a command names once links are resolved, and what tells it from another.
async fn executable_identity(command: &str) -> Result<(String, String)> {
    let path = fs::realpath(command).await.map_err(OrreryError::foreign)?;
    let info = fs::stat(&path).await.map_err(OrreryError::foreign)?;
    if !info.is_file() {
        return Err(OrreryError::plain("not a regular file"));
    }
    let key = format!(
        "{path}\0{}\0{}\0{}\0{}\0{}",
        info.dev, info.ino, info.size, info.mtime_ns, info.ctime_ns
    );
    Ok((path, key))
}

/// `copilot --version` prints "GitHub Copilot CLI 1.0.114."
pub fn parse_copilot_cli_version(output: &str) -> Option<String> {
    regexp!(r"GitHub Copilot CLI (\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)")
        .exec(output)?
        .get(1)
        .map(str::to_owned)
}

/// A prompt Copilot would run as one of its own commands: text whose first character is `/`.
pub fn starts_with_slash_command(input: &PromptInput) -> bool {
    let slash = |text: &str| string::trim_start(text).starts_with('/');
    match input {
        PromptInput::Text(text) => slash(text),
        PromptInput::Blocks(blocks) => blocks.iter().filter_map(ContentBlock::as_text).any(slash),
    }
}

/// Copilot's session options that turn its permission asks off.
pub fn granting_option(config_id: &str, value: &ConfigOptionValue) -> bool {
    match (config_id, value) {
        ("allow_all", ConfigOptionValue::Switch(on)) => *on,
        ("allow_all", ConfigOptionValue::Choice(choice)) => choice == "on",
        ("mode", ConfigOptionValue::Choice(mode)) => mode.to_ascii_lowercase().contains("autopilot"),
        _ => false,
    }
}

/// "Always allow" becomes "Allow once"; with no once option offered, nothing is chosen.
pub fn bounded_option_id(request: &RequestPermissionRequest, chosen: Option<&str>) -> Option<String> {
    let chosen = chosen?;
    let once = |kind: PermissionOptionKind| {
        request
            .options
            .iter()
            .find(|option| option.kind == kind)
            .map(|option| option.option_id.clone())
    };
    let kind = request
        .options
        .iter()
        .find(|option| option.option_id == chosen)
        .map(|option| option.kind);
    match kind {
        Some(PermissionOptionKind::AllowAlways) => once(PermissionOptionKind::AllowOnce),
        Some(PermissionOptionKind::RejectAlways) => {
            Some(once(PermissionOptionKind::RejectOnce).unwrap_or_else(|| chosen.to_owned()))
        }
        Some(PermissionOptionKind::AllowOnce | PermissionOptionKind::RejectOnce) | None => Some(chosen.to_owned()),
    }
}

/// The session half: slash prompts, allow-all and autopilot.
static COPILOT_GRANTS: GrantRules = GrantRules {
    product: "Copilot",
    grants: granting_option,
    refuses: |input| {
        starts_with_slash_command(input).then_some(
            "Copilot runs a prompt that starts with '/' as one of its own commands, some of which turn its permission \
             asks off; Orrery does not send one. Reword the prompt so it does not start with '/'.",
        )
    },
};

fn refusal(agent_id: &str, problems: &[String]) -> OrreryError {
    OrreryError::new(
        ErrorCode::ConfigInvalid,
        format!("Copilot agent '{agent_id}' cannot start: {}.", problems.join("; ")),
    )
    .with_details(json!({ "agentId": agent_id, "problems": problems }))
}

/// The guard. Its fields stand in for this computer in a test.
#[derive(Clone)]
pub struct CopilotCliGuard {
    /// Hashes the executable.
    pub digest: FileDigest,
    /// `<process.platform>-<process.arch>`.
    pub platform: String,
    /// The daemon's environment, which a local agent inherits.
    pub environment: Environment,
}

impl Default for CopilotCliGuard {
    fn default() -> Self {
        CopilotCliGuard {
            digest: sha256_digest(),
            platform: format!("{}-{}", node_platform(), node_arch()),
            environment: daemon_environment(),
        }
    }
}

/// What the checks on one start found, and the `COPILOT_HOME` it starts with.
struct LaunchCheck {
    problems: Vec<String>,
    home: Option<String>,
}

impl CopilotCliGuard {
    /// The checks on one start, as `LocalHost::spawn_agent` builds its environment: the daemon's
    /// own less what is withheld, the agent's literal env, the session's overrides, then secrets.
    async fn launch_problems(
        &self,
        agent: &AgentSpec,
        host: &HostSpec,
        env: Option<&Variables>,
        secrets: Option<&[SecretDelivery]>,
        withheld: Option<&[String]>,
    ) -> LaunchCheck {
        let session_env = env.cloned().unwrap_or_default();
        let mut from_secrets = delivered(secrets);
        // A secret reference the plan did not deliver would reach the process unset; count it as
        // secret-filled too, so it is refused rather than read as absent.
        from_secrets.extend(secret_refs(&agent.env).map(|(name, _)| name.to_owned()));
        let mut problems = copilot_cli_profile_problems(&CopilotLaunch {
            agent,
            ambient: &inherited((self.environment)(), withheld),
            local: is_local(host),
            session_env: &session_env,
            from_secrets: &from_secrets,
        });
        let home = if from_secrets.contains(HOME) {
            None
        } else {
            session_env
                .get(HOME)
                .cloned()
                .or_else(|| literal_env(&agent.env).swap_remove(HOME))
        };
        if let Some(home) = home.as_deref().filter(|home| problems.is_empty() && !home.is_empty()) {
            problems.extend(copilot_home_problems(home).await);
        }
        LaunchCheck { problems, home }
    }

    /// The check again on the start itself, with the arguments the host is given, so a change
    /// between the first check and the spawn (another override, another secret) is refused too.
    async fn check_start(
        &self,
        host: &HostSpec,
        prepared: &PreparedCopilot,
        started: &AgentSpec,
        spawn: &SpawnAgentOptions,
    ) -> Result<()> {
        let LaunchCheck { mut problems, home } = self
            .launch_problems(
                started,
                host,
                spawn.env.as_ref(),
                spawn.secrets.as_deref(),
                spawn.withheld_env.as_deref(),
            )
            .await;
        if home != prepared.home {
            problems.push("env: COPILOT_HOME changed between Orrery's check and the start".to_owned());
        }
        if started.command != prepared.command {
            problems.push("command: the executable changed between Orrery's check and the start".to_owned());
        }
        if !problems.is_empty() {
            return Err(refusal(&prepared.agent_id, &problems));
        }
        check_executable(started, &self.digest, &self.platform).await
    }
}

/// What the first check was made for.
struct PreparedCopilot {
    agent_id: String,
    command: String,
    home: Option<String>,
}

#[async_trait(?Send)]
impl ProviderGuard for CopilotCliGuard {
    fn id(&self) -> &str {
        "copilot-cli"
    }

    fn matches(&self, agent: &AgentSpec) -> bool {
        is_copilot_cli_agent(agent)
    }

    async fn prepare(&self, options: OpenSessionOptions) -> Result<OpenSessionOptions> {
        let agent = &options.agent;
        let host = Rc::clone(&options.host);
        // Exactly what the host will withhold from the process and fill from secrets (#336), so
        // the check reads the environment Copilot gets.
        let plan = plan_session_secrets(&*host, agent, options.secrets.as_ref())?;
        let LaunchCheck { problems, home } = self
            .launch_problems(
                agent,
                host.spec(),
                options.env.as_ref(),
                Some(&plan.deliveries),
                Some(&plan.withheld_env),
            )
            .await;
        if !problems.is_empty() {
            return Err(refusal(&agent.id, &problems));
        }
        check_executable(agent, &self.digest, &self.platform).await?;
        let prepared = Rc::new(PreparedCopilot {
            agent_id: agent.id.clone(),
            command: agent.command.clone(),
            home,
        });
        let (guard, spec) = (self.clone(), host.spec().clone());
        let checked = CheckedHost {
            host,
            check: Box::new(move |started, spawn| {
                let (guard, spec, prepared) = (guard.clone(), spec.clone(), Rc::clone(&prepared));
                Box::pin(async move { guard.check_start(&spec, &prepared, &started, &spawn).await })
            }),
        };
        Ok(OpenSessionOptions {
            host: Rc::new(checked),
            ask_permission: options.ask_permission.map(|ask| bounded_ask(ask, bounded_option_id)),
            ..options
        })
    }

    fn guard(&self, session: Rc<dyn AgentSession>) -> Result<Rc<dyn AgentSession>> {
        guard_grants(session, &COPILOT_GRANTS)
    }
}
