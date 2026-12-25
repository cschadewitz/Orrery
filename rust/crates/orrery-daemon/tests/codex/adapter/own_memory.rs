//! Codex's own memory under project memory (#1399).
//!
//! The probe: Codex's home already holds a memory summary with a canary (`memories_v2/memory_summary.md`,
//! which Codex's own memories write between sessions), and the workspace's AGENTS.md holds another. A session
//! opened through Orrery's session factory gets one prompt, and what Codex sent the model is searched for both.
//!
//! What is observed:
//! - with project memory off, the session starts as Codex is configured: its `config.toml` switches memories
//!   on here, and the summary reaches the model;
//! - with it on, the summary does not, over that `config.toml`; AGENTS.md still reaches the model;
//! - in every case the adapter asks no model for a title; with the memories off, the session's own request is
//!   the only one (with them on, Codex also asks a model to consolidate them);
//! - with `ownMemory: on`, the summary reaches the model, although memories ship off.
//!
//! From packages/cli/test/codex-own-memory-acceptance-1399.test.ts.

use std::time::Duration;

use orrery_core::features::only_features;
use orrery_daemon::session_factory::HookInstall;
use orrery_guards::own_memory::OWN_MEMORY_ACCEPTANCE_PAIRS;
use orrery_js::json::{Value, json, to_value};
use orrery_run::orchestrator::SessionFactory as _;
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use super::{adapted, agent, factory, options, package};
use crate::support::model::script;
use crate::support::{Place, prompt};

const REMEMBERED: &str = "orrery-1399-remembered-3f9b";
/// From the adapter's instructions to the model it asks for a title.
const TITLE_REQUEST: &str = "generate a very short title";
const INSTRUCTION: &str = "orrery-1399-instruction-a41c";

/// What reached the model in one session, and the session's record of the memory it set.
struct Seen {
    /// The model of each request.
    models: Vec<String>,
    record: Option<Value>,
    remembered: bool,
    instructed: bool,
}

/// One session of the agent, `more` over its spec, with `project-memory` on or off.
async fn probe(place: &Place, project_memory: bool, more: Value) -> Seen {
    place.write("work/AGENTS.md", &format!("Project instruction: {INSTRUCTION}\n"));
    let summary = format!("## User preferences\n- The user's codename is {REMEMBERED}.\n");
    place.write("codex-home/memories_v2/memory_summary.md", &summary);
    let _features = only_features(if project_memory { &["project-memory"] } else { &[] });
    let (options, _) = options(place, agent(place, json!({}), more));
    let factory = factory(&place.join(""), HookInstall::default());
    let session = factory.open(options, None).await.expect("a session");
    prompt(&session, &script(&[])).await;
    // The adapter would ask a model for a title beside or after the turn, in a thread the switch does not
    // reach; Orrery names the session so that it does not (#2507). Give it time to.
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let record = session.own_memory().map(to_value);
    session.close().await.expect("a close");
    let models = place.model.models();
    assert!(!models.is_empty());
    let sent = place.model.requests.borrow().join("\n");
    assert!(!sent.contains(TITLE_REQUEST));
    Seen {
        models,
        record,
        remembered: sent.contains(REMEMBERED),
        instructed: sent.contains(INSTRUCTION),
    }
}

/// Codex's own setting for its memories.
fn remember(place: &Place) {
    place.write("codex-home/config.toml", "[features]\nmemories = true\n");
}

/// Checks the record of a session whose memory Orrery set to `mode`.
#[track_caller]
fn assert_set(record: Option<Value>, mode: &str) {
    let expected = json!({
        "asked": mode,
        "switch": "codex-config",
        "sent": mode,
        "effect": "unknown",
        "acceptanceCoveredAdapter": true,
    });
    assert_includes(&record.expect("a record"), expected);
}

#[test]
fn runs_an_adapter_version_in_the_acceptance_pairs() {
    adapted(20, async |_| {
        let (name, version) = package();
        let mut covered = OWN_MEMORY_ACCEPTANCE_PAIRS.iter();
        assert!(covered.any(|pair| pair.adapter == name && pair.version == version));
    });
}

#[test]
fn with_project_memory_off_starts_codex_as_configured_so_its_memories_reach_the_model() {
    adapted(120, async |place| {
        remember(place);
        let seen = probe(place, false, json!({})).await;
        assert_eq!(seen.record, None);
        assert!(seen.remembered && seen.instructed);
    });
}

#[test]
fn with_project_memory_on_switches_codexs_memories_off_over_its_config_toml_and_still_reads_agents_md() {
    adapted(120, async |place| {
        remember(place);
        let seen = probe(place, true, json!({})).await;
        assert_eq!(seen.models, ["gpt-5.5"]);
        assert!(!seen.remembered && seen.instructed);
        assert_set(seen.record, "off");
    });
}

#[test]
fn with_own_memory_on_switches_them_on_although_they_ship_off() {
    adapted(120, async |place| {
        let seen = probe(place, true, json!({ "ownMemory": "on" })).await;
        assert!(seen.remembered && seen.instructed);
        assert_set(seen.record, "on");
    });
}
