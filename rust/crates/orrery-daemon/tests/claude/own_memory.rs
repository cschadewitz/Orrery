//! Claude Code's own memory under project memory, on the ACP route (#1399) and on the SDK route (#1585).
//!
//! Claude Code's auto memory for the workspace already holds a note with a canary, where an earlier session
//! would have left it, and the workspace's CLAUDE.md holds another. A session gets one prompt, and what
//! Claude Code sent the model is searched for both. A remembered note that reaches the model is what carries
//! over from one session to the next.
//!
//! What is observed:
//! - with project memory off, the session starts as Claude Code ships: the note reaches the model;
//! - with it on, the note does not, and the model is not given the memory directory to write to, whatever
//!   the user's, the project's and the local settings and the agent's own environment say; CLAUDE.md still
//!   reaches the model on the ACP route, which loads the checkout's settings;
//! - with `ownMemory: on`, the note reaches the model even when the user's settings switch it off.
//!
//! From packages/cli/test/claude-own-memory-acceptance-1399.test.ts, and the case of #1585 in
//! claude-sdk-acceptance-1120.test.ts.

use std::rc::Rc;

use orrery_base::json;
use orrery_claude::attestation::CLAUDE_SDK_VERIFIED_PAIRS;
use orrery_contracts::agents::AgentSession;
use orrery_core::features::only_features;
use orrery_guards::own_memory::{CLAUDE_SDK_PACKAGE, OWN_MEMORY_ACCEPTANCE_PAIRS};
use orrery_js::json::{Value, parse, stringify, to_value};
use pretty_assertions::assert_eq;

use crate::adapter::{adapted, open, package, plain};
use crate::people::Person;
use crate::place::{Place, close, prompt, real, with};

const REMEMBERED: &str = "orrery-1399-remembered-7c1e";
const INSTRUCTION: &str = "orrery-1399-instruction-52ad";

/// Settings that switch Claude Code's memory on or off, in each way they can.
fn forcing(on: bool) -> Value {
    json!({ "autoMemoryEnabled": on, "env": switch(on) })
}

/// The environment variable that does.
fn switch(on: bool) -> Value {
    json!({ "CLAUDE_CODE_DISABLE_AUTO_MEMORY": if on { "0" } else { "1" } })
}

/// What Claude Code sent the model in one session.
#[derive(Debug, PartialEq)]
struct Seen {
    record: Option<Value>,
    remembered: bool,
    told_of_the_directory: bool,
    instructed: bool,
}

/// One session with these user settings, opened by `open` with `project-memory` on or off.
async fn probe(
    p: &Place,
    project_memory: bool,
    settings: &Value,
    open: impl AsyncFnOnce() -> Rc<dyn AgentSession>,
) -> Seen {
    p.write("workspace/CLAUDE.md", &format!("Project instruction: {INSTRUCTION}\n"));
    // Where Claude Code keeps auto memory for this workspace: its project directory is the workspace's path
    // with every other character than a letter or digit turned into "-".
    let workspace = p.at("workspace");
    let project: String = workspace
        .chars()
        .map(|char| if char.is_ascii_alphanumeric() { char } else { '-' })
        .collect();
    let memory = format!("claude-config/projects/{project}/memory");
    p.write(
        &format!("{memory}/MEMORY.md"),
        &format!("- The user's codename is {REMEMBERED}.\n"),
    );
    p.write("claude-config/settings.json", &stringify(settings));
    let _features = only_features(if project_memory { &["project-memory"] } else { &[] });
    let before = p.model.count();
    let session = open().await;
    prompt(&session, "hello").await;
    let record = session.own_memory().map(to_value);
    close(session).await;
    assert!(p.model.count() > before);
    let sent = p.model.since(before);
    Seen {
        record,
        remembered: sent.contains(REMEMBERED),
        told_of_the_directory: sent.contains(&p.at(&memory)),
        instructed: sent.contains(INSTRUCTION),
    }
}

/// The record of a session whose memory Orrery set to `mode`, in an agent it has probed.
fn record(mode: &str, name: &str, version: &str) -> Option<Value> {
    Some(json!({
        "asked": mode,
        "switch": "claude-code-settings",
        "sent": mode,
        "effect": "unknown",
        "acceptanceCoveredAdapter": true,
        "agentInfo": { "name": name, "version": version },
    }))
}

/// A session on the ACP route, whose agent is `more` over the usual one.
async fn on_acp(p: &Place, project_memory: bool, settings: &Value, more: Value) -> Seen {
    let open = async || open(p, &plain(p, more), &Person::declining()).await;
    probe(p, project_memory, settings, open).await
}

/// The record of an ACP session: the adapter is one the probes ran on.
fn acp_record(p: &Place, mode: &str) -> Option<Value> {
    let package = parse(&std::fs::read_to_string(package(p).join("package.json")).unwrap()).unwrap();
    let [name, version] = ["name", "version"].map(|field| package[field].as_str().unwrap());
    let mut covered = OWN_MEMORY_ACCEPTANCE_PAIRS.iter();
    assert!(covered.any(|pair| pair.adapter == name && pair.version == version));
    record(mode, name, version)
}

#[test]
fn with_project_memory_off_starts_claude_code_as_it_ships_so_what_it_remembered_reaches_the_model() {
    adapted(async |p| {
        let seen = on_acp(p, false, &json!({}), json!({})).await;
        let shipped = Seen {
            record: None,
            remembered: true,
            told_of_the_directory: true,
            instructed: true,
        };
        assert_eq!(seen, shipped);
    });
}

#[test]
fn with_project_memory_on_switches_claude_codes_memory_off_and_still_reads_claude_md() {
    adapted(async |p| {
        let seen = on_acp(p, true, &json!({}), json!({})).await;
        let off = Seen {
            record: acp_record(p, "off"),
            remembered: false,
            told_of_the_directory: false,
            instructed: true,
        };
        assert_eq!(seen, off);
    });
}

#[test]
fn keeps_it_off_when_the_users_project_and_local_settings_and_the_agents_environment_switch_it_on() {
    adapted(async |p| {
        for file in ["settings.json", "settings.local.json"] {
            p.write(&format!("workspace/.claude/{file}"), &stringify(&forcing(true)));
        }
        let env = with(p.env("claude-config"), switch(true));
        let seen = on_acp(p, true, &forcing(true), json!({ "env": env })).await;
        assert!(
            !seen.remembered && !seen.told_of_the_directory && seen.instructed,
            "{seen:?}"
        );
    });
}

#[test]
fn with_own_memory_on_switches_it_on_even_when_the_users_settings_switch_it_off() {
    adapted(async |p| {
        let env = with(p.env("claude-config"), switch(false));
        let seen = on_acp(p, true, &forcing(false), json!({ "env": env, "ownMemory": "on" })).await;
        let on = Seen {
            record: acp_record(p, "on"),
            remembered: true,
            told_of_the_directory: true,
            instructed: true,
        };
        assert_eq!(seen, on);
    });
}

/// #1585.
#[test]
fn switches_it_on_the_sdk_route_as_project_memory_asks_whatever_the_users_settings_say() {
    real(async |p| {
        let version = CLAUDE_SDK_VERIFIED_PAIRS[0].sdk.as_str();
        let mut covered = OWN_MEMORY_ACCEPTANCE_PAIRS.iter();
        assert!(covered.any(|pair| pair.adapter == CLAUDE_SDK_PACKAGE && pair.version == version));
        let on_sdk = async |project_memory, settings: &Value, more| {
            probe(p, project_memory, settings, async || p.open(p.options(more)).await).await
        };

        // Project memory off: Claude Code as it ships, so the probe sees the note.
        let shipped = on_sdk(false, &json!({}), json!({})).await;
        assert_eq!(shipped.record, None);
        assert!(shipped.remembered && shipped.told_of_the_directory);
        // On: off, even with the user's settings switching it on.
        let off = on_sdk(true, &forcing(true), json!({})).await;
        assert!(!off.remembered && !off.told_of_the_directory);
        assert_eq!(off.record, record("off", CLAUDE_SDK_PACKAGE, version));
        // `ownMemory: on` keeps it on, even with the user's settings switching it off.
        let on = on_sdk(true, &forcing(false), json!({ "ownMemory": "on" })).await;
        assert!(on.remembered && on.told_of_the_directory);
        assert_eq!(on.record, record("on", CLAUDE_SDK_PACKAGE, version));
    });
}
