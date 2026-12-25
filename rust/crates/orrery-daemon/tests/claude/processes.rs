//! The processes a session starts, read from Linux's `/proc`: which Claude Code runs (#1124), and that none
//! is left.

use std::io::Write;
use std::path::{Path, PathBuf};

use orrery_base::json;
use orrery_claude::attestation::{CLAUDE_SDK_VERIFIED_PAIRS, claude_sdk_image_dir};
use orrery_contracts::acp::StopReason;
use orrery_testkit::until;
use pretty_assertions::assert_eq;

use crate::place::{Place, close, prompt, real, refused, says, slow_turn};

/// This test's own Claude Code, by the config directory in the environment: its processes and their programs.
fn running(p: &Place) -> Vec<(u32, PathBuf)> {
    let config = p.at("claude-config");
    let entries = std::fs::read_dir("/proc").unwrap().flatten();
    let own = entries.filter_map(|entry| {
        let pid = entry.file_name().to_str()?.parse().ok()?;
        let environ = std::fs::read(entry.path().join("environ")).ok()?;
        let program = std::fs::read_link(entry.path().join("exe")).ok()?;
        String::from_utf8_lossy(&environ)
            .contains(&config)
            .then_some((pid, program))
    });
    own.collect()
}

/// `nativeToolHook: experimental` requires the attested pair: the pinned Claude Code verifies.
#[test]
fn attests_the_pinned_claude_code_it_starts_and_refuses_another_image_of_the_same_version() {
    real(async |p| {
        let session = p.open(p.options(json!({ "nativeToolHook": "experimental" }))).await;
        assert_eq!(prompt(&session, "hello").await.stop_reason, StopReason::EndTurn);
        // What runs is Orrery's own copy of the checked bytes, not the install path.
        let machine = match cfg!(target_arch = "aarch64") {
            true => "linux-arm64",
            false => "linux-x64",
        };
        let pin = &CLAUDE_SDK_VERIFIED_PAIRS[0].images[machine];
        let images = claude_sdk_image_dir(|name| std::env::var(name).ok()).unwrap();
        let copy = Path::new(&images).join(pin).join("claude");
        let installed = std::fs::canonicalize(&p.program).unwrap();
        let running = running(p);
        assert!(running.iter().any(|(_, program)| *program == copy), "{running:?}");
        assert!(running.iter().all(|(_, program)| *program != installed), "{running:?}");
        close(session).await;

        // The same version, one byte longer: `claude --version` still says the pinned version.
        let altered = p.at("altered-claude");
        std::fs::copy(&p.program, &altered).unwrap();
        let mut file = std::fs::OpenOptions::new().append(true).open(&altered).unwrap();
        file.write_all(&[0]).unwrap();
        drop(file);
        let options = p.options(json!({ "nativeToolHook": "experimental", "command": altered }));
        let refused = refused(p.try_open(options).await);
        says(refused.message(), "is not a Claude Code Orrery verified ");
        says(refused.message(), " Orrery refuses to run it at all");
    });
}

#[test]
fn cancels_a_turn_and_close_leaves_no_claude_code_behind() {
    real(async |p| {
        let session = p.open(p.options(json!({}))).await;
        let turn = slow_turn(p, &session).await;
        session.cancel().await.expect("a cancel");
        assert_eq!(turn.await.expect("a turn").stop_reason, StopReason::Cancelled);
        let running = running(p);
        assert!(!running.is_empty());
        close(session).await;
        until(|| running.iter().all(|(pid, _)| !orrery_sys::process::alive(*pid))).await;
    });
}
