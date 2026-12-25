//! Which Claude Code a session runs (#1124): Orrery hashes the image of its own `claude` child and
//! compares it with the digest pinned for this SDK version and the Claude Code version its
//! preflight read. With `required` (the agent's `nativeToolHook: experimental`) an unverified one is refused
//! before any work; otherwise it is logged. Nothing the CLI says about itself is read or run. From
//! packages/agents/test/claude-sdk-attestation-1124.test.ts.
//!
//! That file's last case also watches for an error raised with nobody listening, which is how a Node stream
//! fails; no future here can.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod session;

use std::future::poll_fn;
use std::pin::pin;

use orrery_base::AbortController;
use orrery_claude::attestation::*;
use orrery_js::json::parse;
use pretty_assertions::assert_eq;

use crate::support::{TempDir, repository};

#[test]
fn pins_the_sdk_version_the_adapter_depends_on() {
    let read = |path: &str| std::fs::read_to_string(repository().join(path)).unwrap();
    let installed = parse(&read(
        "packages/agents/node_modules/@anthropic-ai/claude-agent-sdk/package.json",
    ));
    assert_eq!(installed.unwrap()["version"], CLAUDE_AGENT_SDK_VERSION);
    let package = parse(&read("packages/agents/package.json")).unwrap();
    assert_eq!(
        package["dependencies"]["@anthropic-ai/claude-agent-sdk"],
        CLAUDE_AGENT_SDK_VERSION
    );
    // The acceptance workflow installs a pinned Claude Code, and asserts it attests.
    let workflow = read(".github/workflows/claude-sdk-acceptance.yml");
    let installed = workflow
        .lines()
        .find_map(|line| line.trim().strip_prefix("CLAUDE_CODE_VERSION: "))
        .unwrap();
    assert!(CLAUDE_SDK_VERIFIED_PAIRS.iter().any(|p| p.claude_code == installed));
    // Every pinned pair names this SDK, and Linux x64 at least; and they are the TypeScript's own.
    let typescript = read("packages/agents/src/claude-sdk/attestation.ts");
    for pair in CLAUDE_SDK_VERIFIED_PAIRS.iter() {
        assert_eq!(pair.sdk, CLAUDE_AGENT_SDK_VERSION);
        let image = &pair.images["linux-x64"];
        assert!(image.len() == 64 && typescript.contains(&format!("\"linux-x64\": \"{image}\"")));
    }
}

#[test]
fn keeps_its_copies_in_the_persons_cache() {
    let dir = |cache: Option<&str>| claude_sdk_image_dir(|_| cache.map(str::to_owned)).unwrap();
    assert_eq!(dir(Some("/cache")), "/cache/orrery/claude-code");
    let home = orrery_sys::os::homedir().unwrap();
    for cache in [None, Some("relative"), Some("")] {
        assert_eq!(dir(cache), format!("{home}/.cache/orrery/claude-code"));
    }
}

/// Checks `executable`, stopped right before the check goes on for the `stop_at`th time. Says whether it got
/// that far, and what it said.
fn check_stopped_at(stop_at: usize, executable: &str) -> (bool, ClaudeSdkInstallCheck) {
    let stop = AbortController::new();
    let mut check = pin!(check_claude_sdk_install(CheckClaudeSdkInstallOptions {
        executable: executable.to_owned(),
        against: AttestAgainst {
            platform: Some("linux".to_owned()),
            ..AttestAgainst::default()
        },
        signal: Some(stop.signal()),
        ..CheckClaudeSdkInstallOptions::default()
    }));
    let mut goes_on = 0;
    let said = poll_fn(|cx| {
        goes_on += 1;
        if goes_on == stop_at {
            stop.abort_default();
        }
        // The one thread for files is held meanwhile, so the check cannot get past what it asks of it next.
        let (_release, held) = std::sync::mpsc::channel::<()>();
        tokio::task::spawn_blocking(move || held.recv());
        check.as_mut().poll(cx)
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    let said = runtime.block_on(said).unwrap();
    (stop.signal().aborted(), said)
}

/// The TypeScript stops it once, after the file is opened and before it is read. Here it is stopped at every
/// point where it waits, that one among them.
#[test]
fn a_check_stopped_while_it_opens_the_file_reports_it_stopped() {
    let dir = TempDir::new();
    let executable = dir.write("claude", "not a Claude Code");
    let mut stops = 0;
    loop {
        let (stopped, said) = check_stopped_at(stops + 1, &executable);
        let ClaudeSdkInstallCheck::Unverified { reason, .. } = said else {
            panic!("{said:?}");
        };
        if !stopped {
            assert!(reason.contains("is not a Claude Code Orrery verified"), "{reason}");
            break;
        }
        stops += 1;
        assert!(reason.contains("the check was stopped"), "stop {stops}: {reason}");
    }
    assert!(stops > 4, "it waits to look, to open, to look again and to read");
}
