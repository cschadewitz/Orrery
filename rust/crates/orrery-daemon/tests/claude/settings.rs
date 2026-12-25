//! Which settings Claude Code loads (#1126).

use orrery_base::json;
use orrery_js::json::stringify;

use crate::model::{bash, call};
use crate::place::{Updates, close, never_says, prompt, real, says};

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
