//! The release canary audit (#363) of the daemon as a program: what it answers and prints about a run never
//! holds a sensitive launch value, and neither does a public file of its store. Every canary is synthetic.
//! Encrypted private records are checked for plaintext only.
//!
//! From packages/cli/test/sensitive-release-canaries.test.ts, whose commands ask a daemon for the same.
#![cfg(unix)]

use std::time::{Duration, Instant};

use orrery_base::{Json, json};
use orrery_js::json::stringify;
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;

use crate::daemon::Daemon;

// Every third tail character is i/l/o/u: no ULID or hex digest can contain a window of it.
const TOKEN: &str = "SYNTHETIC-CANARY-CLITOKEN-r4uM8lQ2oV6iX9uB";
const COPY: &str = "SYNTHETIC-CANARY-CLICOPY-z1iT5oK8lN3uD7iF";

const SHIP: &str = r#"
id: ship
name: Ship
version: "1"
inputSchema:
  fields:
    token: { type: string, sensitive: true }
    strict: { type: string, sensitive: true, pattern: "^never$" }
start: s
nodes:
  s: { type: start }
  copy: { type: set, vars: { copied: "=vars.token" } }
  gate: { type: gate, question: "Ship {{vars.token}} as {{vars.copied}}?", options: [ship, stop] }
  done: { type: end, outcome: success }
edges: [{ from: s, to: copy }, { from: copy, to: gate }, { from: gate, to: done }]
"#;

/// Any six-character window of a canary's tail, ignoring case, counts as printed.
fn exposed(text: &str) -> Vec<String> {
    let text = text.to_lowercase();
    let windows = [TOKEN, COPY].into_iter().flat_map(|canary| {
        let tail = canary.rsplit('-').next().unwrap().to_lowercase();
        let windows = 0..tail.len() - 5;
        windows.map(|at| tail[at..at + 6].to_owned()).collect::<Vec<_>>()
    });
    windows.filter(|window| text.contains(window)).collect()
}

fn serving() -> (TempWorkspace, Daemon) {
    let workspace = TempWorkspace::with_config("workflows: [ship.yaml]\ntemplates: []\nhumanInput: { mode: pause }\n");
    workspace.write("ship.yaml", SHIP);
    let daemon = Daemon::serve(&workspace, &[]);
    (workspace, daemon)
}

#[test]
fn a_run_from_its_start_to_its_end_shows_redaction_markers_and_stores_no_value_in_the_clear() {
    let (workspace, daemon) = serving();
    let token = daemon.token();
    let mut answers = Vec::new();
    let mut call = |method: &str, params: Json| {
        let answer = daemon.call(method, Some(&token), params).1;
        assert_eq!(answer["ok"], json!(true), "{method}: {answer}");
        answers.push(stringify(&answer));
        answer["result"].clone()
    };
    let started = call(
        "runs.start",
        json!({ "workflowId": "ship", "vars": { "token": TOKEN } }),
    );
    let run = json!({ "runId": started["runId"] });
    let mut until = |status: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let got = call("runs.get", run.clone());
            if got["run"]["status"] == json!(status) {
                break;
            }
            assert!(Instant::now() < deadline, "{got}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    until("waiting");
    let asked = daemon.call("inputs.list", Some(&token), run.clone()).1;
    let input = &asked["result"]["inputs"][0];
    let answer = json!({ "requestId": input["id"], "optionId": "ship" });
    let answered = daemon.call("inputs.answer", Some(&token), answer).1;
    assert_eq!(answered["ok"], json!(true), "{answered}");
    until("succeeded");
    call("runs.events", run.clone());
    call("runs.list", json!({}));
    answers.extend([stringify(&asked), stringify(&answered)]);

    let (_, printed) = daemon.stop();
    let shown = answers.join("\n") + &printed;
    assert!(shown.contains("Ship [REDACTED] as [REDACTED]?"), "{shown}");
    assert_eq!(exposed(&shown), [""; 0]);

    // Public store files carry no plaintext. Private records exist and are ciphertext.
    let stored = workspace.list("");
    assert!(
        stored.iter().any(|file| file.starts_with(".orrery/private-")),
        "{stored:?}"
    );
    for file in stored {
        let path = workspace.join(&file);
        if path.is_dir() || file.ends_with(".yaml") {
            continue;
        }
        let text = std::fs::read(path).unwrap();
        assert_eq!(exposed(&String::from_utf8_lossy(&text)), [""; 0], "{file}");
    }
}

#[test]
fn a_malformed_sensitive_input_is_refused_without_the_value_or_the_pattern() {
    let (_workspace, daemon) = serving();
    let launch = json!({ "workflowId": "ship", "vars": { "token": TOKEN, "strict": COPY } });
    let (_, refused) = daemon.call("runs.start", Some(&daemon.token()), launch);
    assert_eq!(refused["error"]["code"], json!("WORKFLOW_INPUT_INVALID"), "{refused}");
    let (_, printed) = daemon.stop();
    let shown = stringify(&refused) + &printed;
    assert!(shown.contains("vars.strict"), "{shown}");
    assert_eq!(exposed(&shown), [""; 0]);
    assert!(!shown.contains("^never$"), "{shown}");
}
