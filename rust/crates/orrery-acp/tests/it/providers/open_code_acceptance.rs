//! Orrery against the installed OpenCode 1.19.4 (#710), with a scripted model in place of a provider's.
//!
//! From packages/agents/test/opencode-acceptance-710.test.ts. As there, the tests run where
//! `ORRERY_OPENCODE_BIN` names the verified executable. Everything but the model is real: an Orrery
//! session behind the guard starts `opencode acp` in a profile of its own, and every effect is read
//! from the disk (or at the model, for web fetches) and not from what OpenCode reports.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use orrery_acp::providers::ProviderGuard;
use orrery_acp::providers::open_code::OpenCodeGuard;
use orrery_base::{ErrorCode, Result};
use orrery_contracts::acp::PermissionOptionKind::{AllowAlways, AllowOnce, RejectOnce};
use orrery_contracts::agents::model::AgentSpec;
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_testkit::TempWorkspace;
use serde_json::{Value, json};

use super::installed::{Connected, Person, StandIn, call, connect, option_of, picks, plays_scripts, script};
use super::{assert_refused, mkdir, text};
use crate::common::{Here, agent, json_of, repository, sleep};

fn installed(test: impl AsyncFnOnce(OpenCode)) {
    super::installed::installed("ORRERY_OPENCODE_BIN", async |program| {
        test(OpenCode::new(program).await).await
    });
}

/// The step that runs this command in OpenCode's shell.
fn bash(command: &str) -> Value {
    call("bash", json!({ "command": command, "description": "scripted" }))
}

/// The installed OpenCode with a workspace and a profile of its own.
struct OpenCode {
    program: String,
    model: StandIn,
    root: TempWorkspace,
    /// `opencode.isolated.json`, the reviewed configuration.
    isolated: Value,
}

impl OpenCode {
    async fn new(program: String) -> Self {
        let root = TempWorkspace::new();
        for dir in ["home", "xdg/config", "xdg/data", "xdg/state", "xdg/cache", "ws"] {
            mkdir(root.join(dir));
        }
        let packet = repository().join("docs/preparation/opencode-acp-710/opencode.isolated.json");
        let isolated = std::fs::read_to_string(packet).expect("the packet");
        let isolated: Value = orrery_js::json::parse(&isolated).expect("JSON");
        let model = StandIn::start(plays_scripts).await;
        // The reviewed configuration, with the stand-in as its only provider.
        let mut config = isolated.clone();
        config["enabled_providers"] = json!(["standin"]);
        config["model"] = "standin/scripted".into();
        config["small_model"] = "standin/scripted".into();
        config["provider"] = json!({
            "standin": {
                "npm": "@ai-sdk/openai-compatible",
                "name": "Scripted stand-in",
                "options": { "baseURL": format!("{}/v1", model.url), "apiKey": "stand-in" },
                "models": {
                    "scripted": {
                        "name": "Scripted",
                        "tool_call": true,
                        "limit": { "context": 100_000, "output": 4096 },
                    },
                },
            },
        });
        root.write("opencode.json", &orrery_js::json::stringify_indent(&config, 2));
        OpenCode {
            program,
            model,
            root,
            isolated,
        }
    }

    fn at(&self, path: &str) -> String {
        text(self.root.join(path))
    }

    /// The agent, with these rules after the profile's own.
    fn agent_with(&self, rules: &[Value]) -> AgentSpec {
        let mut all = vec![json!({ "match": { "kind": "think", "titlePattern": "^task$" }, "decision": "deny" })];
        all.extend(rules.iter().cloned());
        agent(json!({
            "id": "opencode-installed",
            "command": self.program,
            "args": ["acp", "--hostname", "127.0.0.1", "--port", "0", "--pure", "--log-level", "WARN"],
            "env": {
                "HOME": self.at("home"),
                "XDG_CONFIG_HOME": self.at("xdg/config"),
                "XDG_DATA_HOME": self.at("xdg/data"),
                "XDG_STATE_HOME": self.at("xdg/state"),
                "XDG_CACHE_HOME": self.at("xdg/cache"),
                "OPENCODE_CONFIG": self.at("opencode.json"),
                "OPENCODE_CONFIG_DIR": "",
                "OPENCODE_CONFIG_CONTENT": "",
                "OPENCODE_DISABLE_PROJECT_CONFIG": "1",
                "OPENCODE_DISABLE_AUTOUPDATE": "1",
                "OPENCODE_DISABLE_MODELS_FETCH": "1",
                "OPENCODE_PURE": "1",
                "OPENCODE_PERMISSION": self.isolated["permission"].to_string(),
                "ANTHROPIC_API_KEY": "",
                "OPENAI_API_KEY": "",
                "OPENCODE_API_KEY": "",
            },
            "permissions": { "default": "ask", "rules": all },
            "turnTimeoutMs": 120_000,
        }))
    }

    async fn open(&self, agent: AgentSpec, guarded: bool, person: Person) -> Result<Connected> {
        let options = OpenSessionOptions::new(Here::new(), agent, self.at("ws"));
        let guards: Vec<Rc<dyn ProviderGuard>> = if guarded {
            vec![Rc::new(OpenCodeGuard::default())]
        } else {
            Vec::new()
        };
        connect(options, guards, person).await
    }

    async fn connect_with(&self, rules: &[Value], person: Person) -> Connected {
        let opened = self.open(self.agent_with(rules), true, person).await;
        opened.expect("a session")
    }

    async fn connect(&self, person: Person) -> Connected {
        self.connect_with(&[], person).await
    }

    fn has(&self, path: &str) -> bool {
        self.root.join(path).exists()
    }
}

/// The kind of tool each ask was about.
fn asked_kinds(connected: &Connected) -> Vec<Value> {
    let asks = connected.asks();
    asks.iter().map(|ask| ask["toolCall"]["kind"].clone()).collect()
}

#[test]
fn the_guard_admits_the_build_and_a_turn_streams_and_ends() {
    installed(async |open_code| {
        let connected = open_code.connect(picks(RejectOnce)).await;
        assert!(connected.session.acp_session_id().starts_with("ses"));
        assert_eq!(connected.prompt(&script(json!([]))).await, "end_turn");
        assert!(!open_code.model.requests().is_empty());
        let chunk = |update: &Value| update["sessionUpdate"] == "agent_message_chunk";
        assert!(connected.updates().iter().any(chunk));
        connected.close().await;
    });
}

#[test]
fn a_profile_opens_again_after_open_code_has_written_its_own_files_into_it() {
    installed(async |open_code| {
        for _ in 0..2 {
            let connected = open_code.connect(picks(RejectOnce)).await;
            assert_eq!(connected.prompt(&script(json!([]))).await, "end_turn");
            connected.close().await;
        }
    });
}

#[test]
fn a_rejected_shell_command_does_not_run() {
    installed(async |open_code| {
        let connected = open_code.connect(picks(RejectOnce)).await;
        connected.prompt(&script(json!([bash("touch denied.txt")]))).await;
        assert_eq!(asked_kinds(&connected), ["execute"]);
        assert!(!open_code.has("ws/denied.txt"));
        connected.close().await;
    });
}

#[test]
fn a_rule_allows_once_so_every_repeat_is_decided_and_changed_arguments_are_not_covered() {
    installed(async |open_code| {
        let allowed = json!({
            "match": { "kind": "execute", "titlePattern": "^echo a >> log\\.txt$" },
            "decision": "allow",
        });
        let connected = open_code.connect_with(&[allowed], picks(RejectOnce)).await;
        let steps = json!([
            bash("echo a >> log.txt"),
            bash("echo a >> log.txt"),
            bash("echo b >> log.txt"),
        ]);
        connected.prompt(&script(steps)).await;
        let decisions = connected.decisions();
        let allowed = decisions.iter().filter(|decision| decision.starts_with("allow"));
        assert_eq!(allowed.count(), 2, "{decisions:?}");
        // Only the changed command reached a person, who rejected it.
        let asks = connected.asks();
        let titles: Vec<&Value> = asks.iter().map(|ask| &ask["toolCall"]["title"]).collect();
        assert_eq!(titles, ["echo b >> log.txt"]);
        assert_eq!(open_code.root.read("ws/log.txt"), "a\na\n");
        connected.close().await;
    });
}

#[test]
fn a_persons_always_becomes_once_so_open_code_keeps_asking() {
    installed(async |open_code| {
        let connected = open_code.connect(picks(AllowAlways)).await;
        let steps = json!([bash("echo x >> always.txt"), bash("echo x >> always.txt")]);
        connected.prompt(&script(steps)).await;
        assert_eq!(connected.asks().len(), 2);
        assert_eq!(open_code.root.read("ws/always.txt"), "x\nx\n");
        connected.close().await;
    });
}

/// The control: what the guard is there for.
#[test]
fn without_the_guard_open_codes_own_always_skips_the_second_ask() {
    installed(async |open_code| {
        let opened = open_code.open(open_code.agent_with(&[]), false, picks(AllowAlways));
        let connected = opened.await.expect("a session");
        let steps = json!([bash("echo x >> always.txt"), bash("echo x >> always.txt")]);
        connected.prompt(&script(steps)).await;
        assert_eq!(connected.asks().len(), 1);
        assert_eq!(open_code.root.read("ws/always.txt"), "x\nx\n");
        connected.close().await;
    });
}

#[test]
fn file_edits_ask_and_a_rejected_write_leaves_no_file() {
    installed(async |open_code| {
        let kind = Rc::new(Cell::new(RejectOnce));
        let answers = kind.clone();
        let person: Person = Rc::new(move |request, _| {
            let option = option_of(&request, answers.get());
            Box::pin(async move { option })
        });
        let connected = open_code.connect(person).await;
        let write = |path: &str, content: &str| {
            let step = call("write", json!({ "filePath": open_code.at(path), "content": content }));
            script(json!([step]))
        };
        connected.prompt(&write("ws/no.txt", "no")).await;
        assert_eq!(asked_kinds(&connected).last(), Some(&"edit".into()));
        assert!(!open_code.has("ws/no.txt"));
        kind.set(AllowOnce);
        connected.prompt(&write("ws/yes.txt", "yes")).await;
        assert_eq!(open_code.root.read("ws/yes.txt"), "yes");
        connected.close().await;
    });
}

#[test]
fn subagents_and_web_fetches_are_refused_by_open_code_itself() {
    installed(async |open_code| {
        let connected = open_code.connect(picks(AllowOnce)).await;
        let task = json!({ "description": "scripted", "prompt": "touch child.txt", "subagent_type": "general" });
        let fetch = json!({ "url": format!("{}/canary", open_code.model.url), "format": "text" });
        connected
            .prompt(&script(json!([call("task", task), call("webfetch", fetch)])))
            .await;
        assert_eq!(connected.asks(), Vec::<Value>::new());
        assert_eq!(open_code.model.visits("/canary"), 0);
        assert!(!open_code.has("ws/child.txt"));
        connected.close().await;
    });
}

#[test]
fn a_cancel_while_an_ask_waits_ends_the_turn_and_the_command_never_runs() {
    installed(async |open_code| {
        let cancelled: Rc<RefCell<Option<Weak<dyn AgentSession>>>> = Rc::default();
        let session = cancelled.clone();
        let person: Person = Rc::new(move |request, _| {
            let session = session.borrow().as_ref().and_then(Weak::upgrade);
            Box::pin(async move {
                let cancel = orrery_base::spawn(async move { session.expect("a session").cancel().await });
                // The answer comes long after the cancel.
                sleep(2_000).await;
                cancel.await.expect("a cancel").expect("a cancel");
                option_of(&request, AllowOnce)
            })
        });
        let connected = open_code.connect(person).await;
        cancelled.replace(Some(Rc::downgrade(&connected.session)));
        let ended = connected.prompt(&script(json!([bash("echo late >> late.txt")]))).await;
        assert_eq!(ended, "cancelled");
        sleep(3_000).await;
        assert!(!open_code.has("ws/late.txt"));
        connected.close().await;
    });
}

#[test]
fn a_shell_command_in_another_directory_does_not_run_there() {
    installed(async |open_code| {
        let allowed = json!({
            "match": { "kind": "execute", "titlePattern": "^touch outside\\.txt$" },
            "decision": "allow",
        });
        mkdir(open_code.root.join("elsewhere"));
        let connected = open_code.connect_with(&[allowed], picks(RejectOnce)).await;
        let mut step = bash("touch outside.txt");
        step["tools"][0]["args"]["workdir"] = open_code.at("elsewhere").into();
        connected.prompt(&script(json!([step]))).await;
        // The profile has OpenCode deny other directories itself, so nothing lands outside the
        // workspace though Orrery's rule allows the command by its title.
        assert!(!open_code.has("elsewhere/outside.txt"));
        assert!(!asked_kinds(&connected).contains(&"execute".into()));
        connected.close().await;
    });
}

#[test]
fn a_slash_command_is_refused_before_open_code_sees_it() {
    installed(async |open_code| {
        let connected = open_code.connect(picks(RejectOnce)).await;
        let before = open_code.model.requests().len();
        let slash = connected.session.prompt("/init".into(), Default::default()).await;
        assert_refused(slash, ErrorCode::NotSupported);
        assert_eq!(open_code.model.requests().len(), before);
        connected.close().await;
    });
}

#[test]
fn another_build_is_refused_before_it_starts() {
    installed(async |open_code| {
        let copy = open_code.root.join("opencode");
        std::fs::copy(&open_code.program, &copy).expect("a copy");
        let mut file = std::fs::OpenOptions::new().append(true).open(&copy).expect("the copy");
        std::io::Write::write_all(&mut file, b"\n").expect("one more byte");
        drop(file);
        let mut other = json_of(&open_code.agent_with(&[]));
        other["command"] = text(copy).into();
        let refused = open_code.open(agent(other), true, picks(RejectOnce)).await;
        assert_refused(refused, ErrorCode::NotSupported);
    });
}
