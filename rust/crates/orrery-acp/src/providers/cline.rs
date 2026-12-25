//! Cline CLI over its own ACP server (`cline --acp`, #711).
//!
//! Orrery talks to Cline through the generic ACP session like any other agent. This module holds
//! only what is specific to Cline. Cline runs every tool itself, in its own process, after it
//! asks the client with `session/request_permission`; it never uses ACP's `fs/*` or `terminal/*`
//! methods. So the ask is the only place Orrery can stop a Cline tool, and each part below closes
//! a way that ask would be skipped, widened or decided on less than Orrery needs. Evidence for
//! each is in docs/agent-support.md: source read at the pinned version, and the unattended
//! acceptance run against the real binary (`cline-acp-acceptance.yml`).
//!
//! - **Launch profile.** Only `--acp` and `--config <absolute dir>` (plus the reasoning flags)
//!   are accepted: `--yolo` and `--auto-approve true` approve every tool without asking, and
//!   the other options change what runs. Cline's state must live in a directory Orrery was told
//!   about, so another profile's credentials, hooks, plugins and MCP servers do not come along.
//!   `CLINE_SESSION_BACKEND_MODE=local` is required: by default Cline runs sessions in a
//!   detached background "hub" process, which keeps running tools after Orrery has stopped the
//!   agent it started. `CLINE_NO_AUTO_UPDATE=1` is required so the version Orrery checked is the
//!   version that runs. Every other `CLINE_*` variable is refused, from the config or from the
//!   daemon's environment, because they move Cline's state, settings or MCP servers elsewhere.
//!   An API key is accepted only as a secret reference.
//! - **Code that runs without asking.** Cline loads hook scripts and plugin modules from the
//!   workspace (`.cline/hooks`, `.clinerules/hooks`, `.cline/plugins`), its config directory
//!   and the person's home (`Documents/Cline/Hooks`, `Documents/Cline/Plugins`,
//!   `.agents/plugins`), and its own MCP servers from its settings file. They run with no ask,
//!   and a plugin can approve tools for Cline. A launch where any of them is present is
//!   refused, and the session's protected paths gain those directories, so a Cline edit cannot
//!   plant one for the next session without the policy refusing it.
//! - **MCP servers from Orrery.** Cline accepts `mcpServers` in `session/new` and never uses
//!   them. A session that would hand it any is refused rather than reported as delivered.
//! - **Version.** The executable's SHA-256 must be a verified build for this platform
//!   (`CLINE_CLI_VERIFIED_IMAGES`), checked before every start, and the `initialize` reply must
//!   name Cline at a version in `CLINE_CLI_VERIFIED_VERSIONS`.
//! - **What an ask says.** Cline's permission request carries no `locations` and its command
//!   in `rawInput.commands`, so Orrery's path rules, protected paths and command rules could not
//!   see what a call touches. Each request is rewritten, before Orrery's policy reads it, with the
//!   paths and command Cline's own tool will use (`normalize_cline_call`). A call
//!   whose target cannot be read, and `spawn_agent` (which Cline reports as `think`), are
//!   reported as kind `other`, which no default rule allows.
//! - **Auto-approve.** Cline advertises an `auto_approve` session option that approves every
//!   tool without asking. Orrery refuses to set it, refuses a session that opens with it on, and
//!   ends a session that reports it turned on.
//! - **"Always" answers.** Cline treats "Allow always" as "Allow once" in this version; Orrery
//!   still answers "Allow once", so a later Cline that remembers grants cannot widen one.
//!
//! What stays outside: a shell command Cline was allowed to run can do anything the account
//! can, and its effects are not Orrery's to see. See the matrix.
//!//!
//! - this module: the version, the launch profile and the guard;
//! - `files`: what Cline would load from disk;
//! - `asks`: what a permission ask says and how it is answered;
//! - `wire`: Cline's side of the connection as Orrery reads it.

mod asks;
mod files;
mod wire;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::node_path::{self, win32};
use orrery_base::{ErrorCode, OrreryError, Result, json};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, ConfigOptionValue, HostLayer, OpenSessionOptions, ProtectedPaths,
    SecretDelivery, SpawnAgentOptions,
};
use orrery_guards::secrets::plan_session_secrets;
use orrery_js::{regexp, string};
use orrery_model::secrets::{literal_env, secret_refs};
use orrery_model::{AgentSpec, AgentType, HostSpec};
use orrery_sys::fs::sync;
use orrery_sys::os;

use super::grants::{GrantRules, guard_grants};
use super::guard::ProviderGuard;
use super::launch::{
    Environment, FileDigest, Variables, bounded_ask, daemon_environment, delivered, flag_name, inherited,
    is_absolute_anywhere, is_local, is_package_runner, node_arch, node_platform, sha256_file, sorted,
};

pub use asks::{CLINE_ASKED_TOOLS, cline_bounded_option_id, cline_refusal, cline_tool_name, normalize_cline_call};
pub use files::{ClineLoadPaths, cline_config_dir_problems, cline_file_problems, cline_load_paths};
use wire::ClineProcess;

/// The Cline CLI versions Orrery has run its acceptance suite against. Another version is refused
/// at `initialize`: the routes above are behaviour of one version, and a later one can add
/// another. Moving the pin is a reviewed change here and in `cline-acp-acceptance.yml` together.
pub const CLINE_CLI_VERIFIED_VERSIONS: &[&str] = &["3.0.75"];

/// SHA-256 of each verified version's executable, per platform (`<os>-<arch>`, as npm's
/// `@cline/cli-<os>-<arch>` packages name them). Orrery hashes the configured executable before
/// every start and opens only one of these, so a binary swapped in place under a verified
/// version's path is refused. Linux x64 runs in CI; the others are the published artifacts.
pub const CLINE_CLI_VERIFIED_IMAGES: &[(&str, &[(&str, &str)])] = &[(
    "3.0.75",
    &[
        (
            "linux-x64",
            "f63e3073dcd3b5d045cca6a78a65250b9baecf7d599a1206276255a5fc4f58fe",
        ),
        (
            "linux-arm64",
            "7ac941243bc464ce6f0ff5ad220124f512bca0115ae83c983eb411c9d20243f6",
        ),
        (
            "darwin-arm64",
            "4180d55d6062ee3c1713979350f1b6503db5762f7d302584ecc1be41d92ca67c",
        ),
        (
            "darwin-x64",
            "d73b23bd0fbd5edea8c8464e837a4fe6c242eb1b5b5855d4db9136f4f58b968a",
        ),
        (
            "windows-x64",
            "ddaf924aed244a67f9d286ed8ef2e7603f0160780bdbbe0c6d0737cdd93205c7",
        ),
        (
            "windows-arm64",
            "1ba98adabb1b6ca4f87466a4b1101241ec39765f4080078bb1e229ac46b06bf1",
        ),
    ],
)];

/// This computer, as the pins above name platforms.
pub fn cline_platform() -> String {
    let platform = match node_platform() {
        "win32" => "windows",
        other => other,
    };
    format!("{platform}-{}", node_arch())
}

thread_local! {
    /// SHA-256 digests already taken, by path, size and modification time.
    static DIGESTS: RefCell<HashMap<String, String>> = RefCell::default();
}

/// How the executable is checked: on this computer's platform, hashing the file, unless a test says
/// otherwise.
#[derive(Clone, Default)]
pub struct ClineImageCheck {
    pub platform: Option<String>,
    pub digest: Option<FileDigest>,
}

/// What is wrong with the executable itself: empty when it is a verified Cline for this platform.
pub async fn cline_image_problems(command: &str, image: &ClineImageCheck) -> Vec<String> {
    let platform = image.platform.clone().unwrap_or_else(cline_platform);
    let verified: Vec<(&str, &str)> = CLINE_CLI_VERIFIED_IMAGES
        .iter()
        .filter_map(|(version, images)| {
            let (_, sha) = images.iter().find(|(name, _)| *name == platform)?;
            Some((*version, *sha))
        })
        .collect();
    if verified.is_empty() {
        return vec![format!(
            "platform: Orrery has verified no Cline CLI build for {platform}"
        )];
    }
    let sha = match image_digest(command, image.digest.as_ref()).await {
        Ok(sha) => sha,
        Err(error) => return vec![format!("command: {command} cannot be read ({})", error.message())],
    };
    if verified.iter().any(|(_, known)| *known == sha) {
        return Vec::new();
    }
    let versions: Vec<_> = verified.iter().map(|(version, _)| *version).collect();
    vec![format!(
        "command: {command} is not a Cline CLI build Orrery has verified (SHA-256 {sha}); install {} from \
         @cline/cli-{platform}",
        versions.join(", ")
    )]
}

async fn image_digest(command: &str, digest: Option<&FileDigest>) -> Result<String> {
    let info = sync::stat(command).map_err(OrreryError::foreign)?;
    if let Some(digest) = digest {
        return digest(command.to_owned()).await;
    }
    let key = format!("{command}\0{}\0{}", info.size, info.mtime_ns);
    if let Some(known) = DIGESTS.with_borrow(|digests| digests.get(&key).cloned()) {
        return Ok(known);
    }
    let sha = sha256_file(command.to_owned()).await?;
    DIGESTS.with_borrow_mut(|digests| digests.insert(key, sha.clone()));
    Ok(sha)
}

/// The `agentInfo.name` Cline's ACP server reports.
pub const CLINE_AGENT_NAME: &str = "cline";

/// Launch options Orrery accepts. Anything else is refused. Values are the number of arguments each
/// takes.
const ACCEPTED_FLAGS: &[(&str, usize)] = &[
    ("--acp", 0),
    ("--config", 1),
    ("--thinking", 0),
    ("--reasoning-effort", 1),
];
/// Named in the refusal, because each one approves tools without asking Orrery.
const GRANTING_FLAGS: &[&str] = &["--yolo", "-y", "--auto-approve"];

/// `CLINE_*` variables Orrery accepts, and what each must hold. Every other `CLINE_*` is refused.
const REQUIRED_VARIABLES: &[(&str, &str)] = &[("CLINE_SESSION_BACKEND_MODE", "local"), ("CLINE_NO_AUTO_UPDATE", "1")];
/// Variables that only choose a provider or model.
const CHOICE_VARIABLES: &[&str] = &["CLINE_PROVIDER", "CLINE_MODEL"];
/// The credential variable. Accepted only as a secret reference.
pub const CLINE_KEY_VARIABLE: &str = "CLINE_API_KEY";

fn base_name(command: &str) -> String {
    let name = win32::basename(command);
    regexp!(r"\.(exe|cmd)$", "i").replace(name, "").to_lowercase()
}

/// Cline's executable name: `cline` (Linux, macOS) or `cline.exe`/`cline.cmd` (Windows).
pub fn is_cline_agent(agent: &AgentSpec) -> bool {
    if agent.r#type == AgentType::OrreryDaemon {
        return false;
    }
    let name = base_name(&agent.command);
    if name == "cline" {
        return true;
    }
    // A package runner that would fetch Cline at launch is Cline too, and is refused below.
    is_package_runner(&name) && agent.args.iter().any(|arg| arg == "cline" || arg.starts_with("cline@"))
}

/// The value of `--config` as the agent is launched, or `None`.
pub fn cline_config_dir(agent: &AgentSpec) -> Option<&str> {
    let at = agent
        .args
        .iter()
        .position(|arg| arg == "--config" || arg.starts_with("--config="))?;
    match agent.args[at].strip_prefix("--config=") {
        Some(value) => Some(value),
        None => agent.args.get(at + 1).map(String::as_str),
    }
}

/// The environment Cline is started with, as the local host builds it: the daemon's own less
/// what Orrery withholds, then the agent's literal `env`, then the session's overlay; and the
/// names a secret fills last. `HOME` is the one Cline will use.
#[derive(Clone, Debug, Default)]
pub struct ClineLaunchEnv {
    pub values: Variables,
    pub from_secrets: HashSet<String>,
}

impl ClineLaunchEnv {
    /// The daemon's environment, with the agent's `env` over it and its secret references as
    /// secret-filled.
    pub fn of_agent(agent: &AgentSpec, daemon: Variables) -> Self {
        let mut values = daemon;
        values.extend(literal_env(&agent.env));
        ClineLaunchEnv {
            values,
            from_secrets: secret_refs(&agent.env).map(|(name, _)| name.to_owned()).collect(),
        }
    }

    /// The launch environment of an actual start (`LocalHost::spawn_agent`'s own order).
    pub fn of_start(
        agent: &AgentSpec,
        env: Option<&Variables>,
        secrets: Option<&[SecretDelivery]>,
        withheld: Option<&[String]>,
        daemon: Variables,
    ) -> Self {
        let mut values = inherited(daemon, withheld);
        values.extend(literal_env(&agent.env));
        values.extend(env.cloned().unwrap_or_default());
        ClineLaunchEnv {
            values,
            from_secrets: delivered(secrets),
        }
    }

    fn value(&self, name: &str) -> &str {
        self.values.get(name).map_or("", String::as_str)
    }

    fn is_secret(&self, name: &str) -> bool {
        self.from_secrets.contains(name)
    }
}

/// What is wrong with this launch profile. `launch` is the environment Cline gets. Empty when none of
/// the known hazards is present. It says nothing about files on disk (see `cline_file_problems`) or
/// the version, which Cline reports at `initialize`.
pub fn cline_profile_problems(agent: &AgentSpec, launch: &ClineLaunchEnv, local: bool) -> Vec<String> {
    let mut problems: Vec<String> = Vec::new();
    let mut problem = |text: &str| problems.push(text.to_owned());
    if base_name(&agent.command) != "cline" {
        problem(
            "command: start the cline executable itself (an absolute path), not a package runner that fetches a \
             version at launch",
        );
    } else if !is_absolute_anywhere(&agent.command) {
        problem("command: give the cline executable as an absolute path, so PATH order cannot swap it");
    }
    if !local {
        problem("host: Cline is supported on this computer only; its files on another host cannot be checked");
    }

    let mut saw_acp = false;
    let mut args = agent.args.iter();
    while let Some(arg) = args.next() {
        let name = flag_name(arg);
        if GRANTING_FLAGS.contains(&name) {
            problem(&format!("args: {name} approves tools without asking Orrery"));
            continue;
        }
        let Some((_, takes)) = ACCEPTED_FLAGS.iter().find(|(flag, _)| *flag == name) else {
            problem(&format!("args: {arg} is not supported"));
            continue;
        };
        if name == "--acp" {
            saw_acp = true;
        }
        if !arg.contains('=') {
            for _ in 0..*takes {
                args.next();
            }
        }
    }
    if !saw_acp {
        problem("args: --acp is missing");
    }
    if !cline_config_dir(agent).is_some_and(is_absolute_anywhere) {
        problem(
            "args: add --config with an absolute directory of Cline's own, so another Cline profile's sign-in, hooks, \
             plugins and MCP servers do not apply",
        );
    }

    if !agent.mcp_servers.is_empty() {
        problem(
            "mcpServers: Cline ignores MCP servers handed to it over ACP, so Orrery does not hand it any; remove them \
             from this agent",
        );
    }

    for (variable, wanted) in REQUIRED_VARIABLES {
        if launch.is_secret(variable) || string::trim(launch.value(variable)) != *wanted {
            problem(&format!("env: set {variable} to \"{wanted}\""));
        }
    }
    if launch.is_secret("HOME") {
        problem("env: HOME is filled from a secret, so Orrery cannot check what Cline loads from it");
    }
    problems.extend(variable_problems(agent, launch));
    problems
}

/// What is wrong with each `CLINE_*` variable that is set, in the order of their names.
fn variable_problems(agent: &AgentSpec, launch: &ClineLaunchEnv) -> Vec<String> {
    let named: HashSet<&String> = launch
        .values
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(name, _)| name)
        .chain(&launch.from_secrets)
        .collect();
    let mut problems = Vec::new();
    for variable in sorted(named.into_iter().cloned().collect()) {
        let is_cline = variable
            .get(..6)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("CLINE_"));
        if !is_cline || REQUIRED_VARIABLES.iter().any(|(name, _)| *name == variable) {
            continue;
        }
        let secret = launch.is_secret(&variable);
        let configured = agent.env.contains_key(&variable);
        if CHOICE_VARIABLES.contains(&variable.as_str()) {
            if secret {
                problems.push(format!("env: {variable} is filled from a secret; write it as text"));
            }
            continue;
        }
        if variable == CLINE_KEY_VARIABLE {
            if secret {
                continue;
            }
            problems.push(if configured {
                format!("env: {variable} is written into Orrery's config; refer to it as a secret instead")
            } else {
                format!(
                    "env: {variable} is inherited from the daemon's environment or the session and would replace the \
                     Cline sign-in; define it as a secret (which withholds it) or start Orrery without it"
                )
            });
            continue;
        }
        let origin = if configured {
            ""
        } else {
            " (inherited from the daemon's environment or the session)"
        };
        problems.push(format!(
            "env: {variable} is not supported{origin}; it moves Cline's state, settings or servers outside what \
             Orrery checked"
        ));
    }
    problems
}

/// Finds the home directory when the launch environment names none.
pub type FallbackHome = Rc<dyn Fn() -> Result<String>>;

/// What a start checks, and the facts it was checked against.
pub struct ClineLaunchCheck {
    pub problems: Vec<String>,
    pub home: String,
    pub config_dir: Option<String>,
}

/// Every check that depends on how Cline is started: profile, environment, files.
pub fn cline_launch_problems(
    agent: &AgentSpec,
    launch: &ClineLaunchEnv,
    host: &HostSpec,
    cwd: &str,
    fallback_home: &FallbackHome,
) -> Result<ClineLaunchCheck> {
    let mut problems = cline_profile_problems(agent, launch, is_local(host));
    let config_dir = cline_config_dir(agent).map(str::to_owned);
    let home = match launch.value("HOME") {
        "" => fallback_home()?,
        home => home.to_owned(),
    };
    if let Some(config_dir) = config_dir
        .as_deref()
        .filter(|dir| problems.is_empty() && !dir.is_empty())
    {
        problems.extend(cline_file_problems(config_dir, cwd, &home));
    }
    Ok(ClineLaunchCheck {
        problems,
        home,
        config_dir,
    })
}

fn refusal(agent_id: &str, problems: &[String]) -> OrreryError {
    OrreryError::new(
        ErrorCode::ConfigInvalid,
        format!("Cline agent '{agent_id}' cannot start: {}.", problems.join("; ")),
    )
    .with_details(json!({ "agentId": agent_id, "problems": problems }))
}

/// What a launch was checked and protected for; the start must use the same.
pub struct PreparedCline {
    pub home: String,
    pub config_dir: String,
    pub fallback_home: FallbackHome,
    pub image: ClineImageCheck,
    pub environment: Environment,
}

/// `host`, starting the agent with its wire passed through `ClineReader`. Before the start it
/// checks the launch again, on the environment the host is about to give Cline, and refuses
/// one whose home, config directory or directory differ from the ones `prepared` was checked
/// and protected for.
pub struct ClineHost {
    pub host: Rc<dyn AgentHost>,
    pub cwd: String,
    pub prepared: PreparedCline,
}

impl ClineHost {
    async fn check_start(&self, agent: &AgentSpec, options: &SpawnAgentOptions) -> Result<()> {
        let prepared = &self.prepared;
        let launch = ClineLaunchEnv::of_start(
            agent,
            options.env.as_ref(),
            options.secrets.as_deref(),
            options.withheld_env.as_deref(),
            (prepared.environment)(),
        );
        let ClineLaunchCheck {
            mut problems,
            home,
            config_dir,
        } = cline_launch_problems(agent, &launch, self.host.spec(), &options.cwd, &prepared.fallback_home)?;
        if home != prepared.home {
            problems.push(format!(
                "env: HOME is {home} at start, not the {} Orrery checked",
                prepared.home
            ));
        }
        if config_dir.as_ref() != Some(&prepared.config_dir) {
            problems.push("args: --config changed between Orrery's check and the start".to_owned());
        }
        if node_path::resolve(&[&options.cwd]) != node_path::resolve(&[&self.cwd]) {
            problems.push("cwd: the directory changed between Orrery's check and the start".to_owned());
        }
        if problems.is_empty() {
            problems.extend(cline_image_problems(&agent.command, &prepared.image).await);
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(refusal(&agent.id, &problems))
        }
    }
}

#[async_trait(?Send)]
impl HostLayer for ClineHost {
    fn inner(&self) -> &Rc<dyn AgentHost> {
        &self.host
    }

    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        self.check_start(agent, &options).await?;
        Ok(Rc::new(ClineProcess {
            process: self.host.spawn_agent(agent, options).await?,
            cwd: self.cwd.clone(),
            agent_id: agent.id.clone(),
        }))
    }
}

/// Cline's session option that approves every tool without asking.
pub const CLINE_AUTO_APPROVE_OPTION: &str = "auto_approve";

/// True for a value Cline would read as "auto-approve on" (it takes booleans and their strings).
pub fn cline_granting_option(config_id: &str, value: &ConfigOptionValue) -> bool {
    config_id == CLINE_AUTO_APPROVE_OPTION
        && match value {
            ConfigOptionValue::Choice(value) => value != "false",
            ConfigOptionValue::Switch(on) => *on,
        }
}

/// The session half: Cline's auto-approve option stays off.
static CLINE_GRANTS: GrantRules = GrantRules {
    product: "Cline",
    grants: cline_granting_option,
    refuses: |_| None,
};

/// `base` with more paths on each list.
fn merge_protected(base: Option<ProtectedPaths>, paths: ClineLoadPaths) -> ProtectedPaths {
    let mut protected = base.unwrap_or_default();
    protected.read_only.extend(paths.read_only);
    protected.no_access.extend(paths.no_access);
    protected
}

/// The guard. Its fields stand in for this computer in a test.
#[derive(Clone)]
pub struct ClineGuard {
    /// The home directory when the launch environment names none.
    pub home: FallbackHome,
    pub image: ClineImageCheck,
    pub environment: Environment,
}

impl Default for ClineGuard {
    fn default() -> Self {
        ClineGuard {
            home: Rc::new(|| os::homedir().map_err(OrreryError::foreign)),
            image: ClineImageCheck::default(),
            environment: daemon_environment(),
        }
    }
}

#[async_trait(?Send)]
impl ProviderGuard for ClineGuard {
    fn id(&self) -> &str {
        "cline"
    }

    fn matches(&self, agent: &AgentSpec) -> bool {
        is_cline_agent(agent)
    }

    async fn prepare(&self, options: OpenSessionOptions) -> Result<OpenSessionOptions> {
        let agent = &options.agent;
        // The environment the host will build: the same secret plan the session uses.
        let plan = plan_session_secrets(&*options.host, agent, options.secrets.as_ref())?;
        let launch = ClineLaunchEnv::of_start(
            agent,
            options.env.as_ref(),
            Some(&plan.deliveries),
            Some(&plan.withheld_env),
            (self.environment)(),
        );
        let ClineLaunchCheck {
            mut problems,
            home,
            config_dir,
        } = cline_launch_problems(agent, &launch, options.host.spec(), &options.cwd, &self.home)?;
        if problems.is_empty() {
            problems.extend(cline_image_problems(&agent.command, &self.image).await);
        }
        let config_dir = match config_dir {
            Some(config_dir) if problems.is_empty() => config_dir,
            _ => return Err(refusal(&agent.id, &problems)),
        };
        let paths = cline_load_paths(&config_dir, &options.cwd, &home);
        Ok(OpenSessionOptions {
            host: Rc::new(ClineHost {
                host: options.host,
                cwd: options.cwd.clone(),
                prepared: PreparedCline {
                    home,
                    config_dir,
                    fallback_home: Rc::clone(&self.home),
                    image: self.image.clone(),
                    environment: Rc::clone(&self.environment),
                },
            }),
            protected_paths: Some(merge_protected(options.protected_paths, paths)),
            ask_permission: options
                .ask_permission
                .map(|ask| bounded_ask(ask, cline_bounded_option_id)),
            ..options
        })
    }

    fn guard(&self, session: Rc<dyn AgentSession>) -> Result<Rc<dyn AgentSession>> {
        guard_grants(session, &CLINE_GRANTS)
    }
}
