//! The opt-in route for Orrery's gate in Codex's executor path (#1026): `codexExecGate:
//! experimental` on an agent. On this route Codex is to run every command, patch and file
//! request through Orrery's gate into an executor in namespaces Orrery makes and checks, with
//! nothing to fall back to.
//!
//! **This step wires none of that into a session, and refuses every session that asks for the
//! route.** It decides, before the agent starts, whether a session could take the route at all,
//! and names every reason it cannot. The reasons, in the order they are found:
//!
//! - **The layout.** Orrery's config directory, its store, the permission sidecar inside it and a
//!   config file loaded from elsewhere (`--config`) are all outside every directory the agent
//!   may write (the workspace and any additional directory), and no such directory is inside
//!   them. Each is compared by its resolved path, links followed. The default layout, where the
//!   config directory is the workspace, is refused, with the setting that fixes it. A single
//!   file in a directory a command can write cannot be kept from that command: it can be
//!   replaced by a rename, or the directory above it moved aside. So the protection is the
//!   whole directory, kept apart.
//! - **The host.** Linux on x64 (the closed executor's filter is x64 only), a bubblewrap and an
//!   `unshare` the system installed (root's, not writable by anyone else, not set-user-ID), and
//!   no host-wide Codex configuration: `/etc/codex` holds files that sit above or below the
//!   settings Orrery would give Codex (a managed config that overrides them, requirements that
//!   constrain them, a system config). A host with any of it is administrator-configured, which
//!   is a separate configuration with its own evidence, not this one.
//! - **The closed executor**, as it stands: what it still cannot close or show
//!   ([`CODEX_EXEC_NOT_CLOSED`]: a named pipe is still reached, what a command leaves in its
//!   writable directories stays, and the filter in place is not read back). These are stated, not
//!   probed: admission makes no executor. Whether a host lets Orrery make the closed executor at
//!   all is a separate, explicit probe (`tools/codex-exec-host-probe.mjs`), not part of a
//!   session's admission.
//! - **The wiring**, which is not there yet: Orrery does not start Codex on this route.
//!
//! So the answer is always a refusal, with the reasons. Nothing falls back to the hook or to a
//! session without the gate: an agent that asks for this route runs on it or not at all. Where
//! Orrery launches an ACP agent, the route is refused outright as well, with session metadata or
//! without: metadata is not an admission, and nothing admits yet.
//!
//! The gate and the closed executor themselves are not ported: nothing in the daemon reaches them.

use orrery_base::node_path::{SEP, dirname, is_absolute, relative, resolve};
use orrery_base::{ErrorCode, OrreryError};
use orrery_model::{AgentSpec, AgentSpecCodexExecGate};
use orrery_sys::fs::sync::{lstat, readdir, realpath_native, stat};
use orrery_sys::os::{ARCH, PLATFORM};
use serde_json::json;

use crate::codex_exec_isolation::{CODEX_EXEC_NOT_CLOSED, system_bubblewrap, system_unshare};

/// Whether the agent asks for the gate route.
pub fn codex_exec_gate_requested(agent: &AgentSpec) -> bool {
    match agent.codex_exec_gate {
        Some(AgentSpecCodexExecGate::Experimental) => true,
        Some(AgentSpecCodexExecGate::Off) | None => false,
    }
}

/// Where an agent that asks for the gate route would be started without it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatelessStart {
    /// Orrery launches an ACP agent.
    Launch,
    /// The agent is a remote daemon's.
    RemoteDelegation,
}

/// The refusal for `codexExecGate` where Orrery launches an ACP agent, whatever session metadata it
/// is given, and on a remote daemon (delegation). The session factory refuses first, with every
/// reason; this is the boundary under it, so that nothing reaches a launch.
pub fn codex_exec_gate_refused(agent: &AgentSpec, at: GatelessStart) -> Option<OrreryError> {
    if !codex_exec_gate_requested(agent) {
        return None;
    }
    let why = match at {
        GatelessStart::RemoteDelegation => {
            "it is an orrery-daemon agent, and the gate route applies to agents Orrery starts itself"
        }
        GatelessStart::Launch => {
            "Orrery does not launch Codex on this route yet (#1026); the session factory names every reason"
        }
    };
    let id = &agent.id;
    let message = format!(
        "agent {id} has codexExecGate: experimental, but {why}. Orrery refuses the session rather than run \
         Codex without its gate; remove codexExecGate to run the agent without it."
    );
    Some(OrreryError::new(ErrorCode::NotSupported, message).with_details(json!({ "agentId": id })))
}

/// Where Orrery's own files are, and the directories the agent may write.
#[derive(Clone, Debug, Default)]
pub struct CodexExecGateLayout {
    pub config_dir: String,
    /// Absolute, or relative to `config_dir`.
    pub store_dir: String,
    /// The config file that was loaded, when `--config` put it outside `config_dir`.
    pub config_file: Option<String>,
    /// The session's workspace.
    pub workspace: String,
    /// More directories the agent may write.
    pub additional_directories: Vec<String>,
}

/// `path` is `root` or inside it, component by component (`/a/work2` is not inside `/a/work`, and
/// `/a/..x` is inside `/a`). Both resolved.
fn within(path: &str, root: &str) -> bool {
    let rel = relative(root, path);
    if rel.is_empty() {
        return true;
    }
    !is_absolute(&rel) && rel.split(SEP).next() != Some("..")
}

/// What in the layout keeps a session off the gate route: one sentence per conflict, empty
/// when there is none. Every path is compared resolved, links followed; a path that does not
/// resolve is a reason too, since what it would come to name is not known.
pub fn codex_exec_gate_layout_problems(layout: &CodexExecGateLayout) -> Vec<String> {
    let mut problems = Vec::new();
    let mut resolved = |what: &str, path: &str| {
        let found = realpath_native(resolve(&[path]));
        found
            .map_err(|error| problems.push(format!("{what} {path} cannot be resolved ({})", error.code)))
            .ok()
    };
    let config_dir = resolve(&[&layout.config_dir]);
    let store = resolve(&[&config_dir, &layout.store_dir]);
    let mut orrery = vec![
        (
            "Orrery's config directory",
            resolved("Orrery's config directory", &config_dir),
        ),
        ("Orrery's store", resolved("Orrery's store", &store)),
    ];
    if let Some(config_file) = &layout.config_file {
        // Both where the file is named and where it leads: a link kept apart can lead into a
        // directory the agent may write, and a file kept apart can sit in one by a link above it.
        let named = resolve(&[config_file]);
        let link_dir = resolved("the config file's directory", dirname(&named));
        let file = resolved("the config file Orrery loaded", &named);
        let target_dir = file.map(|file| dirname(&file).to_owned());
        let leads_elsewhere = target_dir.is_some() && target_dir != link_dir;
        orrery.push(("the directory of the config file Orrery loaded", link_dir));
        if leads_elsewhere {
            orrery.push(("the directory the config file Orrery loaded leads to", target_dir));
        }
    }
    let mut agent_roots = vec![("the workspace", resolved("the workspace", &layout.workspace))];
    for dir in &layout.additional_directories {
        agent_roots.push(("the additional directory", resolved("the additional directory", dir)));
    }
    for (own_what, own) in &orrery {
        let Some(own) = own else { continue };
        for (what, root) in &agent_roots {
            let Some(root) = root else { continue };
            if root == own {
                problems.push(format!(
                    "{what} {root} is {own_what}: on this route Orrery's files have to be outside every directory \
                     the agent may write. Set `workspace:` in the config to a directory outside {own}"
                ));
            } else if within(own, root) {
                problems.push(format!(
                    "{own_what} {own} is inside {what} {root}, which the agent may write"
                ));
            } else if within(root, own) {
                problems.push(format!("{what} {root} is inside {own_what} {own}"));
            }
        }
    }
    problems
}

/// The host-wide Codex configuration, any of which keeps a host off this route.
pub const CODEX_SYSTEM_CONFIG_DIR: &str = "/etc/codex";

/// What Orrery reads of the host for this route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexExecGateHost {
    /// By Node's names.
    pub platform: String,
    pub arch: String,
    pub bubblewrap: Option<String>,
    pub unshare: Option<String>,
    /// What `/etc/codex` holds, by name; `None` when it is not there.
    pub system_codex_config: Option<Vec<String>>,
}

/// The host as it is, read now.
pub fn codex_exec_gate_host() -> CodexExecGateHost {
    // A link or a file there is as much a configuration as a directory of files.
    let itself = || vec![CODEX_SYSTEM_CONFIG_DIR.to_owned()];
    let held = || match stat(CODEX_SYSTEM_CONFIG_DIR) {
        Ok(found) if found.is_directory() => readdir(CODEX_SYSTEM_CONFIG_DIR).unwrap_or_else(|_| itself()),
        _ => itself(),
    };
    let system_codex_config = match lstat(CODEX_SYSTEM_CONFIG_DIR) {
        Ok(_) => Some(held()),
        Err(error) if error.is("ENOENT") => None,
        Err(_) => Some(itself()),
    };
    CodexExecGateHost {
        platform: PLATFORM.to_owned(),
        arch: ARCH.to_owned(),
        bubblewrap: system_bubblewrap(),
        unshare: system_unshare(),
        system_codex_config,
    }
}

/// What in the host keeps a session off the gate route: one sentence per reason.
pub fn codex_exec_gate_host_problems(host: &CodexExecGateHost) -> Vec<String> {
    let mut problems = Vec::new();
    let (platform, arch) = (&host.platform, &host.arch);
    if platform != "linux" || arch != "x64" {
        problems.push(format!(
            "the route runs on Linux x64 only, and this is {platform} {arch}"
        ));
    }
    if host.bubblewrap.is_none() {
        problems.push(
            "the system has no bubblewrap of its own (root's, at /usr/bin/bwrap or /bin/bwrap, not set-user-ID)"
                .to_owned(),
        );
    }
    if host.unshare.is_none() {
        problems.push("the system has no unshare of its own (root's, at /usr/bin/unshare or /bin/unshare)".to_owned());
    }
    if let Some(held) = &host.system_codex_config {
        let held = match held.as_slice() {
            [] => "an empty directory".to_owned(),
            held => held.join(", "),
        };
        problems.push(format!(
            "{CODEX_SYSTEM_CONFIG_DIR} holds host-wide Codex configuration ({held}), which could override or add to \
             the settings Orrery gives Codex; an administrator-configured host is not this configuration"
        ));
    }
    problems
}

/// Decide whether a session may take the gate route, before its agent starts. It never may
/// yet: this answers with the refusal, with every reason found, in the order the module's notes
/// give. It starts nothing: no executor, no namespace, no agent. The host is as
/// [`codex_exec_gate_host`] read it unless a test gives another.
pub fn admit_codex_exec_gate_session(
    agent_id: &str,
    layout: &CodexExecGateLayout,
    host: Option<&CodexExecGateHost>,
) -> OrreryError {
    let mut reasons = codex_exec_gate_layout_problems(layout);
    reasons.extend(match host {
        Some(host) => codex_exec_gate_host_problems(host),
        None => codex_exec_gate_host_problems(&codex_exec_gate_host()),
    });
    reasons.extend(CODEX_EXEC_NOT_CLOSED.iter().map(|reason| (*reason).to_owned()));
    reasons.push("Orrery does not start Codex on this route yet (#1026)".to_owned());
    let numbered = reasons.iter().zip(1..).map(|(reason, i)| format!("({i}) {reason}"));
    let numbered = numbered.collect::<Vec<_>>().join("; ");
    let message = format!(
        "agent {agent_id} has codexExecGate: experimental, and Orrery refuses the session: {numbered}. Nothing falls \
         back to running Codex without the gate; remove codexExecGate to run the agent without it."
    );
    OrreryError::new(ErrorCode::NotSupported, message).with_details(json!({ "agentId": agent_id, "reasons": reasons }))
}
