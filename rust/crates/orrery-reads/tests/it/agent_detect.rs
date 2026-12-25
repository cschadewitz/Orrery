//! `agents.detect` (#1370): resolves and stats agent commands on this machine, and never runs one.
//! From packages/daemon/test/agent-detect.test.ts.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use orrery_auth::operations::{ResourceKind, operation};
use orrery_auth::principal::Permission;
use orrery_base::{ErrorCode, Json, json};
use orrery_protocol::generated::agents::AgentsDetectParamsPresets as Preset;
use orrery_protocol::{
    AGENT_METHODS, AGENTS_DETECT_METHOD, AGENTS_DETECT_PARAMS_SCHEMA, AgentCommandDetectionState as State,
    AgentsDetectParams,
};
use orrery_reads::agent_detect::mach_o_architecture_mismatch;
use orrery_reads::{DetectEnvironment, DetectableAgent, detect_agent_command, detect_agent_commands};
use orrery_sys::fs::faults;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::assert_eq;

/// A directory of tools on `PATH`.
struct Bin(TempWorkspace);

impl Bin {
    fn new() -> Self {
        let root = TempWorkspace::new();
        fs::create_dir(root.join("bin")).unwrap();
        Bin(root)
    }

    fn dir(&self) -> String {
        self.0.join("bin").to_str().unwrap().to_owned()
    }

    /// An executable that would leave a marker behind if anything ran it.
    fn tool(&self, name: &str, mode: u32) -> String {
        let marker = self.0.join("ran");
        let file = self.0.write(
            &format!("bin/{name}"),
            &format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
        );
        self.mode(file, mode)
    }

    fn mode(&self, file: PathBuf, mode: u32) -> String {
        fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
        file.to_str().unwrap().to_owned()
    }
}

fn on(path: &str, platform: &str, arch: &str) -> DetectEnvironment {
    DetectEnvironment {
        path: Some(path.to_owned()),
        path_ext: None,
        platform: platform.to_owned(),
        arch: arch.to_owned(),
    }
}

fn env(path: &str) -> DetectEnvironment {
    on(path, "linux", "x64")
}

fn state(command: &str, env: &DetectEnvironment) -> State {
    local(detect_agent_command(command, env)).0
}

#[test]
fn looks_for_every_presets_default_command_on_path_and_returns_states_without_paths() {
    let bin = Bin::new();
    bin.tool("codex-acp", 0o755);
    let path = env(&format!("/nonexistent:{}", bin.dir()));
    let params = AgentsDetectParams::default();
    let found = local(detect_agent_commands(&params, |_| None, &path, || 0)).unwrap();
    assert_eq!(
        serde_json::to_value(found).unwrap(),
        json!({
            "host": { "platform": "linux", "arch": "x64" },
            "commands": [
                { "preset": "claude", "state": "missing" },
                { "preset": "codex", "state": "found" },
                { "preset": "gemini", "state": "missing" },
                { "preset": "pi", "state": "missing" },
                { "preset": "copilot", "state": "missing" },
                { "preset": "cline", "state": "missing" },
                { "preset": "opencode", "state": "missing" },
            ],
            "asOf": "1970-01-01T00:00:00.000Z",
        })
    );
}

#[test]
fn looks_for_a_configured_agents_own_command_on_its_own_path_and_never_for_one_on_another_host() {
    let bin = Bin::new();
    let path = bin.tool("my-agent", 0o755);
    let configured = |id: &str| {
        let (command, local, path) = match id {
            "local" => (&*path, true, None),
            "bare" => ("my-agent", true, Some(bin.dir())),
            "relative" => ("./tools/agent", true, None),
            "ssh" => (&*path, false, None),
            _ => return None,
        };
        Some(DetectableAgent {
            command: command.to_owned(),
            local,
            path,
        })
    };
    let params = AgentsDetectParams {
        presets: None,
        agents: Some(["local", "bare", "relative", "ssh"].map(str::to_owned).to_vec()),
    };
    let found = local(detect_agent_commands(&params, configured, &env(""), || 0)).unwrap();
    assert_eq!(
        serde_json::to_value(found.commands).unwrap(),
        json!([
            { "agentId": "local", "state": "found" },
            { "agentId": "bare", "state": "found" },
            { "agentId": "relative", "state": "unavailable" },
            { "agentId": "ssh", "state": "remote" },
        ])
    );
}

#[test]
fn refuses_an_id_the_daemon_does_not_know_before_looking_at_anything() {
    let bin = Bin::new();
    let looked = Arc::new(AtomicUsize::new(0));
    let (counter, dir) = (looked.clone(), bin.dir());
    // It hears of every test's file calls: only this one looks in its directory.
    let _faults = faults::on(move |call| {
        counter.fetch_add(usize::from(call.path.starts_with(&dir)), Ordering::SeqCst);
        None
    });
    let params = AgentsDetectParams {
        presets: Some(vec![Preset::Codex]),
        agents: Some(vec!["known".to_owned(), "/etc/passwd".to_owned()]),
    };
    let known = |id: &str| {
        (id == "known").then(|| DetectableAgent {
            command: "codex-acp".to_owned(),
            local: true,
            path: None,
        })
    };
    let refused = local(detect_agent_commands(&params, known, &env(&bin.dir()), || 0)).unwrap_err();
    assert!(refused.is(ErrorCode::AgentNotFound));
    assert_eq!(
        refused.message(),
        "agents.detect looks only for configured agents; not configured: '/etc/passwd'"
    );
    assert_eq!(looked.load(Ordering::SeqCst), 0);
    // The same counter does see a look.
    state("codex-acp", &env(&bin.dir()));
    assert!(looked.load(Ordering::SeqCst) > 0);
}

#[test]
fn only_resolves_and_stats_and_the_found_file_never_runs() {
    let bin = Bin::new();
    let path = bin.tool("claude-agent-acp", 0o755);
    assert_eq!(
        local(detect_agent_command(&path, &env(""))),
        (State::Found, Some(path.clone()))
    );
    assert_eq!(state("claude-agent-acp", &env(&bin.dir())), State::Found);
    assert!(!bin.0.join("ran").exists());
}

#[test]
fn tells_unreadable_relative_and_non_executable_entries_apart_from_missing_ones() {
    let bin = Bin::new();
    bin.tool("gemini", 0o644);
    fs::create_dir(bin.0.join("bin/opencode")).unwrap();
    let path = env(&bin.dir());
    assert_eq!(state("gemini", &path), State::Unavailable);
    assert_eq!(state("opencode", &path), State::Unavailable);
    assert_eq!(state("./tools/agent", &path), State::Unavailable);
    assert_eq!(state("", &path), State::Unavailable);
    assert_eq!(state(&format!("{}/absent", bin.dir()), &env("")), State::Missing);
    // A PATH entry that is not absolute is never searched.
    assert_eq!(state("gemini", &env("relative/bin")), State::Missing);
}

#[test]
fn reports_a_mach_o_build_for_another_cpu_as_the_wrong_architecture() {
    let bin = Bin::new();
    let mut header = [0; 16];
    header[..4].copy_from_slice(&0xfeed_facf_u32.to_le_bytes());
    header[4..8].copy_from_slice(&0x0100_0007_u32.to_le_bytes()); // x86_64
    let file = bin.0.join("bin/cline");
    fs::write(&file, header).unwrap();
    let path = bin.mode(file, 0o755);
    assert_eq!(
        local(detect_agent_command("cline", &on(&bin.dir(), "darwin", "arm64"))),
        (State::Architecture, Some(path))
    );
    assert_eq!(state("cline", &on(&bin.dir(), "darwin", "x64")), State::Found);
    assert!(!mach_o_architecture_mismatch(&header, "linux", "arm64"));
    assert!(!mach_o_architecture_mismatch(&header[..7], "darwin", "arm64"));
}

#[test]
fn tries_windows_extensions_in_pathext_order() {
    let bin = Bin::new();
    let path = bin.tool("pi-acp.CMD", 0o755);
    let env = DetectEnvironment {
        path_ext: Some(".EXE;.CMD".to_owned()),
        ..on(&bin.dir(), "win32", "x64")
    };
    assert_eq!(local(detect_agent_command("pi-acp", &env)), (State::Found, Some(path)));
}

#[test]
fn is_an_agent_method_under_agents_read_that_takes_only_bounded_preset_and_agent_ids() {
    assert!(AGENT_METHODS.contains(&AGENTS_DETECT_METHOD));
    let operation = operation(AGENTS_DETECT_METHOD).unwrap();
    assert_eq!(operation.permission, Some(Permission::AgentsRead));
    assert_eq!(operation.resource, ResourceKind::Nothing);
    let accepts = |params: Json| AGENTS_DETECT_PARAMS_SCHEMA.accepts(&params);
    assert!(accepts(json!({})));
    assert!(accepts(json!({ "presets": ["codex"], "agents": ["a"] })));
    assert!(!accepts(json!({ "presets": [] })));
    assert!(!accepts(json!({ "agents": [] })));
    assert!(!accepts(json!({ "agents": vec!["x"; 33] })));
    assert!(!accepts(json!({ "presets": ["codex"], "extra": 1 })));
}
