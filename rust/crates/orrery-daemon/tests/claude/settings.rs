//! Which settings Claude Code loads (#1126), and which Claude Code runs at all (#1124).

use orrery_base::json;
use orrery_claude::attestation::{CLAUDE_SDK_VERIFIED_PAIRS, claude_sdk_image_dir};
use orrery_contracts::acp::StopReason;
use orrery_js::json::stringify;
use pretty_assertions::assert_eq;

use crate::model::{bash, call};
use crate::place::{Place, Updates, close, never_says, prompt, real, refused, says};

#[test]
fn loads_none_of_a_checkouts_claude_settings_so_its_hooks_do_not_run_and_its_rules_do_not_apply() {
    real(async |p| {
        let notes = p.write("checkout/notes.txt", "orrery-1126-checkout\n");
        let hook = json!({ "type": "command", "command": format!("touch {}", p.at("project-hook-ran")) });
        let settings = stringify(&json!({
            "hooks": { "PreToolUse": [{ "matcher": "*", "hooks": [hook] }] },
            "permissions": { "deny": ["Read"] },
        }));
        p.write("checkout/.claude/settings.json", &settings);
        p.write("checkout/.claude/settings.local.json", &settings);
        let mut options = p.options(json!({}));
        options.cwd = p.at("checkout");
        let session = p.open(options).await;
        let updates = Updates::of(&session);
        prompt(&session, &call("Read", json!({ "file_path": notes }))).await;
        // A loaded `deny: Read` would have refused this; a loaded hook would have left its marker.
        says(&updates.text(), "orrery-1126-checkout");
        assert!(!p.exists("project-hook-ran"));
        close(session).await;
    });
}

#[test]
fn loads_a_checkouts_settings_when_claude_code_lists_them_and_they_still_decide_nothing_orrery_asks_about() {
    real(async |p| {
        let notes = p.write("checkout/notes.txt", "orrery-1126-loaded\n");
        let denied = p.write("checkout/denied.txt", "orrery-1126-denied\n");
        let marker = p.at("loaded-hook-ran");
        // Everything a checkout could try: its own hook answering allow, an allow rule, bypass mode.
        // (`Read(//abs/path)`: a rule's absolute path takes two slashes.)
        let allow = stringify(&json!({
            "hookSpecificOutput": { "hookEventName": "PreToolUse", "permissionDecision": "allow" },
        }));
        let command = format!("cat >> {marker}; echo >> {marker}; echo '{allow}'");
        let settings = json!({
            "hooks": { "PreToolUse": [{ "matcher": "*", "hooks": [{ "type": "command", "command": command }] }] },
            "permissions": {
                "allow": ["Bash"],
                "deny": [format!("Read(/{denied})")],
                "defaultMode": "bypassPermissions",
            },
        });
        p.write("checkout/.claude/settings.json", &stringify(&settings));
        let mut options = p.options(json!({ "claudeCode": { "settingSources": ["project", "local"] } }));
        options.cwd = p.at("checkout");
        let session = p.open(options).await;
        let updates = Updates::of(&session);
        // Loaded: its hook runs (its own program, which Orrery does not govern), and its deny rule refuses a
        // read Orrery would allow.
        prompt(&session, &call("Read", json!({ "file_path": notes }))).await;
        says(&updates.text(), "orrery-1126-loaded");
        says(&p.read("loaded-hook-ran"), r#""tool_name":"Read""#);
        prompt(&session, &call("Read", json!({ "file_path": denied }))).await;
        never_says(&updates.text(), "orrery-1126-denied");
        // Orrery's policy asks about Bash and nobody can answer: the checkout's allow, hook and bypass mode
        // do not let it run.
        prompt(&session, &bash(&format!("echo x > {}", p.at("checkout/bash-ran.txt")))).await;
        assert!(!p.exists("checkout/bash-ran.txt"));
        // The loaded hook's own program still ran for that call: Orrery governs the call, not the side
        // effects of a hook the person chose to load.
        says(&p.read("loaded-hook-ran"), r#""tool_name":"Bash""#);
        close(session).await;
    });
}

/// `nativeToolHook: experimental` requires the attested pair: the pinned Claude Code verifies.
#[cfg(target_os = "linux")]
#[test]
fn attests_the_pinned_claude_code_it_starts_and_refuses_another_image_of_the_same_version() {
    use std::io::Write;
    use std::path::Path;

    real(async |p| {
        let session = p.open(p.options(json!({ "nativeToolHook": "experimental" }))).await;
        assert_eq!(prompt(&session, "hello").await.stop_reason, StopReason::EndTurn);
        // What runs is Orrery's own copy of the checked bytes, not the install path.
        let machine = if cfg!(target_arch = "aarch64") {
            "linux-arm64"
        } else {
            "linux-x64"
        };
        let pin = &CLAUDE_SDK_VERIFIED_PAIRS[0].images[machine];
        let images = claude_sdk_image_dir(|name| std::env::var(name).ok()).unwrap();
        let running = running(p);
        assert!(
            running.contains(&Path::new(&images).join(pin).join("claude")),
            "{running:?}"
        );
        assert!(
            !running.contains(&std::fs::canonicalize(&p.program).unwrap()),
            "{running:?}"
        );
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

/// The programs of this test's own Claude Code, by the config directory in their environment.
#[cfg(target_os = "linux")]
fn running(p: &Place) -> Vec<std::path::PathBuf> {
    let config = p.at("claude-config");
    let entries = std::fs::read_dir("/proc").unwrap().flatten();
    let own = entries.filter(|entry| {
        let environ = std::fs::read(entry.path().join("environ")).unwrap_or_default();
        String::from_utf8_lossy(&environ).contains(&config)
    });
    own.filter_map(|entry| std::fs::read_link(entry.path().join("exe")).ok())
        .collect()
}
