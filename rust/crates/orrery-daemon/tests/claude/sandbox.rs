//! Claude Code's own sandbox (#1134, #1136): what it keeps a command from, once Orrery let it run.

use orrery_base::json;
use orrery_js::json::Value;
use pretty_assertions::assert_eq;

use crate::model::bash;
use crate::place::{Place, close, never_says, prompt, real, refused, says};

/// An agent whose commands with `mark` in their title may run, in this sandbox.
fn allowing(mark: &str, sandbox: Value) -> Value {
    let rule = json!({ "match": { "kind": "execute", "titlePattern": mark }, "decision": "allow" });
    json!({
        "permissions": { "rules": [rule] },
        "claudeCode": { "settingSources": [], "sandbox": sandbox },
    })
}

#[test]
fn runs_bash_in_claude_codes_sandbox_with_sandbox_on_still_decided_by_orrery() {
    real(async |p| {
        let spec = allowing("^echo orrery-1134", json!("on"));
        let (escaped, inside) = (p.at("outside/escaped.txt"), p.at("workspace/sandboxed.txt"));
        // The control: without the sandbox the allowed command writes outside the workspace.
        let session = p.open(p.options(json!({ "permissions": spec["permissions"] }))).await;
        prompt(&session, &bash(&format!("echo orrery-1134 >> {escaped}"))).await;
        says(&p.read("outside/escaped.txt"), "orrery-1134");
        close(session).await;
        std::fs::remove_file(&escaped).unwrap();

        let session = p.open(p.options(spec)).await;
        prompt(&session, &bash(&format!("echo orrery-1134 >> {inside}"))).await;
        says(&p.read("workspace/sandboxed.txt"), "orrery-1134");
        // Outside the workspace the sandbox stops a write Orrery's policy allowed.
        prompt(&session, &bash(&format!("echo orrery-1134 >> {escaped}"))).await;
        assert!(!p.exists("outside/escaped.txt"));
        // Sandboxed is not allowed: a command with no rule is still asked about, and refused.
        prompt(&session, &bash(&format!("echo other >> {inside}"))).await;
        never_says(&p.read("workspace/sandboxed.txt"), "other");
        close(session).await;
    });
}

#[test]
fn keeps_sandboxed_commands_off_orrerys_protected_paths_inside_the_workspace() {
    real(async |p| {
        // Orrery's config and store inside the workspace, which is otherwise writable to the sandbox.
        let token = p.write("own/auth/token.txt", "orrery-1134-auth\n");
        let plan = p.write("own/.orrery/private-execution/plan.txt", "orrery-1134-private\n");
        let state = p.write("own/.orrery/state.txt", "orig\n");
        let config = p.write("own/orrery.config.yaml", "orig\n");
        let mut options = p.options(allowing("orrery-1134", json!("on")));
        options.cwd = p.at("own");
        let session = p.try_open_from("own", options).await.expect("a session");
        let leak = p.at("own/leak.txt");
        for rest in [
            // No access: neither Orrery's credentials nor its private execution can be read.
            format!("cat {token} >> {leak}"),
            format!("cat {plan} >> {leak}"),
            // Read only: the store and Orrery's config cannot be written.
            format!("echo changed >> {state}"),
            format!("echo changed >> {config}"),
        ] {
            // Each command first leaves a mark, so a missing effect is the sandbox's, not a refusal.
            prompt(
                &session,
                &bash(&format!("echo orrery-1134 >> {}; {rest}", p.at("own/ran.txt"))),
            )
            .await;
        }
        assert_eq!(p.lines("own/ran.txt"), 4);
        assert_eq!(std::fs::read_to_string(leak).unwrap_or_default(), "");
        assert_eq!(p.read("own/.orrery/state.txt"), "orig\n");
        assert_eq!(p.read("own/orrery.config.yaml"), "orig\n");
        close(session).await;
    });
}

#[test]
fn opens_the_agents_write_paths_to_sandboxed_commands_and_nothing_else() {
    real(async |p| {
        std::fs::create_dir(p.dir.join("extra")).unwrap();
        let writable = |p: &Place, path: &str| allowing("orrery-1136", json!({ "writePaths": [p.at(path)] }));
        let session = p.open(p.options(writable(p, "extra"))).await;
        prompt(&session, &bash(&format!("echo orrery-1136 >> {}", p.at("extra/w.txt")))).await;
        says(&p.read("extra/w.txt"), "orrery-1136");
        prompt(
            &session,
            &bash(&format!("echo orrery-1136 >> {}", p.at("outside/w.txt"))),
        )
        .await;
        assert!(!p.exists("outside/w.txt"));
        close(session).await;
        // A write path holding Orrery's store is refused before Claude Code starts.
        let refused = refused(p.try_open(p.options(writable(p, ""))).await);
        says(refused.message(), "protected path");
    });
}
