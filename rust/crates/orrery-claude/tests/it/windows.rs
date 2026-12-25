//! What the route does differently on Windows (#1803) that can be asked anywhere: which `claude` it
//! takes and the environment it hands over. From packages/agents/test/claude-sdk-windows-1803.test.ts;
//! the file paths it decides are compared with TypeScript in `windows_paths`.

use orrery_base::{ErrorCode, OrreryError, json};
use orrery_claude::launch::{ClaudeSdkDeliveredSecrets, Env, claude_sdk_environment, resolve_claude_executable};
use pretty_assertions::assert_eq;

use crate::support::{TempDir, agent, env, run};

async fn find(dir: &TempDir, command: &str, path: &str) -> Result<String, OrreryError> {
    let agent = agent(json!({ "command": command }));
    resolve_claude_executable(&agent, &env([("Path", path)]), dir.path(), "win32").await
}

const NPM: &str = "node_modules/@anthropic-ai/claude-code/bin/claude.exe";

#[test]
fn takes_claude_exe_never_the_script_of_that_name_beside_it() {
    run(async {
        let dir = TempDir::new();
        dir.write("bin/claude", "x");
        dir.write("bin/claude.cmd", "x");
        let exe = dir.write("bin/claude.exe", "x");
        assert_eq!(find(&dir, "", &dir.join("bin")).await.unwrap(), exe);
        assert_eq!(find(&dir, &dir.join("bin/claude"), "").await.unwrap(), exe);
    });
}

#[test]
fn takes_the_claude_exe_behind_npms_scripts_in_path_order() {
    run(async {
        let dir = TempDir::new();
        dir.write("npm/claude", "x");
        dir.write("npm/claude.cmd", "x");
        let exe = dir.write(&format!("npm/{NPM}"), "x");
        dir.write("later/claude.exe", "x");
        let path = format!("{};{}", dir.join("npm"), dir.join("later"));
        assert_eq!(find(&dir, "", &path).await.unwrap(), exe);
        assert_eq!(find(&dir, &dir.join("npm/claude.cmd"), "").await.unwrap(), exe);
    });
}

#[test]
fn says_a_script_cannot_be_started_and_to_name_the_program() {
    run(async {
        let dir = TempDir::new();
        let script = dir.write("shim/claude.cmd", "x");
        let error = find(&dir, "", &dir.join("shim")).await.unwrap_err();
        assert!(error.is(ErrorCode::AgentTransport));
        assert!(error.message().contains("is a script") && error.message().contains("full path of your claude.exe"));
        assert_eq!(error.detail("script"), Some(&json!(script)));
        let error = find(&dir, "", &dir.join("none")).await.unwrap_err();
        assert!(error.message().contains("not an executable on PATH"));
    });
}

#[test]
fn still_refuses_the_sdks_bundled_cli() {
    run(async {
        let dir = TempDir::new();
        let exe = dir.write("node_modules/@anthropic-ai/claude-agent-sdk-win32-x64/claude.exe", "x");
        assert!(find(&dir, &exe, "").await.unwrap_err().is(ErrorCode::NotSupported));
    });
}

#[test]
fn lets_the_agents_path_replace_the_daemons_whatever_the_case_on_windows_only() {
    let agent = agent(json!({ "env": { "PATH": "C:\\agent" } }));
    let base = env([
        ("Path", "C:\\daemon"),
        ("SystemRoot", "C:\\Windows"),
        ("Anthropic_Api_Key", "no"),
    ]);
    let on = |platform| {
        claude_sdk_environment(
            &agent,
            &base,
            &Env::new(),
            &ClaudeSdkDeliveredSecrets::default(),
            platform,
        )
        .unwrap()
    };
    assert_eq!(on("win32"), env([("PATH", "C:\\agent"), ("SystemRoot", "C:\\Windows")]));
    assert_eq!(
        on("linux"),
        env([
            ("PATH", "C:\\agent"),
            ("Path", "C:\\daemon"),
            ("SystemRoot", "C:\\Windows"),
        ])
    );
}
