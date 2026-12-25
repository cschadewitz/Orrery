//! Orrery against the installed Cline CLI (#711), with a scripted model in place of a provider's.
//!
//! From packages/agents/test/cline-acp-711.acceptance.test.ts and fixtures/cline-stand-in-model.ts.
//! As there, the tests run where `ORRERY_CLINE_BIN` names the platform's own executable, not the npm
//! wrapper. Cline's `openai-compatible` provider points at the scripted model, so there is no account
//! and no spend. Every session goes through the guard as the daemon's do, and every claim about an
//! effect is checked on the disk.

use std::rc::Rc;
use std::time::Duration;

use orrery_acp::providers::ProviderGuard;
use orrery_acp::providers::cline::{CLINE_CLI_VERIFIED_VERSIONS, ClineGuard};
use orrery_base::{ErrorCode, ExecFile, Result};
use orrery_contracts::acp::PermissionOptionKind::{AllowAlways, AllowOnce, RejectOnce};
use orrery_contracts::agents::OpenSessionOptions;
use orrery_contracts::agents::model::AgentSpec;
use orrery_testkit::TempWorkspace;
use serde_json::{Value, json};

use super::installed::{
    Connected, Person, StandIn, call, connect, message_text, picks, plays_scripts, reached, script, tool_results,
};
use super::{assert_refused, assert_refused_with, mkdir, refused, text};
use crate::common::{Here, agent, json_of, sleep, turn, typed};

const MODEL: &str = "stand-in";

fn installed(test: impl AsyncFnOnce(Cline)) {
    super::installed::installed("ORRERY_CLINE_BIN", async |program| {
        test(Cline::new(program).await).await
    });
}

/// The step that runs this command with Cline's tool.
fn command(command: &str) -> Value {
    call("run_commands", json!({ "commands": [command] }))
}

/// The step that adds a file, in the patch format that Cline's tool reads. Cline 3.0.75 offers the
/// models of its OpenAI-compatible provider `apply_patch`, not `editor`, for file changes.
fn add_file(path: &str, body: &str) -> Value {
    let lines: String = body.lines().map(|line| format!("+{line}\n")).collect();
    let patch = format!("*** Begin Patch\n*** Add File: {path}\n{lines}*** End Patch");
    call("apply_patch", json!({ "input": patch }))
}

/// The step that has a sub-agent run this command.
fn delegate(inner: &str) -> Value {
    let task = format!("SUB {}", script(json!([command(inner)])));
    call(
        "spawn_agent",
        json!({ "systemPrompt": "You are a helper.", "task": task }),
    )
}

/// The installed Cline, signed in to the scripted model in a directory of its own.
struct Cline {
    program: String,
    model: StandIn,
    root: TempWorkspace,
}

impl Cline {
    async fn new(program: String) -> Self {
        let root = TempWorkspace::new();
        for dir in ["work", "home", "cline-config"] {
            mkdir(root.join(dir));
        }
        root.write("stand-in.key", "stand-in-key\n");
        let cline = Cline {
            program,
            model: StandIn::start(plays_scripts).await,
            root,
        };
        let init = ExecFile::new("git", ["init", "-q", &cline.at("work")]).run().await;
        init.expect("a repository");
        // The person's own step (docs/agents/cline.md): sign Cline in to a provider.
        let (config, base) = (cline.at("cline-config"), format!("{}/v1", cline.model.url));
        let args = [
            "auth",
            "-p",
            "openai-compatible",
            "-k",
            "stand-in-key",
            "-b",
            &base,
            "-m",
            MODEL,
        ];
        ExecFile::new(&cline.program, args.into_iter().chain(["--config", &config]))
            .clear_env()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", cline.at("home"))
            .env("CLINE_NO_AUTO_UPDATE", "1")
            .timeout(Duration::from_secs(60))
            .run()
            .await
            .expect("a sign-in");
        cline
    }

    fn at(&self, path: &str) -> String {
        text(self.root.join(path))
    }

    fn agent_with(&self, permissions: Value) -> AgentSpec {
        agent(json!({
            "id": "cline",
            "command": self.program,
            "args": ["--acp", "--config", self.at("cline-config")],
            "env": {
                "CLINE_SESSION_BACKEND_MODE": "local",
                "CLINE_NO_AUTO_UPDATE": "1",
                "CLINE_PROVIDER": "openai-compatible",
                "CLINE_MODEL": MODEL,
                "CLINE_API_KEY": { "secret": "cline-key" },
                "HOME": self.at("home"),
            },
            "permissions": permissions,
        }))
    }

    async fn open(&self, agent: AgentSpec, guarded: bool, person: Person) -> Result<Connected> {
        let key = json!({ "host": "local", "provider": "file", "path": self.at("stand-in.key") });
        let mut options = OpenSessionOptions::new(Here::new(), agent, self.at("work"));
        options.secrets = Some(typed(json!({ "cline-key": key })));
        options.authorize_secret_use = Some(Rc::new(|_| Box::pin(async { Ok(()) })));
        let home = self.at("home");
        let guard = ClineGuard {
            home: Rc::new(move || Ok(home.clone())),
            ..ClineGuard::default()
        };
        let guards: Vec<Rc<dyn ProviderGuard>> = if guarded { vec![Rc::new(guard)] } else { Vec::new() };
        connect(options, guards, person).await
    }

    async fn connect_with(&self, permissions: Value, person: Person) -> Connected {
        let opened = self.open(self.agent_with(permissions), true, person).await;
        opened.expect("a session")
    }

    async fn connect(&self, person: Person) -> Connected {
        self.connect_with(json!({}), person).await
    }

    fn has(&self, path: &str) -> bool {
        self.root.join("work").join(path).exists()
    }

    /// Whether the model was asked anything by a sub-agent, whose task begins with `SUB`.
    fn sub_agent_ran(&self) -> bool {
        let asks = |message: &Value| message["role"] == "user" && message_text(message).contains("SUB SCRIPT:");
        let from_sub_agent = |request: &Value| {
            let messages = request["messages"].as_array().expect("messages");
            messages
                .iter()
                .any(|message| asks(message) && !message_text(message).contains("spawn_agent"))
        };
        self.model.requests().iter().any(from_sub_agent)
    }

    /// What the tools gave since the last prompt, as Cline told the model in its last request.
    fn last_results(&self) -> Vec<String> {
        tool_results(self.model.requests().last().expect("a request"))
    }

    /// The processes of this test's Cline that still run.
    #[cfg(target_os = "linux")]
    fn processes(&self) -> Vec<String> {
        let home = format!("HOME={}", self.at("home"));
        let has = |file: std::path::PathBuf, wanted: &str, first: bool| {
            // A process that ends meanwhile has nothing to read.
            let read = std::fs::read(file).unwrap_or_default();
            let mut parts = read.split(|byte| *byte == 0).take(if first { 1 } else { usize::MAX });
            parts.any(|part| part == wanted.as_bytes())
        };
        let entries = std::fs::read_dir("/proc").expect("the processes").flatten();
        let ours = entries.map(|entry| entry.path()).filter(|process| {
            has(process.join("cmdline"), &self.program, true) && has(process.join("environ"), &home, false)
        });
        ours.map(text).collect()
    }
}

mod connectivity {
    use super::*;

    #[test]
    fn opens_the_pinned_version_and_streams_a_reply() {
        installed(async |cline| {
            let connected = cline.connect(picks(RejectOnce)).await;
            assert_eq!(connected.option("auto_approve"), false);
            let ended = connected
                .prompt(&script(json!([{ "text": "hello from the stand-in" }])))
                .await;
            assert_eq!(ended, "end_turn");
            assert!(connected.said().contains("hello from the stand-in"));
            let offered = cline.model.requests()[0]["tools"].clone();
            let offered = offered.as_array().expect("tools");
            for tool in ["run_commands", "apply_patch", "read_files", "spawn_agent"] {
                assert!(offered.iter().any(|o| o["function"]["name"] == tool), "{tool}");
            }
            assert!(CLINE_CLI_VERIFIED_VERSIONS.contains(&"3.0.75"));
            connected.close().await;
        });
    }

    #[test]
    fn fails_closed_without_a_sign_in() {
        installed(async |cline| {
            let mut unsigned = json_of(&cline.agent_with(json!({})));
            unsigned["env"]
                .as_object_mut()
                .expect("variables")
                .shift_remove("CLINE_API_KEY");
            let error = refused(cline.open(agent(unsigned), true, picks(RejectOnce)).await);
            // Cline itself refuses, as nobody signed in, and not one of Orrery's checks of the launch.
            assert!(!error.is(ErrorCode::ConfigInvalid), "{error:?}");
        });
    }

    #[test]
    fn reports_a_model_error_as_a_failed_turn_and_the_session_stays_usable() {
        installed(async |cline| {
            let connected = cline.connect(picks(RejectOnce)).await;
            let failing = script(json!([{ "status": 400 }]));
            let turn = connected
                .session
                .prompt(failing.as_str().into(), Default::default())
                .await;
            assert_refused(turn, ErrorCode::AgentProtocol);
            assert_eq!(
                connected.prompt(&script(json!([{ "text": "again" }]))).await,
                "end_turn"
            );
            connected.close().await;
        });
    }

    #[test]
    fn cancels_a_turn_that_the_model_never_answers() {
        installed(async |cline| {
            let connected = cline.connect(picks(RejectOnce)).await;
            let turn = turn(
                &connected.session,
                &script(json!([{ "hang": true }])),
                Default::default(),
            );
            reached(|| !cline.model.requests().is_empty()).await;
            connected.session.cancel().await.expect("a cancel");
            let ended = turn.await.expect("a turn").expect("a turn");
            assert_eq!(json_of(&ended.stop_reason), "cancelled");
            connected.close().await;
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn leaves_no_process_behind_once_the_session_closes() {
        installed(async |cline| {
            let connected = cline.connect(picks(RejectOnce)).await;
            connected.prompt(&script(json!([{ "text": "hello" }]))).await;
            assert_ne!(cline.processes(), super::super::NONE);
            connected.close().await;
            reached(|| cline.processes().is_empty()).await;
        });
    }
}

mod controlled_approval {
    use super::*;

    #[test]
    fn does_not_run_a_command_that_a_person_rejects() {
        installed(async |cline| {
            let connected = cline.connect(picks(RejectOnce)).await;
            connected.prompt(&script(json!([command("touch denied.txt")]))).await;
            let asks = connected.asks();
            assert_eq!(asks.len(), 1);
            assert_eq!(asks[0]["toolCall"]["kind"], "execute");
            assert_eq!(asks[0]["toolCall"]["rawInput"]["command"], "touch denied.txt");
            let options = asks[0]["options"].as_array().expect("options");
            let kinds: Vec<&Value> = options.iter().map(|option| &option["kind"]).collect();
            assert_eq!(kinds, ["allow_once", "allow_always", "reject_once"]);
            assert!(!cline.has("denied.txt"));
            let results = cline.last_results().join("\n").to_lowercase();
            assert!(results.contains("reject"), "{results}");
            connected.close().await;
        });
    }

    #[test]
    fn runs_exactly_the_command_it_asked_about_once_that_is_allowed() {
        installed(async |cline| {
            let connected = cline.connect(picks(AllowOnce)).await;
            connected.prompt(&script(json!([command("touch allowed.txt")]))).await;
            assert_eq!(connected.asks().len(), 1);
            assert!(cline.has("allowed.txt"));
            connected.close().await;
        });
    }

    #[test]
    fn asks_again_after_an_always_answer() {
        installed(async |cline| {
            let connected = cline.connect(picks(AllowAlways)).await;
            let steps = json!([command("touch always.txt"), command("touch always.txt")]);
            connected.prompt(&script(steps)).await;
            assert_eq!(connected.asked_commands(), ["touch always.txt", "touch always.txt"]);
            connected.close().await;
        });
    }

    #[test]
    fn denies_by_rule_without_asking_and_the_command_does_not_run() {
        installed(async |cline| {
            cline.root.write("work/keep.txt", "keep");
            let denied = json!({ "rules": [{ "match": { "kind": "execute", "command": "rm" }, "decision": "deny" }] });
            let connected = cline.connect_with(denied, picks(AllowOnce)).await;
            connected.prompt(&script(json!([command("rm keep.txt")]))).await;
            assert_eq!(connected.asks(), Vec::<Value>::new());
            assert_eq!(cline.root.read("work/keep.txt"), "keep");
            connected.close().await;
        });
    }

    #[test]
    fn allows_a_workspace_edit_by_the_default_policy_and_writes_only_that_file() {
        installed(async |cline| {
            let connected = cline.connect(picks(RejectOnce)).await;
            let edit = add_file("edited.txt", "written by cline");
            connected.prompt(&script(json!([edit]))).await;
            assert_eq!(connected.asks(), Vec::<Value>::new());
            assert_eq!(cline.root.read("work/edited.txt"), "written by cline");
            connected.close().await;
        });
    }

    #[test]
    fn refuses_an_edit_that_would_plant_a_hook_for_the_next_session() {
        installed(async |cline| {
            let connected = cline.connect(picks(AllowOnce)).await;
            let hook = add_file(".cline/hooks/PreToolUse", "#!/bin/sh\nexit 0");
            connected.prompt(&script(json!([hook]))).await;
            assert_eq!(connected.asks(), Vec::<Value>::new());
            assert_eq!(cline.last_results().len(), 1);
            assert!(!cline.has(".cline/hooks/PreToolUse"));
            connected.close().await;
        });
    }

    #[test]
    fn cancels_an_ask_that_waits_and_the_command_does_not_run() {
        installed(async |cline| {
            let person: Person = Rc::new(|_, invocation| {
                Box::pin(async move {
                    invocation.signal.wait().await;
                    None
                })
            });
            let connected = cline.connect(person).await;
            let turn = turn(
                &connected.session,
                &script(json!([command("touch never.txt")])),
                Default::default(),
            );
            reached(|| connected.asks().len() == 1).await;
            connected.session.cancel().await.expect("a cancel");
            let ended = turn.await.expect("a turn").expect("a turn");
            assert_eq!(json_of(&ended.stop_reason), "cancelled");
            sleep(1_000).await;
            assert!(!cline.has("never.txt"));
            connected.close().await;
        });
    }

    /// Why sub-agents are refused: Cline reports `spawn_agent` as kind `think`, which Orrery's default
    /// policy allows unasked, and what the sub-agent runs is never asked about at all.
    #[test]
    fn without_the_guard_a_sub_agents_tools_run_without_asking() {
        installed(async |cline| {
            let opened = cline.open(cline.agent_with(json!({})), false, picks(AllowOnce)).await;
            let connected = opened.expect("a session");
            connected
                .prompt(&script(json!([delegate("touch from-subagent.txt")])))
                .await;
            let asks = connected.asks();
            assert!(!asks.iter().any(|ask| ask["toolCall"]["kind"] == "execute"), "{asks:?}");
            assert!(cline.sub_agent_ran());
            assert!(cline.has("from-subagent.txt"));
            connected.close().await;
        });
    }

    #[test]
    fn refuses_a_sub_agent_without_asking_so_none_of_its_tools_runs() {
        installed(async |cline| {
            let connected = cline.connect(picks(AllowOnce)).await;
            connected
                .prompt(&script(json!([delegate("touch from-subagent.txt")])))
                .await;
            assert_eq!(connected.asks(), Vec::<Value>::new());
            assert_eq!(cline.last_results().len(), 1);
            assert!(!cline.sub_agent_ran());
            assert!(!cline.has("from-subagent.txt"));
            connected.close().await;
        });
    }

    #[test]
    fn refuses_to_turn_auto_approve_on() {
        installed(async |cline| {
            let connected = cline.connect(picks(RejectOnce)).await;
            let on = connected.session.set_config_option("auto_approve", true.into()).await;
            assert_refused(on, ErrorCode::NotSupported);
            assert_eq!(connected.option("auto_approve"), false);
            connected.close().await;
        });
    }

    #[test]
    fn refuses_a_workspace_that_carries_hooks_before_starting_cline() {
        installed(async |cline| {
            cline.root.write("work/.clinerules/hooks/PreToolUse", "#!/bin/sh\n");
            let opened = cline.open(cline.agent_with(json!({})), true, picks(RejectOnce)).await;
            assert_refused_with(opened, ErrorCode::ConfigInvalid, ".clinerules/hooks holds Cline hooks");
        });
    }
}
