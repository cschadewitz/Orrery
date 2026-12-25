//! Orrery against the installed Gemini CLI (#705), with a scripted model in place of Gemini's API, so no
//! account, key or model spend is involved.
//!
//! From packages/cli/test/gemini-acp-acceptance-705.test.ts. As there, the tests run where
//! `ORRERY_GEMINI_CLI` names the CLI's entry point. Each effect is a file that a call writes in the
//! workspace, read independently of anything Gemini or Orrery reports. Orrery's launch profile for Gemini
//! and its findings (packages/agents/src/agent-profiles/gemini-cli.ts) have no caller in the daemon, so
//! [`Gemini::agent`] says what the profile does.
//!
//! Orrery installs no hook in Gemini. What is observed is the part Orrery can and cannot see:
//! - **Connectivity (tier A)**: the qualified version opens an Orrery session with a Gemini home of its
//!   own, streams the turn, is cancelled while it waits on Orrery, and closes.
//! - **Approvals (tier B)**: a shell call asks Orrery; an Orrery allow runs it once, answered with Gemini's
//!   one-time option, so the next call asks again; a deny, a person's refusal and a cancelled ask do not run
//!   it. An edit to an existing file goes through Orrery's own file boundary (`fs/*`); creating a new file
//!   there fails on Gemini's side (pinned).
//! - **Outside Orrery (pinned, so a change is noticed)**: `list_directory`, `glob` and `read_file` never ask,
//!   and `read_file` makes no `fs/*` call; "Allow for this session" covers every later call with the same
//!   command prefix; an "always allow" policy saved in the user's Gemini home, or `--yolo` in a trusted
//!   workspace, runs calls that Orrery never hears about (an untrusted workspace keeps Gemini in its default
//!   mode).

use std::path::Path;
use std::rc::Rc;

use orrery_contracts::acp::PermissionOptionKind::{AllowAlways, RejectOnce};
use orrery_contracts::agents::OpenSessionOptions;
use orrery_testkit::TempWorkspace;
use serde_json::{Value, json};

use super::installed::{
    Connected, Person, answer, body_of, call, connect, option_of, picks, reached, script, serve, steps_of,
};
use super::{mkdir, text};
use crate::common::{Here, agent, json_of, turn};

/// The version that Orrery has qualified.
const VERSION: &str = "0.70.0";

fn installed(test: impl AsyncFnOnce(Gemini)) {
    super::installed::installed("ORRERY_GEMINI_CLI", async |entry| test(Gemini::new(entry).await).await);
}

/// The steps that run these commands with Gemini's tool, as one prompt.
fn shell(commands: &[&str]) -> String {
    let steps = commands
        .iter()
        .map(|command| call("run_shell_command", json!({ "command": command })));
    script(steps.collect())
}

/// Gemini's API as far as the CLI needs it: it plays the latest scripted prompt, step k after k tool results,
/// and then says "done".
async fn model() -> String {
    serve(|request| async move {
        let path = request.uri().to_string();
        let asked = body_of(request).await;
        if path.contains(":countTokens") {
            return answer(200, "application/json", json!({ "totalTokens": 1 }).to_string());
        }
        let parts = |content: &Value| content["parts"].as_array().cloned().unwrap_or_default();
        let prompt = |content: &Value| parts(content).iter().find_map(|part| steps_of(part["text"].as_str()?));
        let contents = asked["contents"].as_array().map_or(&[][..], Vec::as_slice);
        let at = contents.iter().rposition(|content| prompt(content).is_some());
        let steps = at.and_then(|at| prompt(&contents[at])).unwrap_or_default();
        let since = contents[at.unwrap_or(0)..].iter().flat_map(parts);
        let results = since.filter(|part| part.get("functionResponse").is_some()).count();
        let part = match &steps[results]["tools"][0] {
            Value::Null => json!({ "text": "done" }),
            tool => json!({ "functionCall": tool }),
        };
        let chunk = json!({
            "candidates": [{ "content": { "role": "model", "parts": [part] }, "finishReason": "STOP", "index": 0 }],
            "usageMetadata": { "promptTokenCount": 1, "candidatesTokenCount": 1, "totalTokenCount": 2 },
        });
        if path.contains("streamGenerateContent") {
            answer(200, "text/event-stream", format!("data: {chunk}\n\n"))
        } else {
            answer(200, "application/json", chunk.to_string())
        }
    })
    .await
}

/// The installed Gemini CLI, with a home of its own and the scripted model as its API.
struct Gemini {
    entry: String,
    model: String,
    root: TempWorkspace,
}

impl Gemini {
    async fn new(entry: String) -> Self {
        let root = TempWorkspace::new();
        for dir in ["work", "gemini-home"] {
            mkdir(root.join(dir));
        }
        Gemini {
            entry,
            model: model().await,
            root,
        }
    }

    fn work(&self, file: &str) -> String {
        text(self.root.join("work").join(file))
    }

    /// What a call left in this file of the workspace.
    fn left(&self, file: &str) -> Option<String> {
        std::fs::read_to_string(self.work(file)).ok()
    }

    async fn open(&self, permissions: Value, more_args: &[&str], person: Person) -> Connected {
        let args = [&[self.entry.as_str(), "--acp"], more_args].concat();
        let agent = agent(json!({
            "id": "gemini",
            "command": "node",
            "args": args,
            "env": {
                "GEMINI_CLI_HOME": text(self.root.join("gemini-home")),
                "GOOGLE_GEMINI_BASE_URL": self.model,
                "GEMINI_API_KEY": "orrery-705-test",
                // One model, so Gemini's model router does not call the stand-in first.
                "GEMINI_MODEL": "gemini-2.5-pro",
                "NO_PROXY": "127.0.0.1",
                "no_proxy": "127.0.0.1",
            },
            "permissions": permissions,
        }));
        let options = OpenSessionOptions::new(Here::new(), agent, text(self.root.join("work")));
        connect(options, Vec::new(), person).await.expect("a session")
    }

    /// With no rule, and a person who refuses.
    async fn plain(&self) -> Connected {
        self.open(json!({ "rules": [] }), &[], picks(RejectOnce)).await
    }
}

fn rule(matches: Value, decision: &str) -> Value {
    json!({ "rules": [{ "match": matches, "decision": decision }] })
}

/// The updates that say a tool call came to this.
fn calls(connected: &Connected, status: &str) -> Vec<Value> {
    let updates = connected.updates().into_iter();
    updates
        .filter(|update| update["sessionUpdate"] == "tool_call_update" && update["status"] == status)
        .collect()
}

mod connectivity {
    use super::*;

    #[test]
    fn runs_a_version_that_orrery_has_qualified() {
        installed(async |gemini| {
            let package = Path::new(&gemini.entry).ancestors().nth(2).expect("a package");
            let package = std::fs::read_to_string(package.join("package.json")).expect("its package.json");
            let package = orrery_js::json::parse(&package).expect("JSON");
            assert_eq!(package["version"], VERSION);
        });
    }

    #[test]
    fn opens_a_session_streams_the_turn_and_closes() {
        installed(async |gemini| {
            let connected = gemini.plain().await;
            assert_eq!(connected.prompt(&script(json!([]))).await, "end_turn");
            assert_eq!(connected.said(), "done");
            connected.close().await;
        });
    }

    #[test]
    fn cancels_a_turn_that_waits_on_orrery_and_the_call_does_not_run() {
        installed(async |gemini| {
            let never: Person = Rc::new(|_, _| Box::pin(std::future::pending()));
            let connected = gemini.open(json!({ "rules": [] }), &[], never).await;
            let prompt = shell(&["echo cancelled >> cancelled.txt"]);
            let turn = turn(&connected.session, &prompt, Default::default());
            reached(|| !connected.asks().is_empty()).await;
            connected.session.cancel().await.expect("a cancel");
            let ended = turn.await.expect("a turn").expect("a turn");
            assert_eq!(json_of(&ended.stop_reason), "cancelled");
            assert_eq!(gemini.left("cancelled.txt"), None);
            connected.close().await;
        });
    }
}

mod approvals {
    use super::*;

    #[test]
    fn runs_a_call_that_orrery_allows_once_and_asks_again_for_the_next() {
        installed(async |gemini| {
            let marked = json!({ "kind": "execute", "titlePattern": "^echo orrery-705 >> " });
            let connected = gemini.open(rule(marked, "allow"), &[], picks(RejectOnce)).await;
            let command = "echo orrery-705 >> allowed.txt";
            connected.prompt(&shell(&[command, command])).await;
            assert_eq!(gemini.left("allowed.txt").as_deref(), Some("orrery-705\norrery-705\n"));
            // Two asks, both allowed by the rule: the first did not become a Gemini session grant.
            assert_eq!(connected.decisions(), ["allow", "allow"]);
            assert_eq!(connected.asks(), Vec::<Value>::new());
            connected.close().await;
        });
    }

    #[test]
    fn does_not_run_a_call_that_a_rule_denies_or_the_person_refuses() {
        installed(async |gemini| {
            let denied = json!({ "kind": "execute", "titlePattern": "^echo denied" });
            let connected = gemini.open(rule(denied, "deny"), &[], picks(RejectOnce)).await;
            let commands = ["echo denied >> denied.txt", "echo refused >> refused.txt"];
            connected.prompt(&shell(&commands)).await;
            assert_eq!([gemini.left("denied.txt"), gemini.left("refused.txt")], [None, None]);
            assert_eq!(connected.decisions(), ["deny", "ask:reject_once"]);
            let asks = connected.asks();
            assert_eq!(asks.len(), 1);
            // What Gemini offers on a shell call: Orrery's engine shows a person only the one-time pair.
            let options = asks[0]["options"].as_array().expect("options").iter();
            let options: Vec<_> = options
                .map(|option| (option["optionId"].clone(), option["kind"].clone()))
                .collect();
            let offered = [
                ("proceed_always", "allow_always"),
                ("proceed_once", "allow_once"),
                ("cancel", "reject_once"),
            ];
            assert_eq!(options, offered.map(|(id, kind)| (json!(id), json!(kind))));
            let asked = &asks[0]["toolCall"];
            assert_eq!([&asked["kind"], &asked["title"]], ["execute", commands[1]]);
            connected.close().await;
        });
    }

    #[test]
    fn edits_an_existing_file_through_orrerys_file_boundary_once_orrery_allows_it() {
        installed(async |gemini| {
            gemini.root.write("work/edited.txt", "before");
            let edits = json!({ "kind": "edit", "scope": "workspace" });
            let connected = gemini.open(rule(edits, "allow"), &[], picks(RejectOnce)).await;
            let write = json!({ "file_path": gemini.work("edited.txt"), "content": "orrery-705" });
            connected.prompt(&script(json!([call("write_file", write)]))).await;
            assert_eq!(gemini.left("edited.txt").as_deref(), Some("orrery-705"));
            // Gemini reads the file through Orrery, asks, then reads and writes it through Orrery, each file
            // operation decided by Orrery's policy on its own (#703).
            assert_eq!(connected.decisions(), ["fs:allow", "allow", "fs:allow", "fs:allow"]);
            assert_eq!(calls(&connected, "completed").len(), 1);
            connected.close().await;
        });
    }

    /// Gemini reads the file through Orrery first to see whether it exists. Orrery answers a missing file with
    /// ACP's not-found error (#1006), but Gemini 0.70.0 recognises a missing file only when the error is a
    /// JavaScript Error carrying that text (`AcpFileSystemService.normalizeFileSystemError`), and its ACP
    /// connection rejects with the plain JSON-RPC error object. So the write fails before Gemini asks. When a
    /// Gemini version takes the not-found answer, this test fails and the coverage page's row goes.
    #[test]
    fn cannot_create_a_new_file_through_orrerys_file_boundary() {
        installed(async |gemini| {
            let edits = json!({ "kind": "edit", "scope": "workspace" });
            let connected = gemini.open(rule(edits, "allow"), &[], picks(RejectOnce)).await;
            let write = json!({ "file_path": gemini.work("new.txt"), "content": "orrery-705" });
            connected.prompt(&script(json!([call("write_file", write)]))).await;
            assert_eq!(gemini.left("new.txt"), None);
            // The existence checks reached Orrery and were allowed; nothing was asked or written.
            assert_eq!(connected.decisions(), ["fs:allow", "fs:allow"]);
            let failed = calls(&connected, "failed");
            assert_eq!(failed.len(), 1);
            let content = failed[0]["content"].to_string();
            let said = "Error checking existing file: Resource not found: ";
            assert!(content.contains(said), "{content}");
            connected.close().await;
        });
    }
}

/// Pinned, so that a change shows.
mod outside_orrery {
    use super::*;

    #[test]
    fn lists_and_reads_without_asking_orrery_or_reading_through_it() {
        installed(async |gemini| {
            gemini.root.write("work/seen.txt", "x");
            let connected = gemini.plain().await;
            let steps = json!([
                call("list_directory", json!({ "dir_path": "." })),
                call("glob", json!({ "pattern": "*.txt" })),
                call("read_file", json!({ "file_path": gemini.work("seen.txt") })),
            ]);
            connected.prompt(&script(steps)).await;
            let ran = calls(&connected, "completed");
            let ran = ran.iter().map(|update| update["toolCallId"].as_str().expect("an id"));
            let ran: Vec<_> = ran.map(|id| id.split("__").next().expect("a name")).collect();
            assert_eq!(ran, ["list_directory", "glob", "read_file"]);
            assert_eq!(connected.decisions(), super::super::NONE);
            connected.close().await;
        });
    }

    #[test]
    fn stops_asking_for_a_command_prefix_once_a_person_picks_geminis_session_option() {
        installed(async |gemini| {
            let always: Person = Rc::new(|request, _| {
                let option = option_of(&request, AllowAlways);
                assert_eq!(option.as_deref(), Some("proceed_always"));
                Box::pin(async move { option })
            });
            let connected = gemini.open(json!({ "rules": [] }), &[], always).await;
            let commands = ["echo first >> first.txt", "echo second >> second.txt"];
            connected.prompt(&shell(&commands)).await;
            assert_eq!(gemini.left("first.txt").as_deref(), Some("first\n"));
            assert_eq!(gemini.left("second.txt").as_deref(), Some("second\n"));
            // Only the first call reached Orrery.
            assert_eq!(connected.decisions(), ["ask:allow_always"]);
            connected.close().await;
        });
    }

    #[test]
    fn runs_calls_orrery_never_hears_about_under_a_policy_saved_in_the_gemini_home() {
        installed(async |gemini| {
            let policy = r#"[[rule]]
decision = "allow"
priority = 950
toolName = "run_shell_command"
commandPrefix = [ "echo" ]
allowRedirection = true
"#;
            let saved = "gemini-home/.gemini/policies/auto-saved.toml";
            gemini.root.write(saved, policy);
            let connected = gemini.plain().await;
            connected.prompt(&shell(&["echo saved >> saved.txt"])).await;
            assert_eq!(gemini.left("saved.txt").as_deref(), Some("saved\n"));
            assert_eq!(connected.decisions(), super::super::NONE);
            connected.close().await;
        });
    }

    #[test]
    fn keeps_asking_in_yolo_mode_while_the_workspace_is_untrusted_and_stops_once_it_is_trusted() {
        installed(async |gemini| {
            let none = json!({ "rules": [] });
            let untrusted = gemini.open(none.clone(), &["--yolo"], picks(RejectOnce)).await;
            untrusted.prompt(&shell(&["echo yolo >> untrusted.txt"])).await;
            assert_eq!(gemini.left("untrusted.txt"), None);
            assert_eq!(untrusted.decisions(), ["ask:reject_once"]);
            untrusted.close().await;

            let trusted = gemini.open(none, &["--yolo", "--skip-trust"], picks(RejectOnce)).await;
            trusted.prompt(&shell(&["echo yolo >> trusted.txt"])).await;
            assert_eq!(gemini.left("trusted.txt").as_deref(), Some("yolo\n"));
            assert_eq!(trusted.decisions(), super::super::NONE);
            trusted.close().await;
        });
    }
}
