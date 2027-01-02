//! A saved configuration that waits for a restart is refused when no daemon could start with it (#2603). Each
//! case is asked twice: of a running daemon, and of a start with exactly that file, which is what decides.
//! From packages/cli/test/config-start-2603.test.ts.

use orrery_base::{Json, json};
use orrery_model::START_PROBLEM;
use orrery_testkit::{TempWorkspace, assert_includes};
use pretty_assertions::assert_eq;

use crate::program::{Served, program, refusal};

fn workflow(step: &str, top: &str) -> String {
    format!(
        "id: team
name: Team
version: \"1\"
{top}start: s
nodes:
  s: {{ type: start }}
  a: {{ type: agent, {step} }}
  e: {{ type: end }}
edges:
  - {{ from: s, to: a }}
  - {{ from: a, to: e }}
"
    )
}

const AGENTS: &str = "agents:\n  - { id: fake, command: /bin/true, roles: [builder] }\nworkflows: [workflows/*.yaml]\n";
const PEERS: &str = "collaboration:\n  groups:\n    team: {}\n";
const REMOTE: &str =
    "remotes:\n  - { id: box, destination: me@box, tailnet: { node: nABC123CNTRL, name: box.example.ts.net } }\n";
const HOOKED: &str = "capabilities: { hooks: true }
hooks:
  - { id: note, event: run.finished, http: { url: \"https://hooks.example.com/x\" } }
";
const PLAIN: &str = "agent: fake, prompt: hi";
const PEER: &str = "agent: fake, prompt: hi, collaboration: { group: team, can: [receive] }";

fn review(daemon: &Served, read: &Json, text: &str) -> Json {
    daemon.call(
        "config.set",
        json!({
            "document": "config",
            "expectedRevision": read["config"]["revision"],
            "text": text,
            "validateOnly": true,
        }),
    )
}

#[track_caller]
fn refuses(team: Option<String>, before: &str, after: &str, says: &str) {
    let workspace = TempWorkspace::with_config(before);
    if let Some(team) = team {
        workspace.write("workflows/team.yaml", &team);
    }
    let daemon = Served::start(&workspace, &[]);
    let read = daemon.call("config.get", json!({}));
    let reviewed = review(&daemon, &read, after);
    let errors = reviewed["validation"]["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{reviewed}");
    let message = errors[0]["message"].as_str().unwrap();
    assert!(message.starts_with(START_PROBLEM), "{message}");
    assert!(message.contains(says), "{message}");
    let saved = daemon.refused(
        "config.set",
        json!({ "document": "config", "expectedRevision": read["config"]["revision"], "text": after }),
    );
    assert!(saved["message"].as_str().unwrap().contains(message), "{saved}");
    assert_eq!(workspace.read("orrery.config.yaml"), before);

    // A file changed by hand gets the same answer from apply, and a start refuses it.
    workspace.write("orrery.config.yaml", after);
    let edited = daemon.call("config.get", json!({}));
    let applied = daemon.call(
        "config.apply",
        json!({
            "expectedRevision": edited["config"]["revision"],
            "expectedGeneration": read["generation"]["activeGeneration"],
        }),
    );
    assert_includes(
        &applied,
        json!({ "outcome": "invalid", "validation": { "errors": [{ "message": message }] } }),
    );
    daemon.stopped();
    let home = TempWorkspace::new();
    refusal(program(&home, &["serve", "--port", "0"]).current_dir(workspace.path()));
}

#[test]
fn is_refused_when_it_turns_peer_collaboration_off_under_a_workflow_that_uses_it() {
    refuses(
        Some(workflow(PEER, "")),
        &format!("{AGENTS}{PEERS}experimental: {{ peer-collaboration: true }}\n"),
        &format!("{AGENTS}{PEERS}experimental: {{ peer-collaboration: false }}\n"),
        "workflow 'team' uses peer collaboration, and the peer-collaboration feature is off",
    );
}

#[test]
fn is_refused_when_it_turns_hooks_off_under_a_workflow_that_has_some() {
    let allowed = "version: 3\nhooks: { http: { allowedUrls: [\"https://hooks.example.com/*\"] } }\n";
    let file = std::path::Path::new("workflows").join("team.yaml");
    refuses(
        Some(workflow(PLAIN, HOOKED)),
        &format!("{allowed}{AGENTS}experimental: {{ hooks: true }}\n"),
        &format!("{AGENTS}experimental: {{ hooks: false }}\n"),
        &format!(
            "the workflow file {} has hooks, and the hooks feature is off.",
            file.display()
        ),
    );
}

#[test]
fn is_refused_when_it_turns_tailnet_hosts_off_under_a_remote_that_needs_them() {
    refuses(
        None,
        &format!("{AGENTS}{REMOTE}experimental: {{ tailnet-hosts: true }}\n"),
        &format!("{AGENTS}{REMOTE}experimental: {{ tailnet-hosts: false }}\n"),
        "the remote 'box' is reached over a tailnet, and the tailnet-hosts feature is off.",
    );
}

#[test]
fn is_refused_when_it_names_a_template_file_that_is_not_there() {
    let file = std::path::Path::new("prompts").join("missing.md");
    refuses(
        None,
        AGENTS,
        &format!("{AGENTS}templates: [prompts/missing.md]\nlimits: {{ maxAgentSessions: 3 }}\n"),
        &format!("the prompt template file {} cannot be read.", file.display()),
    );
}

#[test]
fn is_refused_when_it_removes_the_agent_a_workflow_uses() {
    refuses(
        Some(workflow(PLAIN, "")),
        AGENTS,
        "agents: []\nworkflows: [workflows/*.yaml]\n",
        "workflow 'team' is not valid with it (workflow(team).nodes.a.agent).",
    );
}

#[test]
fn is_saved_when_a_daemon_can_start_with_it_judged_by_its_own_opt_ins() {
    // The feature is off in the running daemon and turned on by the same save that a workflow file needs.
    let workspace = TempWorkspace::with_config(AGENTS);
    let daemon = Served::start(&workspace, &[]);
    let read = daemon.call("config.get", json!({}));
    workspace.write("workflows/team.yaml", &workflow(PEER, ""));
    let text = format!("{AGENTS}{PEERS}experimental: {{ peer-collaboration: true }}\n");
    let saved = daemon.call(
        "config.set",
        json!({ "document": "config", "expectedRevision": read["config"]["revision"], "text": text }),
    );
    assert_eq!(saved["generation"]["state"], json!("restart-required"), "{saved}");
    daemon.stopped();
    Served::start(&workspace, &[]).stopped();
}

#[test]
fn does_not_judge_what_a_plugin_could_register() {
    let workspace = TempWorkspace::with_config(AGENTS);
    let daemon = Served::start(&workspace, &[]);
    let read = daemon.call("config.get", json!({}));
    let reviewed = review(&daemon, &read, &format!("{AGENTS}plugins: [./plugin.mjs]\n"));
    assert_eq!(reviewed["validation"]["errors"], json!([]));
    daemon.stopped();
}

#[test]
fn is_refused_when_it_turns_consolidation_on_and_lists_no_workflow_for_it_and_taken_once_it_does() {
    let workspace = TempWorkspace::with_config(AGENTS);
    let daemon = Served::start(&workspace, &[]);
    let read = daemon.call("config.get", json!({}));
    let text = |flag: &str| {
        format!(
            "{AGENTS}templates: [templates/**/*.md]\nroles: {{ reviewer: fake }}\nexperimental: {{ {flag} }}\nmemory: \
             {{ consolidate: {{ enabled: true }} }}\n"
        )
    };
    let on = text("project-memory: true");
    let errors = review(&daemon, &read, &on)["validation"]["errors"].clone();
    assert_eq!(errors.as_array().unwrap().len(), 1, "{errors}");
    assert_eq!(errors[0]["path"], json!("memory.consolidate.workflow"));
    let message = errors[0]["message"].as_str().unwrap();
    assert!(message.contains("'memory-consolidate' is not one of them"), "{message}");
    // With the feature off nothing would run, so nothing is missing.
    assert_eq!(review(&daemon, &read, &text(""))["validation"]["errors"], json!([]));

    let shipped = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    for name in ["workflows/memory-consolidate.yaml", "templates/memory/consolidate.md"] {
        workspace.write(name, &std::fs::read_to_string(shipped.join(name)).unwrap());
    }
    assert_eq!(review(&daemon, &read, &on)["validation"]["errors"], json!([]));
    daemon.stopped();
}
