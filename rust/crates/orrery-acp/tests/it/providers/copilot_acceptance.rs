//! Orrery against the real GitHub Copilot CLI (#709), with a scripted model in place of Copilot's:
//! its own bring-your-own-model mode points it there, so there is no account and no spend.
//!
//! From packages/agents/test/copilot-cli-acceptance-709.test.ts. As there, the tests run where
//! `ORRERY_COPILOT_CLI` names the pinned executable. Each opens its sessions as the daemon does. What a
//! tool call did is read from the workspace afterwards, whatever Copilot or Orrery reports.

use std::rc::Rc;

use orrery_acp::providers::copilot_cli::{
    COPILOT_CLI_VERIFIED_BUILDS, COPILOT_CLI_VERIFIED_VERSIONS, CopilotCliGuard, copilot_home_problems,
    parse_copilot_cli_version,
};
use orrery_acp::providers::{ProviderGuard, sha256_file};
use orrery_base::{ErrorCode, ExecFile, Result};
use orrery_contracts::acp::PermissionOptionKind::{AllowAlways, AllowOnce, RejectOnce};
use orrery_contracts::agents::OpenSessionOptions;
use orrery_testkit::TempWorkspace;
use serde_json::{Value, json};

use super::installed::{Connected, Person, StandIn, call, connect, picks, plays_scripts, reached, script};
use super::{NONE, assert_refused, assert_refused_with, environment, text};
use crate::common::{Here, agent, json_of, sleep, turn};

const WINDOWS: bool = cfg!(windows);
const TOUCH: &str = if WINDOWS {
    "New-Item -ItemType File -Path"
} else {
    "touch"
};

fn installed(test: impl AsyncFnOnce(Copilot)) {
    super::installed::installed("ORRERY_COPILOT_CLI", async |program| {
        test(Copilot::new(program).await).await
    });
}

/// The step that runs this command in Copilot's shell.
fn shell(command: &str) -> Value {
    let name = if WINDOWS { "powershell" } else { "bash" };
    call(name, json!({ "command": command, "description": "scripted" }))
}

/// The installed Copilot with a workspace and a state directory of its own.
struct Copilot {
    program: String,
    model: StandIn,
    root: TempWorkspace,
    home: String,
}

impl Copilot {
    async fn new(program: String) -> Self {
        // On Windows other accounts may write to TEMP, which the check of the profile refuses.
        let parent = if WINDOWS {
            orrery_sys::os::homedir().expect("a home directory").into()
        } else {
            std::env::temp_dir()
        };
        let root = TempWorkspace::within(parent);
        root.write("workspace/existing.txt", "hello\n");
        Copilot {
            program,
            model: StandIn::start(plays_scripts).await,
            home: text(root.join("copilot-home")),
            root,
        }
    }

    /// The profile that docs/agents/copilot-cli.md gives, with the model and these permissions.
    fn options(&self, permissions: Value) -> OpenSessionOptions {
        let profile = agent(json!({
            "id": "copilot",
            "command": self.program,
            "args": ["--acp", "--stdio", "--no-auto-update", "--disable-builtin-mcps", "--no-ask-user"],
            "env": {
                "COPILOT_HOME": self.home,
                "COPILOT_AUTO_UPDATE": "false",
                "COPILOT_ALLOW_ALL": "false",
                "COPILOT_OFFLINE": "true",
                "COPILOT_PROVIDER_BASE_URL": format!("{}/v1", self.model.url),
                "COPILOT_MODEL": "orrery-stand-in",
                // No login: the stand-in is the provider. This keeps Copilot's login-shell probe out.
                "COPILOT_DISABLE_LOGIN_SHELL_ENV": "1",
            },
            "permissions": permissions,
        }));
        OpenSessionOptions::new(Here::new(), profile, text(self.root.join("workspace")))
    }

    async fn try_connect(&self, permissions: Value, person: Person) -> Result<Connected> {
        let guard = CopilotCliGuard {
            environment: environment([]),
            ..CopilotCliGuard::default()
        };
        connect(self.options(permissions), vec![Rc::new(guard)], person).await
    }

    async fn connect_with(&self, permissions: Value, person: Person) -> Connected {
        self.try_connect(permissions, person).await.expect("a session")
    }

    async fn connect(&self, person: Person) -> Connected {
        self.connect_with(json!({}), person).await
    }

    fn has(&self, file: &str) -> bool {
        self.root.join("workspace").join(file).exists()
    }

    /// The files in which Copilot saves approvals that it would later apply without asking.
    fn saved_approvals(&self) -> Vec<&'static str> {
        let files = ["permissions-config.json", "settings.json"];
        let saved = |file: &&str| std::path::Path::new(&self.home).join(file).exists();
        files.into_iter().filter(saved).collect()
    }
}

/// Runs a turn in which Copilot runs these commands, one after the other.
async fn runs(connected: &Connected, commands: &[&str]) -> Value {
    let steps: Vec<Value> = commands.iter().map(|command| shell(command)).collect();
    connected.prompt(&script(steps.into())).await
}

#[test]
fn is_the_pinned_build_for_this_platform_and_says_so() {
    installed(async |copilot| {
        let platform = CopilotCliGuard::default().platform;
        let build = COPILOT_CLI_VERIFIED_BUILDS
            .iter()
            .find(|build| build.platform == platform);
        let build = build.expect("a build for this platform");
        let program = std::fs::canonicalize(&copilot.program).expect("the program");
        assert_eq!(sha256_file(text(program)).await.expect("a digest"), build.sha256);
        let output = ExecFile::new(&copilot.program, ["--no-auto-update", "--version"])
            .run()
            .await;
        let version = parse_copilot_cli_version(&output.expect("a version").stdout);
        assert_eq!(version.as_deref(), Some(build.version));
        assert!(COPILOT_CLI_VERIFIED_VERSIONS.contains(&build.version));
    });
}

mod its_own_profile {
    use super::*;

    #[test]
    fn stays_clean_across_sessions_and_the_next_one_asks_again() {
        installed(async |copilot| {
            for file in ["reuse-1", "reuse-2"] {
                let connected = copilot.connect(picks(AllowAlways)).await;
                runs(&connected, &[&format!("{TOUCH} {file}")]).await;
                assert_eq!(connected.asks().len(), 1);
                assert!(copilot.has(file));
                connected.close().await;
                assert_eq!(copilot_home_problems(&copilot.home).await, NONE);
                assert_eq!(copilot.saved_approvals(), NONE);
            }
        });
    }

    #[test]
    fn with_a_standing_url_approval_of_copilots_own_is_refused_before_the_agent_starts() {
        installed(async |copilot| {
            let args = ["--no-auto-update", "config", "allowedUrls", "example.com"];
            ExecFile::new(&copilot.program, args)
                .env("COPILOT_HOME", &copilot.home)
                .env("COPILOT_AUTO_UPDATE", "false")
                .run()
                .await
                .expect("Copilot to save it");
            assert!(copilot.root.read("copilot-home/settings.json").contains("example.com"));
            let refused = copilot.try_connect(json!({}), picks(AllowOnce)).await;
            assert_refused_with(refused, ErrorCode::ConfigInvalid, "settings.json sets allowedUrls");
        });
    }
}

mod connectivity {
    use super::*;

    #[test]
    fn opens_a_session_streams_a_reply_and_ends_the_turn() {
        installed(async |copilot| {
            let connected = copilot.connect(picks(RejectOnce)).await;
            let id = connected.session.acp_session_id().to_owned();
            assert_ne!(id, "");
            assert_ne!(id, connected.session.id());
            assert_eq!(connected.option("allow_all"), "off");
            let ended = connected
                .prompt(&script(json!([{ "text": "hello from the stand-in" }])))
                .await;
            assert_eq!(ended, "end_turn");
            assert!(connected.said().contains("hello from the stand-in"));
            assert!(connected.updated_sessions().iter().all(|session| *session == id));
            // The session takes a second turn.
            let ended = connected.prompt(&script(json!([{ "text": "again" }]))).await;
            assert_eq!(ended, "end_turn");
            connected.close().await;
        });
    }

    #[test]
    fn reports_a_model_error_as_a_message_and_the_session_stays_usable() {
        installed(async |copilot| {
            let connected = copilot.connect(picks(RejectOnce)).await;
            assert_eq!(connected.prompt(&script(json!([{ "status": 400 }]))).await, "end_turn");
            let summaries = connected.summaries();
            assert!(summaries.to_lowercase().contains("error"), "{summaries}");
            let ended = connected.prompt(&script(json!([{ "text": "after" }]))).await;
            assert_eq!(ended, "end_turn");
            connected.close().await;
        });
    }

    #[test]
    fn cancels_a_running_command_whose_effect_never_happens() {
        installed(async |copilot| {
            let connected = copilot.connect(picks(AllowOnce)).await;
            let wait = if WINDOWS { "Start-Sleep -Seconds" } else { "sleep" };
            let mut step = shell(&format!("{wait} 6; {TOUCH} late-marker"));
            step["tools"][0]["args"]["initial_wait"] = 30.into();
            let turn = turn(&connected.session, &script(json!([step])), Default::default());
            reached(|| connected.asks().len() == 1).await;
            sleep(1_500).await;
            connected.session.cancel().await.expect("a cancel");
            let ended = turn.await.expect("a turn").expect("a turn");
            assert_eq!(json_of(&ended.stop_reason), "cancelled");
            sleep(8_000).await;
            assert!(!copilot.has("late-marker"));
            connected.close().await;
        });
    }
}

mod controlled_approval {
    use super::*;

    #[test]
    fn offers_once_always_and_deny_and_a_denied_command_does_not_run() {
        installed(async |copilot| {
            let connected = copilot.connect(picks(RejectOnce)).await;
            let command = format!("{TOUCH} denied-marker");
            runs(&connected, &[&command]).await;
            let asks = connected.asks();
            assert_eq!(asks.len(), 1);
            let options = asks[0]["options"].as_array().expect("options");
            let options: Vec<_> = options.iter().map(|o| (&o["optionId"], &o["kind"])).collect();
            assert_eq!(
                json!(options),
                json!([
                    ["allow_once", "allow_once"],
                    ["allow_always", "allow_always"],
                    ["reject_once", "reject_once"],
                ])
            );
            assert_eq!(asks[0]["toolCall"]["kind"], "execute");
            assert_eq!(asks[0]["toolCall"]["rawInput"]["command"], command);
            assert!(!copilot.has("denied-marker"));
            connected.close().await;
        });
    }

    #[test]
    fn an_allowed_command_runs() {
        installed(async |copilot| {
            let connected = copilot.connect(picks(AllowOnce)).await;
            runs(&connected, &[&format!("{TOUCH} allowed-marker")]).await;
            assert_eq!(connected.asks().len(), 1);
            assert!(copilot.has("allowed-marker"));
            connected.close().await;
        });
    }

    #[test]
    fn a_deny_rule_refuses_without_asking_anybody_and_nothing_runs() {
        installed(async |copilot| {
            let denied = json!({ "rules": [{ "match": { "kind": "execute" }, "decision": "deny" }] });
            let connected = copilot.connect_with(denied, picks(AllowOnce)).await;
            runs(&connected, &[&format!("{TOUCH} ruled-marker")]).await;
            assert_eq!(connected.asks(), Vec::<Value>::new());
            assert!(!copilot.has("ruled-marker"));
            connected.close().await;
        });
    }

    #[test]
    fn an_always_answer_is_sent_as_once_so_the_next_command_is_asked_about_and_nothing_is_saved() {
        installed(async |copilot| {
            let connected = copilot.connect(picks(AllowAlways)).await;
            let commands = [format!("{TOUCH} always-1"), format!("{TOUCH} always-2")];
            let steps = json!([shell(&commands[0]), shell(&commands[1]), { "text": "done" }]);
            connected.prompt(&script(steps)).await;
            assert_eq!(connected.asked_commands(), commands);
            assert!(copilot.has("always-1"));
            assert!(copilot.has("always-2"));
            assert_eq!(copilot.saved_approvals(), NONE);
            connected.close().await;
        });
    }

    #[test]
    fn a_file_write_is_asked_about_and_a_denied_one_leaves_no_file() {
        installed(async |copilot| {
            let connected = copilot
                .connect_with(json!({ "default": "ask" }), picks(RejectOnce))
                .await;
            let path = text(copilot.root.join("workspace").join("new.txt"));
            let create = call("create", json!({ "path": path, "file_text": "x" }));
            connected.prompt(&script(json!([create]))).await;
            let asks = connected.asks();
            assert_eq!(asks.len(), 1);
            assert_eq!(asks[0]["toolCall"]["kind"], "edit");
            assert!(!copilot.has("new.txt"));
            connected.close().await;
        });
    }

    #[test]
    fn a_subagents_command_is_asked_about_in_this_session_and_denied_it_does_not_run() {
        installed(async |copilot| {
            let connected = copilot.connect(picks(RejectOnce)).await;
            let prompt = format!("SUB {}", script(json!([shell(&format!("{TOUCH} sub-marker"))])));
            let task = json!({
                "description": "sub work",
                "name": "sub",
                "prompt": prompt,
                "agent_type": "general-purpose",
            });
            connected.prompt(&script(json!([call("task", task)]))).await;
            let sessions: Vec<Value> = connected.asks().iter().map(|ask| ask["sessionId"].clone()).collect();
            assert_eq!(sessions, [connected.session.acp_session_id()]);
            assert!(!copilot.has("sub-marker"));
            connected.close().await;
        });
    }

    #[test]
    fn a_prompt_that_starts_with_a_slash_command_is_refused() {
        installed(async |copilot| {
            let connected = copilot.connect(picks(RejectOnce)).await;
            let session = &connected.session;
            let slash = session.prompt("/allow-all on".into(), Default::default()).await;
            assert_refused(slash, ErrorCode::NotSupported);
            let option = session.set_config_option("allow_all", "on".into()).await;
            assert_refused(option, ErrorCode::NotSupported);
            // It still asks afterwards.
            runs(&connected, &[&format!("{TOUCH} after-slash")]).await;
            assert_eq!(connected.asks().len(), 1);
            assert!(!copilot.has("after-slash"));
            connected.close().await;
        });
    }
}

/// What gets past Orrery's asks. Pinned, so that a change is noticed.
mod known_routes_outside_the_asks {
    use super::*;

    #[test]
    fn without_the_guard_allow_all_in_a_prompt_turns_asks_off() {
        installed(async |copilot| {
            let options = copilot.options(json!({}));
            let connected = connect(options, Vec::<Rc<dyn ProviderGuard>>::new(), picks(RejectOnce)).await;
            let connected = connected.expect("a session");
            connected.prompt("/allow-all on").await;
            runs(&connected, &[&format!("{TOUCH} unasked-marker")]).await;
            assert_eq!(connected.asks(), Vec::<Value>::new());
            assert!(copilot.has("unasked-marker"));
            connected.close().await;
        });
    }

    #[test]
    fn a_command_that_copilot_calls_read_only_runs_without_an_ask() {
        installed(async |copilot| {
            let connected = copilot.connect(picks(RejectOnce)).await;
            let read = if WINDOWS {
                "Get-Content existing.txt"
            } else {
                "cat existing.txt"
            };
            runs(&connected, &[read]).await;
            assert_eq!(connected.asks(), Vec::<Value>::new());
            assert!(json!(connected.updates()).to_string().contains("hello"));
            connected.close().await;
        });
    }
}
