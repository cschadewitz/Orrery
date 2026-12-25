//! OpenCode over its own ACP server (`opencode acp`, #710).
//!
//! Orrery talks to OpenCode through the generic ACP session like any other agent. This module holds
//! only what is specific to OpenCode, and each check closes a route by which OpenCode would
//! otherwise run tools that Orrery's policy never sees, or run a build Orrery has not looked at.
//! The routes come from the source review in `docs/preparation/opencode-acp-710/` and the
//! installed-binary acceptance (`opencode-acceptance.yml`); `docs/agent-support.md` has the matrix.
//!
//! - **Exact build.** The configured executable is hashed before every session (cached by file
//!   identity) and must be the OpenCode 1.19.4 image published for this platform. Only the
//!   platforms the acceptance suite runs on are admitted. Another version, a wrapper script or a
//!   package runner is refused: OpenCode's permission behaviour is a property of one build.
//! - **Isolated profile.** OpenCode merges up to ten configuration layers, several of which
//!   (the user's `~/.opencode`, project `opencode.json`, plugins) can grant tools or run code
//!   without an ask. The launch must point `HOME`, `XDG_CONFIG_HOME` and `OPENCODE_CONFIG` at a
//!   profile of its own, turn off project config, plugins and auto-update, and pin the native
//!   permission set (`OPENCODE_PERMISSION`, the last layer) to the reviewed shape: nothing
//!   natively allowed, and subagents, web fetch and search and out-of-directory access denied.
//!   A machine-wide managed configuration, which Orrery cannot override, refuses the launch.
//! - **Subagents.** OpenCode reports a subagent launch as kind `think`, which Orrery's #140
//!   defaults would allow, and in 1.19.4 never forwards a subagent's own asks. The agent's Orrery
//!   policy must deny it too.
//! - **MCP.** OpenCode registers a client's MCP servers for every session in the process, so an
//!   agent that passes any is refused.
//! - **"Always" answers.** OpenCode's "Always allow" approves every edit, or every command with
//!   the same prefix, in the whole directory for the life of the process, and outranks a
//!   configured deny. Orrery answers with "Allow once" instead, so the next call is asked again
//!   and decided by Orrery's own policy, which keeps its own exact "always" rules.
//! - **Slash commands and modes.** A prompt whose text starts with `/` runs one of OpenCode's
//!   commands rather than a prompt; Orrery does not send one. Switching the session to another
//!   agent ("mode") changes the native permission set, so Orrery keeps the reviewed `build` agent.
//!
//! What stays outside, because OpenCode never asks or Orrery cannot see it: shell children (one ask
//! per parsed command, then unmediated), the duplicate native write behind an `fs/write_text_file`
//! mirror, the truncation directory OpenCode always appends as allowed, the unauthenticated
//! loopback HTTP server and the daemon environment every child inherits. See the matrix.
//!
//! - this module: the build, the launch profile and the guard;
//! - `config`: OpenCode's own configuration file and its permission rules;
//! - `profile`: what the profile's directories may hold, and who may change them.

mod config;
mod profile;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::node_path;
use orrery_base::{ErrorCode, LocalBoxFuture, OrreryError, Result, json, spawn};
use orrery_contracts::acp::{ContentBlock, PermissionOptionKind, RequestPermissionRequest, ToolCallUpdate};
use orrery_contracts::agents::{
    AgentSession, ConfigOptionValue, OpenSessionOptions, PromptInput, PromptOptions, SessionLayer, SpawnAgentOptions,
    TurnResult, configured_permissions,
};
use orrery_guards::permissions::decide_permission;
use orrery_guards::secrets::plan_session_secrets;
use orrery_js::{regexp, string};
use orrery_model::permission::effective_permission_policy;
use orrery_model::permission_types::PermissionDecision;
use orrery_model::secrets::literal_env;
use orrery_model::{AgentSpec, AgentType, EnvValue, HostSpec, SessionConfigOption};
use orrery_sys::fs::{self, Access};

use super::grants::current_value;
use super::guard::ProviderGuard;
use super::launch::{
    CheckedHost, Environment, FileDigest, Variables, bounded_ask, daemon_environment, delivered, inherited, is_local,
    is_package_runner, node_arch, node_platform, others_can_write, program_name, sha256_digest,
};

pub use config::{OpenCodeRule, open_code_config_problems, open_code_denial_gaps, open_code_rules};
pub use profile::{open_code_path_custody_problems, open_code_profile_dir_problems};

/// The OpenCode release Orrery has reviewed and run its acceptance suite against.
pub const OPENCODE_VERIFIED_VERSION: &str = "1.19.4";

/// One platform's OpenCode executable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenCodeImage {
    pub platform: &'static str,
    pub sha256: &'static str,
    pub admitted: bool,
}

/// SHA-256 of `bin/opencode` in each platform package of OpenCode 1.19.4 (`opencode-<platform>`
/// on npm, tarball integrity in `docs/preparation/opencode-acp-710/source-pins.json`). Only the
/// platforms whose image the acceptance workflow runs are admitted; the others are recorded so
/// the matrix can say which build it means, and are refused.
pub const OPENCODE_IMAGES: &[OpenCodeImage] = &[
    OpenCodeImage {
        platform: "linux-x64",
        sha256: "538fcb1b6408c8d4608822acee19f7ff5b3a3eb3383c0633c4f06170857312a7",
        admitted: true,
    },
    OpenCodeImage {
        platform: "darwin-arm64",
        sha256: "417af53923f3d529759ab85ce3e8dd09116f742efcd332de591d2da6ebae696b",
        admitted: true,
    },
    OpenCodeImage {
        platform: "linux-arm64",
        sha256: "eba0da50d9cc22f2dd062c32e0e7e58d7ece301aa50aabdad1e9dba4ffbf25b4",
        admitted: false,
    },
    OpenCodeImage {
        platform: "darwin-x64",
        sha256: "6d6a980039553a6b4efe2221fdbd5e8945abf3c2365d97fcab097713a327228f",
        admitted: false,
    },
];

/// Native permissions that must be `deny`: each one runs something Orrery cannot follow.
pub const OPENCODE_REQUIRED_DENIES: &[&str] = &["task", "webfetch", "websearch", "external_directory"];

/// Launch flags Orrery knows the effect of. Anything else is refused.
const VALUE_FLAGS: &[&str] = &["--hostname", "--port", "--log-level"];
const BARE_FLAGS: &[&str] = &["--pure", "--print-logs"];
/// Variables whose behaviour has not been reviewed and that can change what runs.
const UNREVIEWED_VARIABLES: &[&str] = &[
    "OPENCODE_EXPERIMENTAL",
    "OPENCODE_EXPERIMENTAL_WORKSPACES",
    "OPENCODE_EXPERIMENTAL_REFERENCES",
    "OPENCODE_PLUGIN_META_FILE",
    "OPENCODE_FAKE_VCS",
];
/// With [`UNREVIEWED_VARIABLES`], every variable whose value the guard checks; none may come from a
/// secret.
const CONTROL_VARIABLES: &[&str] = &[
    "OPENCODE_DISABLE_PROJECT_CONFIG",
    "OPENCODE_PURE",
    "OPENCODE_DISABLE_AUTOUPDATE",
    "OPENCODE_CONFIG_DIR",
    "OPENCODE_CONFIG_CONTENT",
    "HOME",
    "XDG_CONFIG_HOME",
    "OPENCODE_CONFIG",
    "OPENCODE_PERMISSION",
];
/// Machine-wide configuration directories OpenCode reads after every layer Orrery controls.
pub const OPENCODE_MANAGED_DIRS: &[(&str, &[&str])] = &[
    ("linux", &["/etc/opencode"]),
    (
        "darwin",
        &[
            "/Library/Application Support/opencode",
            "/Library/Managed Preferences/ai.opencode.managed.plist",
        ],
    ),
];

/// The reviewed native agent; another one brings its own permission set.
const REVIEWED_MODE: &str = "build";

/// OpenCode's executable is `opencode`, started with the `acp` subcommand first.
pub fn is_open_code_agent(agent: &AgentSpec) -> bool {
    if agent.r#type == AgentType::OrreryDaemon {
        return false;
    }
    let name = program_name(&agent.command);
    if name == "opencode" {
        return true;
    }
    // A package runner that would fetch OpenCode at launch is OpenCode too, and is refused below.
    (is_package_runner(&name) || name == "bun")
        && agent
            .args
            .iter()
            .any(|arg| regexp!(r"^(opencode-ai|@opencode\/cli|opencode-[a-z]+-[a-z0-9]+)(@|$)").test(arg))
}

fn flag_problems(args: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    if args.first().is_none_or(|first| first != "acp") {
        problems.push("args: start with the acp subcommand (`opencode acp`)".to_owned());
    }
    let mut seen: HashMap<&str, Option<&str>> = HashMap::new();
    let mut rest = args.iter().skip(1);
    while let Some(arg) = rest.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if !name.is_empty() => (name, Some(value)),
            _ => (arg.as_str(), None),
        };
        if BARE_FLAGS.contains(&name) && !arg.contains('=') {
            seen.insert(name, None);
        } else if VALUE_FLAGS.contains(&name) {
            match inline.or_else(|| rest.next().map(String::as_str)) {
                Some(value) => drop(seen.insert(name, Some(value))),
                None => problems.push(format!("args: {name} needs a value")),
            }
        } else {
            problems.push(format!("args: {arg} is not supported"));
        }
    }
    if !seen.contains_key("--pure") {
        problems.push("args: --pure is missing (it keeps external plugins out)".to_owned());
    }
    if seen.get("--hostname") != Some(&Some("127.0.0.1")) {
        problems.push(
            "args: --hostname 127.0.0.1 is missing (OpenCode's internal server must stay on loopback)".to_owned(),
        );
    }
    if seen.get("--port") != Some(&Some("0")) {
        problems.push("args: --port 0 is missing (a random port for the internal server)".to_owned());
    }
    problems
}

/// One launch of OpenCode, as its host would start it.
pub struct OpenCodeLaunch<'a> {
    /// The agent as the host gets it: its literal env with the session's overlay.
    pub agent: &'a AgentSpec,
    /// The daemon's own environment, less what Orrery withholds for secrets.
    pub ambient: &'a Variables,
    pub local: bool,
    /// `process.platform` and `process.arch`.
    pub platform: &'a str,
    pub arch: &'a str,
    /// The names a secret delivery fills last.
    pub from_secrets: &'a HashSet<String>,
}

/// What is wrong with this launch profile, as the host would start it: the agent's `env` over
/// `ambient`. It says nothing about the executable or the config file's contents, which are
/// read separately. Messages name variables, never values.
pub fn open_code_profile_problems(launch: &OpenCodeLaunch<'_>) -> Vec<String> {
    let OpenCodeLaunch {
        agent,
        local,
        platform,
        arch,
        ..
    } = *launch;
    let mut problems = Vec::new();
    if program_name(&agent.command) != "opencode" {
        problems.push(
            "command: start the verified opencode executable itself (an absolute path), not a package runner or wrapper"
                .to_owned(),
        );
    } else if !node_path::is_absolute(&agent.command) {
        problems
            .push("command: give the opencode executable as an absolute path, so PATH order cannot swap it".to_owned());
    }
    if !local {
        problems.push(
            "host: OpenCode is supported on this computer only; its files on another host cannot be checked".to_owned(),
        );
    }
    let target = format!("{platform}-{arch}");
    let mut admitted = OPENCODE_IMAGES.iter().filter(|image| image.admitted);
    if !admitted.clone().any(|image| image.platform == target) {
        let names: Vec<_> = admitted.by_ref().map(|image| image.platform).collect();
        problems.push(format!(
            "platform: OpenCode is supported on {} only, not {target}",
            names.join(" and ")
        ));
    }
    problems.extend(flag_problems(&agent.args));
    if !agent.mcp_servers.is_empty() {
        problems.push(
            "mcpServers: OpenCode shares a client's MCP servers with every session in the process; pass none"
                .to_owned(),
        );
    }
    problems.extend(variable_problems(launch));
    problems
}

fn variable_problems(launch: &OpenCodeLaunch<'_>) -> Vec<String> {
    let OpenCodeLaunch {
        agent,
        ambient,
        from_secrets,
        ..
    } = *launch;
    let mut problems = Vec::new();
    // A control variable filled from a secret gets its value only at launch, after every check,
    // and that value would override the one checked here; it must be written out.
    for variable in CONTROL_VARIABLES.iter().chain(UNREVIEWED_VARIABLES) {
        let referred = matches!(agent.env.get(*variable), Some(EnvValue::SecretRef(_)));
        if referred || from_secrets.contains(*variable) {
            problems.push(format!(
                "env: {variable} comes from a secret, so Orrery cannot check it; write it out"
            ));
        }
    }
    let literal = literal_env(&agent.env);
    let effective = |name: &str| {
        literal
            .get(name)
            .or_else(|| ambient.get(name))
            .map_or("", String::as_str)
    };
    for variable in [
        "OPENCODE_DISABLE_PROJECT_CONFIG",
        "OPENCODE_PURE",
        "OPENCODE_DISABLE_AUTOUPDATE",
    ] {
        let value = string::trim(effective(variable)).to_lowercase();
        if value != "1" && value != "true" {
            problems.push(format!("env: set {variable} to \"1\""));
        }
    }
    for variable in ["OPENCODE_CONFIG_DIR", "OPENCODE_CONFIG_CONTENT"] {
        if !effective(variable).is_empty() {
            problems.push(format!(
                "env: {variable} must be empty (it adds a configuration layer Orrery has not reviewed)"
            ));
        }
    }
    for variable in UNREVIEWED_VARIABLES {
        if !effective(variable).is_empty() {
            problems.push(format!("env: {variable} is not supported"));
        }
    }
    for variable in PROFILE_PATHS {
        let value = literal.get(*variable).map_or("", String::as_str);
        if !node_path::is_absolute(value) {
            problems.push(format!(
                "env: set {variable} in the agent's env to an absolute path of the OpenCode profile's own, so the \
                 person's own OpenCode settings are not read"
            ));
        } else if value != node_path::resolve(&[value]) {
            // The path Orrery inspects is the exact spelling OpenCode receives: no `.`, `..`, `//` or
            // trailing `/` that another resolution could read differently.
            problems.push(format!(
                "env: {variable} must be written in canonical form (no \".\", \"..\", \"//\" or trailing \"/\")"
            ));
        }
    }
    if !literal.contains_key(PERMISSION) {
        problems.push(
            "env: set OPENCODE_PERMISSION in the agent's env (the last configuration layer OpenCode applies)"
                .to_owned(),
        );
    }
    problems
}

/// The Orrery policy must deny OpenCode's subagent launch, which the #140 defaults would allow.
pub fn open_code_policy_problems(agent: &AgentSpec) -> Vec<String> {
    let policy = effective_permission_policy(&configured_permissions(agent), &[]);
    let launch = ToolCallUpdate::new("preflight").with_title("task").with_kind("think");
    match decide_permission(&policy, &(&launch).into(), None) {
        PermissionDecision::Deny => Vec::new(),
        PermissionDecision::Allow | PermissionDecision::Ask => vec![
            "permissions: deny OpenCode's subagent launch, for example `{ match: { kind: think, titlePattern: \
             \"^task$\" }, decision: deny }`"
                .to_owned(),
        ],
    }
}

thread_local! {
    /// Digests already taken, by real path and file identity (device, inode, size, times).
    static DIGESTS: RefCell<HashMap<String, String>> = RefCell::default();
}

/// Machine-wide configuration found on a platform.
pub type ManagedConfig = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Vec<String>>>;

async fn managed_config_present(platform: String) -> Vec<String> {
    let dirs = OPENCODE_MANAGED_DIRS
        .iter()
        .find(|(name, _)| *name == platform)
        .map_or(&[][..], |(_, dirs)| *dirs);
    let mut found = Vec::new();
    for path in dirs {
        // Absent, as required, when it cannot be reached.
        if fs::access(path, Access::F_OK).await.is_ok() {
            found.push((*path).to_owned());
        }
    }
    found
}

/// The joined text of a prompt, as OpenCode reads it to look for a command.
pub fn open_code_slash_command(input: &PromptInput) -> bool {
    let slash = |text: &str| string::trim(text).starts_with('/');
    match input {
        PromptInput::Text(text) => slash(text),
        PromptInput::Blocks(blocks) => slash(&blocks.iter().filter_map(ContentBlock::as_text).collect::<String>()),
    }
}

/// Only one-time answers reach OpenCode. "Always allow" becomes "Allow once" and "Always
/// reject" becomes "Reject once"; when the one-time option is not offered, or the answer is
/// not one of the request's options, nothing is chosen and the ask is cancelled rather than
/// answered with a persistent response.
pub fn open_code_bounded_answer(request: &RequestPermissionRequest, chosen: Option<&str>) -> Option<String> {
    let chosen = chosen?;
    let option = request.options.iter().find(|option| option.option_id == chosen)?;
    let once = match option.kind {
        PermissionOptionKind::AllowOnce | PermissionOptionKind::RejectOnce => return Some(chosen.to_owned()),
        PermissionOptionKind::AllowAlways => PermissionOptionKind::AllowOnce,
        PermissionOptionKind::RejectAlways => PermissionOptionKind::RejectOnce,
    };
    request
        .options
        .iter()
        .find(|option| option.kind == once)
        .map(|option| option.option_id.clone())
}

/// The mode a session is in, when that is not the reviewed one.
fn off_mode(session: &dyn AgentSession) -> Option<String> {
    let options = session.config_options();
    let mode = current_value(options.iter().find(|option| option.id() == "mode")?).to_js_string();
    (mode != REVIEWED_MODE).then_some(mode)
}

/// The session half: slash commands and the native agent ("mode").
struct GuardedOpenCode {
    session: Rc<dyn AgentSession>,
}

#[async_trait(?Send)]
impl SessionLayer for GuardedOpenCode {
    fn inner(&self) -> &Rc<dyn AgentSession> {
        &self.session
    }

    async fn prompt(&self, input: PromptInput, options: PromptOptions) -> Result<TurnResult> {
        let agent_id = self.session.agent_id();
        if open_code_slash_command(&input) {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                "OpenCode runs a prompt that starts with '/' as one of its own commands; Orrery does not send one. \
                 Reword the prompt so it does not start with '/'.",
            )
            .with_details(json!({ "agentId": agent_id })));
        }
        if let Some(mode) = off_mode(&*self.session) {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                format!("OpenCode session is in mode '{mode}', not '{REVIEWED_MODE}'."),
            )
            .with_details(json!({ "agentId": agent_id, "mode": mode })));
        }
        self.session.prompt(input, options).await
    }

    async fn set_config_option(&self, config_id: &str, value: ConfigOptionValue) -> Result<Vec<SessionConfigOption>> {
        if config_id == "mode" && value != ConfigOptionValue::Choice(REVIEWED_MODE.to_owned()) {
            return Err(OrreryError::new(
                ErrorCode::NotSupported,
                format!(
                    "Orrery does not switch OpenCode to mode '{}': another agent brings its own native permissions.",
                    value.to_js_string()
                ),
            )
            .with_details(json!({ "agentId": self.session.agent_id(), "configId": config_id })));
        }
        self.session.set_config_option(config_id, value).await
    }
}

/// The variables whose paths make up an OpenCode profile.
const PROFILE_PATHS: &[&str] = &["HOME", "XDG_CONFIG_HOME", CONFIG];
const CONFIG: &str = "OPENCODE_CONFIG";
const PERMISSION: &str = "OPENCODE_PERMISSION";
/// What a start must have the same as the launch that was checked.
const CHECKED_PATHS: &[&str] = &["HOME", "XDG_CONFIG_HOME", CONFIG, PERMISSION];

fn refusal(agent_id: &str, problems: &[String]) -> OrreryError {
    OrreryError::new(
        ErrorCode::ConfigInvalid,
        format!("OpenCode agent '{agent_id}' cannot start: {}.", problems.join("; ")),
    )
    .with_details(json!({ "agentId": agent_id, "problems": problems }))
}

/// `agent` with the session's own env over it: the host lays one over the other, so both are checked
/// as one.
fn launched(agent: &AgentSpec, env: Option<&Variables>) -> AgentSpec {
    let mut agent = agent.clone();
    let overlay = env.into_iter().flatten();
    agent
        .env
        .extend(overlay.map(|(name, value)| (name.clone(), EnvValue::String(value.clone()))));
    agent
}

/// The paths and directory a launch was checked for; the start must use the same ones.
struct CheckedLaunch {
    cwd: String,
    env: Variables,
}

/// The guard. Its fields stand in for this computer in a test.
#[derive(Clone)]
pub struct OpenCodeGuard {
    pub digest: FileDigest,
    /// `process.platform` and `process.arch`.
    pub platform: String,
    pub arch: String,
    /// Finds a machine-wide configuration.
    pub managed_config: ManagedConfig,
    /// The daemon's environment, which a local agent inherits.
    pub environment: Environment,
}

impl Default for OpenCodeGuard {
    fn default() -> Self {
        OpenCodeGuard {
            digest: sha256_digest(),
            platform: node_platform().to_owned(),
            arch: node_arch().to_owned(),
            managed_config: Rc::new(|platform| Box::pin(managed_config_present(platform))),
            environment: daemon_environment(),
        }
    }
}

impl OpenCodeGuard {
    /// Every launch check, on one launch. Each group is looked at only when the ones before it found
    /// nothing.
    async fn launch_problems(
        &self,
        launched: &AgentSpec,
        withheld: Option<&[String]>,
        from_secrets: &HashSet<String>,
        host: &HostSpec,
    ) -> Vec<String> {
        let mut problems = open_code_profile_problems(&OpenCodeLaunch {
            agent: launched,
            ambient: &inherited((self.environment)(), withheld),
            local: is_local(host),
            platform: &self.platform,
            arch: &self.arch,
            from_secrets,
        });
        problems.extend(open_code_policy_problems(launched));
        if !problems.is_empty() {
            return problems;
        }
        let env = literal_env(&launched.env);
        for name in PROFILE_PATHS {
            let path = env.get(*name).map_or("", String::as_str);
            problems.extend(open_code_path_custody_problems(path, name).await);
        }
        if problems.is_empty() {
            problems = profile::config_file_problems(&env).await;
        }
        if problems.is_empty() {
            problems = open_code_profile_dir_problems(&env).await;
        }
        if problems.is_empty() {
            let managed = (self.managed_config)(self.platform.clone()).await;
            problems = managed
                .iter()
                .map(|path| {
                    format!("machine: {path} holds a managed OpenCode configuration that Orrery cannot override")
                })
                .collect();
        }
        problems
    }

    async fn check_image(&self, agent: &AgentSpec) -> Result<()> {
        let id = &agent.id;
        let target = format!("{}-{}", self.platform, self.arch);
        let failed = |code, message: String| OrreryError::new(code, message).with_details(json!({ "agentId": id }));
        let unreadable = || {
            failed(
                ErrorCode::AgentTransport,
                format!("OpenCode agent '{id}': the executable cannot be read."),
            )
        };
        let path = fs::realpath(&agent.command).await.map_err(|_| unreadable())?;
        let info = fs::stat(&path).await.map_err(|_| unreadable())?;
        if !info.is_file() {
            return Err(unreadable());
        }
        if !cfg!(windows) && others_can_write(&info) {
            return Err(failed(
                ErrorCode::ConfigInvalid,
                format!("OpenCode agent '{id}': the executable is writable by other users; make it read-only to them."),
            ));
        }
        let key = format!(
            "{path}\0{}\0{}\0{}\0{}\0{}",
            info.dev, info.ino, info.size, info.mtime_ns, info.ctime_ns
        );
        let known = DIGESTS.with_borrow(|digests| digests.get(&key).cloned());
        let actual = match known {
            Some(actual) => actual,
            None => {
                let actual = (self.digest)(path).await?;
                DIGESTS.with_borrow_mut(|digests| digests.insert(key, actual.clone()));
                actual
            }
        };
        let verified = OPENCODE_IMAGES
            .iter()
            .any(|image| image.platform == target && image.sha256 == actual);
        if verified {
            return Ok(());
        }
        Err(OrreryError::new(
            ErrorCode::NotSupported,
            format!(
                "Agent '{id}' is not the OpenCode {OPENCODE_VERIFIED_VERSION} build Orrery verified for {target}. \
                 Install that exact build (docs/agent-support.md) and keep auto-update off."
            ),
        )
        .with_details(json!({ "agentId": id, "verified": OPENCODE_VERIFIED_VERSION })))
    }

    /// The launch checked again at the actual start, on what the host is about to give OpenCode:
    /// the daemon environment less `withheld_env`, the agent's literal env, the start's own `env`,
    /// and the names its secret deliveries fill last. A start whose directory or profile paths
    /// differ from the ones `prepare` checked is refused, and so is the image if it changed since.
    async fn check_start(
        &self,
        host: &HostSpec,
        checked: &CheckedLaunch,
        agent: &AgentSpec,
        start: &SpawnAgentOptions,
    ) -> Result<()> {
        let launched = launched(agent, start.env.as_ref());
        let from_secrets = delivered(start.secrets.as_deref());
        let mut problems = self
            .launch_problems(&launched, start.withheld_env.as_deref(), &from_secrets, host)
            .await;
        let env = literal_env(&launched.env);
        for name in CHECKED_PATHS {
            if env.get(*name) != checked.env.get(*name) {
                problems.push(format!("env: {name} changed between Orrery's check and the start"));
            }
        }
        if node_path::resolve(&[&start.cwd]) != node_path::resolve(&[&checked.cwd]) {
            problems.push("cwd: the directory changed between Orrery's check and the start".to_owned());
        }
        if !problems.is_empty() {
            return Err(refusal(&agent.id, &problems));
        }
        self.check_image(&launched).await
    }
}

#[async_trait(?Send)]
impl ProviderGuard for OpenCodeGuard {
    fn id(&self) -> &str {
        "opencode"
    }

    fn matches(&self, agent: &AgentSpec) -> bool {
        is_open_code_agent(agent)
    }

    async fn prepare(&self, options: OpenSessionOptions) -> Result<OpenSessionOptions> {
        let agent = &options.agent;
        let host = Rc::clone(&options.host);
        // Exactly what the host will withhold from the process and fill from secrets (#336).
        let plan = plan_session_secrets(&*host, agent, options.secrets.as_ref())?;
        let launched = launched(agent, options.env.as_ref());
        let problems = self
            .launch_problems(
                &launched,
                Some(&plan.withheld_env),
                &delivered(Some(&plan.deliveries)),
                host.spec(),
            )
            .await;
        if !problems.is_empty() {
            return Err(refusal(&agent.id, &problems));
        }
        self.check_image(agent).await?;
        let checked = Rc::new(CheckedLaunch {
            cwd: options.cwd.clone(),
            env: literal_env(&launched.env),
        });
        let (guard, spec) = (self.clone(), host.spec().clone());
        let checked = CheckedHost {
            host,
            check: Box::new(move |agent, start| {
                let (guard, spec, checked) = (guard.clone(), spec.clone(), Rc::clone(&checked));
                Box::pin(async move { guard.check_start(&spec, &checked, &agent, &start).await })
            }),
        };
        Ok(OpenSessionOptions {
            host: Rc::new(checked),
            ask_permission: options
                .ask_permission
                .map(|ask| bounded_ask(ask, open_code_bounded_answer)),
            ..options
        })
    }

    fn guard(&self, session: Rc<dyn AgentSession>) -> Result<Rc<dyn AgentSession>> {
        if let Some(mode) = off_mode(&*session) {
            let refused = OrreryError::new(
                ErrorCode::NotSupported,
                format!(
                    "OpenCode session opened in mode '{mode}'; Orrery runs only the reviewed '{REVIEWED_MODE}' agent. \
                     Set default_agent to \"build\"."
                ),
            )
            .with_details(json!({ "agentId": session.agent_id(), "mode": mode }));
            spawn(async move { drop(session.close().await) });
            return Err(refused);
        }
        Ok(Rc::new(GuardedOpenCode { session }))
    }
}
