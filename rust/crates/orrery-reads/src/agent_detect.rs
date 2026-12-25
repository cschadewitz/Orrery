//! `agents.detect` (#1370): whether an agent's command resolves on this daemon's machine.
//!
//! The caller names presets or configured agents, never a path: the daemon turns each into the
//! command it already knows (a preset's default, or the agent's configured `command`), and an id
//! it does not know refuses the whole call before anything is looked at. No path goes back.
//!
//! A look, never a run. Each command is resolved the way a local agent's would be (an absolute
//! path as given, a bare name through `PATH`, with `PATHEXT` on Windows), the candidate is
//! checked for execute access, followed to its real path, stat'ed, and at most its first eight
//! bytes are read so a Mach-O build for another CPU can be told apart. Nothing is spawned and
//! nothing beyond that header is read, so no credential or configuration of an agent is touched.
//! A relative path resolves against a run's workspace, which a detection has none of, so it is
//! reported `unavailable` rather than guessed.

use orrery_base::node_path::{is_absolute, join};
use orrery_base::{ErrorCode, NodeError, OrreryError, Result, json};
use orrery_protocol::generated::agents::{AgentsDetectParamsPresets as Preset, AgentsDetectResultHost};
use orrery_protocol::{
    AGENT_DETECT_PRESETS, AgentCommandDetection, AgentCommandDetectionState as State, AgentsDetectParams,
    AgentsDetectResult,
};
use orrery_sys::fs::{self, Access, OpenFlags};

/// `path.delimiter`.
pub(crate) const DELIMITER: char = if cfg!(windows) { ';' } else { ':' };
/// What Windows adds to a bare command name when `PATHEXT` is not set.
pub(crate) const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

/// Only a complete, known thin Mach-O header can establish this narrow negative observation.
pub fn mach_o_architecture_mismatch(header: &[u8], platform: &str, arch: &str) -> bool {
    let expected = match arch {
        "arm64" => 0x0100_000c,
        "x64" => 0x0100_0007,
        _ => return false,
    };
    let Some((magic, rest)) = header.split_first_chunk() else {
        return false;
    };
    let Some(cpu) = rest.first_chunk() else { return false };
    if platform != "darwin" || !matches!(u32::from_le_bytes(*magic), 0xfeed_facf | 0xfeed_face) {
        return false;
    }
    u32::from_le_bytes(*cpu) != expected
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectEnvironment {
    pub path: Option<String>,
    pub path_ext: Option<String>,
    /// `process.platform`.
    pub platform: String,
    /// `process.arch`.
    pub arch: String,
}

impl DetectEnvironment {
    /// This process's own.
    pub fn of_process() -> Self {
        DetectEnvironment {
            path: process_var("PATH"),
            path_ext: process_var("PATHEXT"),
            platform: match std::env::consts::OS {
                "macos" => "darwin",
                "windows" => "win32",
                other => other,
            }
            .to_owned(),
            arch: match std::env::consts::ARCH {
                "x86_64" => "x64",
                "aarch64" => "arm64",
                other => other,
            }
            .to_owned(),
        }
    }
}

/// `process.env[name]`.
pub(crate) fn process_var(name: &str) -> Option<String> {
    std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
}

/// Where `command` could be, in lookup order: at most 64 `PATH` entries, each with Windows' extensions.
fn candidates(command: &str, env: &DetectEnvironment) -> Option<Vec<String>> {
    if is_absolute(command) {
        return Some(vec![command.to_owned()]);
    }
    if command.contains(['\\', '/']) {
        return None;
    }
    let mut extensions = vec![""];
    if env.platform == "win32" {
        let configured = env.path_ext.as_deref().unwrap_or(DEFAULT_PATHEXT);
        extensions.extend(configured.split(';').filter(|extension| !extension.is_empty()));
    }
    let dirs = env.path.as_deref().unwrap_or("").split(DELIMITER);
    Some(
        dirs.filter(|dir| !dir.is_empty() && is_absolute(dir))
            .take(64)
            .flat_map(|dir| {
                extensions
                    .iter()
                    .map(move |extension| join(&[dir, &format!("{command}{extension}")]))
            })
            .collect(),
    )
}

/// One candidate: `Found`, `Architecture`, `Missing` (nothing there) or `Unavailable` (could not be read).
async fn inspect(path: &str, env: &DetectEnvironment) -> State {
    look(path, env).await.unwrap_or_else(|error| match error.code {
        "ENOENT" | "ENOTDIR" => State::Missing,
        _ => State::Unavailable,
    })
}

async fn look(path: &str, env: &DetectEnvironment) -> Result<State, NodeError> {
    let wanted = if env.platform == "win32" {
        Access::F_OK
    } else {
        Access::X_OK
    };
    fs::access(path, wanted).await?;
    let real = fs::realpath(path).await?;
    if !fs::lstat(&real).await?.is_file() {
        return Ok(State::Unavailable);
    }
    let file = fs::open(&real, OpenFlags::RDONLY | OpenFlags::NOFOLLOW | OpenFlags::NONBLOCK).await?;
    let state = async {
        if !file.stat().await?.is_file() {
            return Ok(State::Unavailable);
        }
        let header = file.read(8, Some(0)).await?;
        Ok(if header.len() < 4 {
            State::Unavailable
        } else if mach_o_architecture_mismatch(&header, &env.platform, &env.arch) {
            State::Architecture
        } else {
            State::Found
        })
    }
    .await;
    // `finally`: a close that fails is the answer, whatever the look said.
    file.close().await?;
    state
}

/// Look for one command, and where it is. The first usable candidate wins; a candidate that could not
/// be read keeps it `Unavailable`.
pub async fn detect_agent_command(command: &str, env: &DetectEnvironment) -> (State, Option<String>) {
    let paths = if command.is_empty() {
        None
    } else {
        candidates(command, env)
    };
    let Some(paths) = paths else {
        return (State::Unavailable, None);
    };
    let mut state = State::Missing;
    for path in paths {
        match inspect(&path, env).await {
            found @ (State::Found | State::Architecture) => return (found, Some(path)),
            State::Unavailable => state = State::Unavailable,
            _ => {}
        }
    }
    (state, None)
}

/// A configured agent as the registry knows it: its command, whether it runs here, its literal `env.PATH`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectableAgent {
    pub command: String,
    pub local: bool,
    pub path: Option<String>,
}

enum Target {
    Preset(Preset),
    Agent(String, DetectableAgent),
}

/// Every id resolved to what the daemon already knows, or the call is refused before any look.
fn targets(params: &AgentsDetectParams, agent: &dyn Fn(&str) -> Option<DetectableAgent>) -> Result<Vec<Target>> {
    let presets = match (&params.presets, &params.agents) {
        (Some(presets), _) => presets.as_slice(),
        (None, Some(_)) => &[],
        (None, None) => Preset::ALL,
    };
    let ids = params.agents.as_deref().unwrap_or(&[]);
    let mut known = Vec::with_capacity(ids.len());
    let mut unknown = Vec::new();
    for id in ids {
        match agent(id) {
            Some(agent) => known.push(Target::Agent(id.clone(), agent)),
            None => unknown.push(id.as_str()),
        }
    }
    if !unknown.is_empty() {
        let named: Vec<String> = unknown.iter().map(|id| format!("'{id}'")).collect();
        return Err(OrreryError::new(
            ErrorCode::AgentNotFound,
            format!(
                "agents.detect looks only for configured agents; not configured: {}",
                named.join(", ")
            ),
        )
        .with_details(json!({ "agents": unknown })));
    }
    Ok(presets.iter().copied().map(Target::Preset).chain(known).collect())
}

fn preset_command(preset: Preset) -> &'static str {
    match preset {
        Preset::Claude => AGENT_DETECT_PRESETS.claude,
        Preset::Codex => AGENT_DETECT_PRESETS.codex,
        Preset::Gemini => AGENT_DETECT_PRESETS.gemini,
        Preset::Pi => AGENT_DETECT_PRESETS.pi,
        Preset::Copilot => AGENT_DETECT_PRESETS.copilot,
        Preset::Cline => AGENT_DETECT_PRESETS.cline,
        Preset::Opencode => AGENT_DETECT_PRESETS.opencode,
    }
}

/// `now` is the wall clock, in milliseconds.
pub async fn detect_agent_commands(
    params: &AgentsDetectParams,
    agent: impl Fn(&str) -> Option<DetectableAgent>,
    env: &DetectEnvironment,
    now: impl Fn() -> i64,
) -> Result<AgentsDetectResult> {
    let mut commands = Vec::new();
    // One after another: at most 39 commands, and a look-up is a handful of stats each.
    for target in targets(params, &agent)? {
        commands.push(match target {
            Target::Preset(preset) => AgentCommandDetection {
                preset: Some(preset),
                ..AgentCommandDetection::new(detect_agent_command(preset_command(preset), env).await.0)
            },
            Target::Agent(id, agent) => {
                let state = if !agent.local {
                    State::Remote
                } else if let Some(path) = agent.path {
                    let own = DetectEnvironment {
                        path: Some(path),
                        ..env.clone()
                    };
                    detect_agent_command(&agent.command, &own).await.0
                } else {
                    detect_agent_command(&agent.command, env).await.0
                };
                AgentCommandDetection {
                    agent_id: Some(id),
                    ..AgentCommandDetection::new(state)
                }
            }
        });
    }
    Ok(AgentsDetectResult {
        host: AgentsDetectResultHost {
            platform: env.platform.clone(),
            arch: env.arch.clone(),
        },
        commands,
        as_of: orrery_base::iso_from_ms(now()),
    })
}
