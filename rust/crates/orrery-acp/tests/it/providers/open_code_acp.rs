//! An agent shaped like OpenCode 1.19.4 in a session without a guard (#710): it offers OpenCode's own
//! options and reads Orrery's answers as OpenCode's `selectedReply` does. Everything else it does
//! is played here, so this is evidence about Orrery's side of the wire only.
//!
//! From packages/agents/test/opencode-acp-fixture-710.test.ts. What this peer takes from OpenCode's
//! source is pinned by opencode-acp-source-710.test.ts, which runs excerpts of that source.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_acp::open_acp_session;
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_contracts::agents::model::{AgentSpec, HostSpec};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSession, AskPermission, ExecOptions, ExecResult, HostFileSystem,
    OpenSessionOptions, PermissionBasis, PermissionRuleRecord, PromptOptions, ProtectedPaths, ReadBytesOptions,
    SpawnAgentOptions, WriteBytesSource,
};
use orrery_core::util::frontmatter::parse_front_matter;
use orrery_guards::permissions::{PermissionContext, PermissionEvalContext, resolve_permission};
use orrery_model::config::parse_orrery_config;
use orrery_model::permission::effective_permission_policy;
use orrery_model::secrets::literal_env;
use orrery_testkit::{local, until};
use serde_json::{Value, json};

use super::{Peer, PeerHost, assert_refused};
use crate::common::{agent, asks_wait, json_of, repository, sleep, turn, typed};

const WS: &str = "/fixture/ws";
const SESSION: &str = "ses_fixture";

fn packet(file: &str) -> String {
    let file = repository().join("docs/preparation/opencode-acp-710").join(file);
    std::fs::read_to_string(file).expect("the packet")
}

fn isolated_config() -> Value {
    orrery_js::json::parse(&packet("opencode.isolated.json")).expect("JSON")
}

/// The agent of the example profile, as Orrery's own configuration reads it.
fn profile() -> AgentSpec {
    let yaml = packet("orca.opencode.example.yaml");
    let document = parse_front_matter(&format!("---\n{yaml}\n---\n")).expect("YAML");
    let mut config = parse_orrery_config(&document.data.into()).expect("a configuration");
    config.agents.remove(0)
}

/// `permissionOptions` in OpenCode's acp/permission.ts.
fn permission_options() -> Value {
    json!([
        { "optionId": "once", "kind": "allow_once", "name": "Allow once" },
        { "optionId": "always", "kind": "allow_always", "name": "Always allow" },
        { "optionId": "reject", "kind": "reject_once", "name": "Reject" },
    ])
}

/// What OpenCode makes of an answer: an error is a rejection, and a result goes through
/// `selectedReply`.
fn native_reply(answer: &Value) -> &'static str {
    let outcome = &answer["result"]["outcome"];
    match outcome["optionId"].as_str() {
        Some("once") if outcome["outcome"] == "selected" => "once",
        Some("always") if outcome["outcome"] == "selected" => "always",
        _ => "reject",
    }
}

/// What the agent does in each of its turns.
#[derive(Clone)]
enum Step {
    /// Ask about a tool call, in this session.
    Ask(Value, &'static str),
    /// Make this request of Orrery.
    Client(&'static str, Value),
}

fn ask(tool_call: Value) -> Step {
    Step::Ask(tool_call, SESSION)
}

struct OpenCode {
    peer: Rc<Peer>,
    /// The call each ask was about, and what OpenCode read in its answer.
    replies: Rc<RefCell<Vec<(String, &'static str)>>>,
    /// The requests of its own, and the code of the error each got.
    client: Rc<RefCell<Vec<(&'static str, Option<i64>)>>>,
}

impl OpenCode {
    fn new(steps: Vec<Step>) -> Rc<Self> {
        let peer = Peer::new(SESSION);
        // Mirrors acp/service.ts initialize; the version is the pin.
        peer.answers(
            "initialize",
            json!({
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": true,
                    "mcpCapabilities": { "http": true, "sse": true },
                    "promptCapabilities": { "embeddedContext": true, "image": true },
                    "sessionCapabilities": { "close": {}, "fork": {}, "list": {}, "resume": {} },
                },
                "authMethods": [{
                    "id": "opencode-login",
                    "name": "Login with opencode",
                    "description": "Run `opencode auth login` in the terminal",
                }],
                "agentInfo": { "name": "OpenCode", "version": "1.19.4" },
            }),
        );
        peer.answers("session/new", json!({ "sessionId": SESSION }));
        peer.on("session/set_config_option", |peer, message| async move {
            peer.fail(&message, -32601, "Method not found: session/set_config_option");
        });
        let agent = Rc::new(OpenCode {
            peer,
            replies: Rc::default(),
            client: Rc::default(),
        });
        // The turn that runs, which a cancel ends as OpenCode does.
        let running: Rc<RefCell<Option<Value>>> = Rc::default();
        let (this, prompted) = (Rc::downgrade(&agent), running.clone());
        agent.peer.on("session/prompt", move |peer, prompt| {
            let (this, prompted, steps) = (this.clone(), prompted.clone(), steps.clone());
            prompted.replace(Some(prompt.clone()));
            async move {
                let is_running = || prompted.borrow().as_ref() == Some(&prompt);
                for step in steps {
                    let Some(this) = this.upgrade().filter(|_| is_running()) else {
                        return;
                    };
                    this.take(step).await;
                }
                if is_running() {
                    prompted.take();
                    peer.reply(&prompt, json!({ "stopReason": "end_turn" }));
                }
            }
        });
        agent.peer.on("session/cancel", move |peer, _| {
            if let Some(prompt) = running.take() {
                peer.reply(&prompt, json!({ "stopReason": "cancelled" }));
            }
            async {}
        });
        agent
    }

    async fn take(&self, step: Step) {
        match step {
            Step::Ask(tool_call, session_id) => drop(self.ask(tool_call, session_id).await),
            Step::Client(method, params) => {
                let answer = self.peer.request(method, params).await;
                let code = answer["error"]["code"].as_i64();
                self.client.borrow_mut().push((method, code));
            }
        }
    }

    async fn ask(&self, tool_call: Value, session_id: &str) -> &'static str {
        let id = tool_call["toolCallId"].as_str().expect("an id").to_owned();
        let params = json!({ "sessionId": session_id, "toolCall": tool_call, "options": permission_options() });
        let answer = self.peer.request("session/request_permission", params).await;
        let reply = native_reply(&answer);
        self.replies.borrow_mut().push((id, reply));
        reply
    }

    fn replies(&self) -> Vec<&'static str> {
        self.replies.borrow().iter().map(|(_, reply)| *reply).collect()
    }

    fn replies_by_call(&self) -> Vec<(String, &'static str)> {
        self.replies.borrow().clone()
    }

    /// How often Orrery answered each of the agent's requests.
    fn answers_per_request(&self) -> Vec<usize> {
        let mut answers: BTreeMap<i64, usize> = BTreeMap::new();
        for message in self.peer.received() {
            if message["method"].is_null() {
                *answers.entry(message["id"].as_i64().expect("an id")).or_default() += 1;
            }
        }
        answers.into_values().collect()
    }
}

/// A host with files of its own: those of a local host would be this machine's (#703).
struct Elsewhere {
    spec: HostSpec,
    agents: Rc<PeerHost>,
    files: Rc<Files>,
}

#[derive(Default)]
struct Files(RefCell<IndexMap<String, String>>);

#[async_trait(?Send)]
impl HostFileSystem for Files {
    async fn read_file(&self, path: &str) -> Result<String> {
        let file = self.0.borrow().get(path).cloned();
        file.ok_or_else(|| OrreryError::plain(format!("ENOENT {path}")))
    }
    async fn read_file_bytes(&self, _: &str, _: ReadBytesOptions) -> Result<Vec<u8>> {
        Err(OrreryError::plain("text-only fixture"))
    }
    async fn write_file(&self, path: &str, content: &str) -> Result<()> {
        self.0.borrow_mut().insert(path.to_owned(), content.to_owned());
        Ok(())
    }
    async fn write_file_bytes(&self, _: &str, _: WriteBytesSource) -> Result<()> {
        Err(OrreryError::plain("unused"))
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        Ok(self.0.borrow().contains_key(path))
    }
    async fn exists_many(&self, paths: &[String]) -> Result<Vec<bool>> {
        Ok(paths.iter().map(|path| self.0.borrow().contains_key(path)).collect())
    }
    async fn mkdirp(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

#[async_trait(?Send)]
impl AgentHost for Elsewhere {
    fn id(&self) -> &str {
        "local"
    }
    fn spec(&self) -> &HostSpec {
        &self.spec
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        self.files.clone()
    }
    async fn spawn_agent(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        AgentHost::spawn_agent(&*self.agents, agent, options).await
    }
    async fn exec(&self, _: &str, _: ExecOptions) -> Result<ExecResult> {
        Err(OrreryError::plain("the fixture host runs nothing"))
    }
    fn join_path(&self, parts: &[&str]) -> String {
        parts.join("/")
    }
}

struct Fixture {
    agent: Rc<OpenCode>,
    files: Rc<Files>,
    options: OpenSessionOptions,
}

impl Fixture {
    fn new(steps: Vec<Step>) -> Self {
        let agent = OpenCode::new(steps);
        let files = Rc::new(Files::default());
        let host = Elsewhere {
            spec: typed(json!({
                "id": "fixture",
                "type": "ssh",
                "host": "fixture",
                "sshArgs": [],
                "sshBinary": "ssh",
                "remoteShell": "bash -lc",
                "connectTimeoutMs": 1,
            })),
            agents: agent.peer.host(),
            files: files.clone(),
        };
        let mut options = OpenSessionOptions::new(Rc::new(host), profile(), WS);
        options.exit_grace_ms = Some(50);
        options.protected_paths = Some(ProtectedPaths {
            read_only: vec![format!("{WS}/orrery.config.yaml")],
            no_access: vec![format!("{WS}/.orrery/credentials")],
            agent_areas: None,
        });
        Fixture { agent, files, options }
    }

    async fn open(&self) -> Rc<dyn AgentSession> {
        crate::common::open(self.options.clone()).await
    }

    /// One turn, whose steps are the agent's.
    async fn run(&self) {
        let session = self.open().await;
        go(&session).await.expect("a turn");
        session.close().await.expect("closed");
    }
}

async fn go(session: &Rc<dyn AgentSession>) -> Result<Value> {
    let turn = session.prompt("go".into(), PromptOptions::default()).await?;
    Ok(json_of(&turn.stop_reason))
}

/// As acp/permission.ts projects a bash ask: kind execute, the command as title, and no location,
/// because the native ask's metadata carries only `command`.
fn bash(command: &str, id: &str) -> Value {
    json!({
        "toolCallId": id,
        "title": command,
        "kind": "execute",
        "status": "pending",
        "locations": [],
        "rawInput": { "command": command },
    })
}

fn edit(path: &str, id: &str) -> Value {
    json!({
        "toolCallId": id,
        "title": path,
        "kind": "edit",
        "status": "pending",
        "locations": [{ "path": path }],
    })
}

/// Answers every ask with the next of `answers`, and remembers for which invocations.
fn answers_with(answers: &[&'static str]) -> (AskPermission, Rc<RefCell<Vec<String>>>) {
    let invocations: Rc<RefCell<Vec<String>>> = Rc::default();
    let (asked, answers) = (invocations.clone(), RefCell::new(answers.to_vec()));
    let ask: AskPermission = Rc::new(move |_, invocation, _| {
        asked
            .borrow_mut()
            .push(invocation.expect("an invocation").invocation_id);
        let answer = answers.borrow_mut().remove(0).to_owned();
        Box::pin(async move { Ok(Some(answer)) })
    });
    (ask, invocations)
}

fn by_call(replies: &[(&str, &'static str)]) -> Vec<(String, &'static str)> {
    replies.iter().map(|(id, reply)| ((*id).to_owned(), *reply)).collect()
}

mod inactive_launch_profile {
    use super::*;

    #[test]
    fn parses_with_orrerys_config_schema_and_stays_out_of_every_loaded_default() {
        let profile = profile();
        assert_eq!(profile.id, "opencode-acp-710");
        assert_eq!(
            profile.command,
            "/REPLACE-WITH-PROFILE-ROOT/opencode-1.19.4/bin/opencode"
        );
        assert_eq!(
            profile.args,
            [
                "acp",
                "--hostname",
                "127.0.0.1",
                "--port",
                "0",
                "--pure",
                "--log-level",
                "WARN"
            ]
        );
        assert!(profile.permissions.default.is_none());
        assert!(profile.mcp_servers.is_empty());
        for loaded in ["examples/orrery.config.yaml", "packages/app/src/first-run-contract.ts"] {
            let text = std::fs::read_to_string(repository().join(loaded)).expect("a source");
            assert!(!text.to_lowercase().contains("opencode-acp-710"), "{loaded}");
        }
    }

    #[test]
    fn isolates_every_configuration_layer_it_can_and_neutralizes_inherited_overrides() {
        let env = literal_env(&profile().env);
        for name in [
            "HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
            "OPENCODE_CONFIG",
        ] {
            assert!(env[name].starts_with("/REPLACE-WITH-PROFILE-ROOT/"), "{name}");
        }
        for name in [
            "OPENCODE_CONFIG_DIR",
            "OPENCODE_CONFIG_CONTENT",
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "OPENCODE_API_KEY",
        ] {
            assert_eq!(env[name], "", "{name}");
        }
        for name in [
            "OPENCODE_DISABLE_PROJECT_CONFIG",
            "OPENCODE_DISABLE_AUTOUPDATE",
            "OPENCODE_PURE",
        ] {
            assert_eq!(env[name], "1", "{name}");
        }
        assert!(!env.contains_key("OPENCODE_SERVER_PASSWORD"));
        // The final native layer must be exactly the reviewed file's permission, key order included.
        let layer = orrery_js::json::parse(&env["OPENCODE_PERMISSION"]).expect("JSON");
        assert_eq!(layer.to_string(), isolated_config()["permission"].to_string());
    }

    #[test]
    fn keeps_the_isolated_configuration_free_of_plugins_mcp_lsp_formatters_and_alternate_backends() {
        let config = isolated_config();
        for (setting, value) in [
            ("autoupdate", json!(false)),
            ("share", json!("disabled")),
            ("enabled_providers", json!(["anthropic"])),
            ("plugin", json!([])),
            ("mcp", json!({})),
            ("lsp", json!(false)),
            ("formatter", json!(false)),
        ] {
            assert_eq!(config[setting], value, "{setting}");
        }
        for agent in ["general", "explore", "plan"] {
            assert_eq!(config["agent"][agent]["disable"], true, "{agent}");
        }
    }
}

mod handshake_identity_and_unsupported_methods {
    use super::*;

    #[test]
    fn negotiates_protocol_1_with_no_terminal_never_authenticates_and_keeps_opencodes_session_id() {
        local(async {
            let fixture = Fixture::new(vec![]);
            let session = fixture.open().await;
            let peer = &fixture.agent.peer;
            let initialize = peer.sent("initialize")[0]["params"].clone();
            assert_eq!(initialize["protocolVersion"], 1);
            let capabilities = &initialize["clientCapabilities"];
            assert_eq!(
                capabilities["fs"],
                json!({ "readTextFile": true, "writeTextFile": true })
            );
            assert_eq!(capabilities["terminal"], false);
            let created = peer.sent("session/new")[0]["params"].clone();
            assert_eq!((&created["cwd"], &created["mcpServers"]), (&json!(WS), &json!([])));
            assert_eq!(session.acp_session_id(), SESSION);
            assert_eq!(go(&session).await.expect("a turn"), "end_turn");
            assert!(peer.sent("authenticate").is_empty());
            session.close().await.expect("closed");
        });
    }

    #[test]
    fn refuses_terminal_requests_and_out_of_root_or_protected_files_and_mirrors_an_in_root_edit_write() {
        local(async {
            let read = |path: &str| Step::Client("fs/read_text_file", json!({ "sessionId": SESSION, "path": path }));
            let write = |path: &str, content: &str| {
                let params = json!({ "sessionId": SESSION, "path": path, "content": content });
                Step::Client("fs/write_text_file", params)
            };
            let fixture = Fixture::new(vec![
                Step::Client("terminal/create", json!({ "sessionId": SESSION, "command": "true" })),
                read("/elsewhere/secret.txt"),
                write(&format!("{WS}/orrery.config.yaml"), "x"),
                read(&format!("{WS}/.orrery/credentials")),
                // OpenCode mirrors an approved edit through fs/write_text_file and also writes it
                // natively.
                write(&format!("{WS}/src/a.ts"), "next"),
            ]);
            fixture.run().await;
            assert_eq!(
                fixture.agent.client.take(),
                [
                    ("terminal/create", Some(-32601)),
                    ("fs/read_text_file", Some(-32602)),
                    ("fs/write_text_file", Some(-32602)),
                    ("fs/read_text_file", Some(-32602)),
                    ("fs/write_text_file", None),
                ]
            );
            let files = fixture.files.0.take();
            assert_eq!(files.len(), 1);
            assert_eq!(files[&format!("{WS}/src/a.ts")], "next");
        });
    }

    #[test]
    fn surfaces_a_provider_error_as_a_protocol_failure_and_a_rejected_config_option() {
        local(async {
            let fixture = Fixture::new(vec![]);
            fixture.agent.peer.on("session/prompt", |peer, message| async move {
                peer.fail(&message, -32000, "Authentication required");
            });
            let session = fixture.open().await;
            assert_refused(go(&session).await, ErrorCode::AgentProtocol);
            assert!(session.set_config_option("model", "fixture/none".into()).await.is_err());
            session.close().await.expect("closed");
        });
    }
}

mod offered_options_and_rule_matched_answers {
    use super::*;

    #[test]
    fn answers_a_rule_allow_with_once_a_rule_deny_with_reject_and_never_picks_always_on_its_own() {
        local(async {
            let inside = edit(&format!("{WS}/src/a.ts"), "call_edit");
            let fixture = Fixture::new(vec![ask(inside), ask(edit("/elsewhere/a.ts", "call_out"))]);
            fixture.run().await;
            // An in-workspace edit: the defaults allow it, so "once". Outside: they ask, there is
            // nobody to answer, so it is cancelled and OpenCode reads a rejection.
            assert_eq!(
                fixture.agent.replies_by_call(),
                by_call(&[("call_edit", "once"), ("call_out", "reject")])
            );
        });
    }

    #[test]
    fn denies_a_subagent_launch_under_the_profile_that_the_defaults_alone_would_allow() {
        local(async {
            let task = json!({
                "toolCallId": "call_task",
                "title": "task",
                "kind": "think",
                "status": "pending",
                "locations": [],
            });
            let mut with_defaults = Fixture::new(vec![ask(task.clone())]);
            with_defaults.options.agent = agent(json!({ "id": "opencode-defaults-only", "command": "/fixture/none" }));
            with_defaults.run().await;
            assert_eq!(with_defaults.agent.replies(), ["once"]);
            let with_profile = Fixture::new(vec![ask(task)]);
            with_profile.run().await;
            assert_eq!(with_profile.agent.replies(), ["reject"]);
        });
    }

    #[test]
    fn forwards_a_human_always_as_a_native_always_and_an_answer_outside_the_offered_set_as_a_rejection() {
        local(async {
            let mut fixture = Fixture::new(vec![
                ask(bash("git status", "call_1")),
                ask(bash("git status", "call_2")),
                ask(bash("ls", "call_3")),
            ]);
            fixture.options.ask_permission = Some(answers_with(&["always", "allow-once", "reject"]).0);
            fixture.run().await;
            // "always" becomes OpenCode's in-memory, directory-wide approval for the arity pattern: a
            // grant Orrery neither scopes nor sees again, which is why OpenCode's guard bounds it.
            assert_eq!(fixture.agent.replies(), ["always", "reject", "reject"]);
        });
    }

    #[test]
    fn counterfactual_a_rule_allow_with_only_allow_always_offered_is_refused_not_widened() {
        // Shared behaviour of the picker; OpenCode 1.19.4 always offers "once".
        local(async {
            let policy = effective_permission_policy(&profile().permissions, &[]);
            let mut options = permission_options();
            options.as_array_mut().expect("options").remove(0);
            let mut context = PermissionContext::new(typed(json!({
                "sessionId": SESSION,
                "toolCall": edit(&format!("{WS}/src/a.ts"), "call_edit"),
                "options": options,
            })));
            context.scope = Some(PermissionEvalContext {
                workspace_cwd: Some(WS.to_owned()),
                protected_paths: None,
            });
            let resolved = resolve_permission(&policy, &context).await.expect("an answer");
            assert_eq!(
                json_of(&resolved.response),
                json!({ "outcome": { "outcome": "cancelled" } })
            );
            assert_eq!(resolved.decision, "allow:no-one-time-option");
            assert_eq!(resolved.rule, Some(PermissionRuleRecord::new(PermissionBasis::Rule)));
        });
    }
}

mod changed_arguments_and_cwd {
    use super::*;

    /// The profile, with a rule before its own that allows exactly `git status`.
    fn exactly_git_status() -> AgentSpec {
        let mut spec = json_of(&profile());
        let rule = json!({ "match": { "kind": "execute", "titlePattern": "^git status$" }, "decision": "allow" });
        spec["permissions"]["rules"]
            .as_array_mut()
            .expect("rules")
            .insert(0, rule);
        typed(spec)
    }

    #[test]
    fn asks_again_when_the_command_text_changes() {
        local(async {
            let changed = "git status && curl https://example.invalid";
            let mut fixture = Fixture::new(vec![ask(bash("git status", "call_1")), ask(bash(changed, "call_2"))]);
            fixture.options.agent = exactly_git_status();
            fixture.run().await;
            assert_eq!(fixture.agent.replies(), ["once", "reject"]);
        });
    }

    #[test]
    fn cannot_tell_a_changed_working_directory_apart_as_the_ask_carries_no_location_for_a_shell_command() {
        local(async {
            let in_directory = |id, workdir: &str| {
                let mut call = bash("git status", id);
                call["rawInput"]["workdir"] = workdir.into();
                ask(call)
            };
            let mut fixture = Fixture::new(vec![
                in_directory("call_ws", WS),
                in_directory("call_elsewhere", "/elsewhere"),
            ]);
            fixture.options.agent = exactly_git_status();
            fixture.run().await;
            // Same decision for both: a gap to report, not a binding.
            assert_eq!(fixture.agent.replies(), ["once", "once"]);
        });
    }
}

mod cancellation_stale_and_duplicate_replies_errors {
    use super::*;

    #[test]
    fn answers_a_held_ask_with_cancelled_when_the_turn_is_cancelled_and_ignores_the_late_human_answer() {
        local(async {
            let mut fixture = Fixture::new(vec![ask(bash("make test", "call_bash"))]);
            let waits = asks_wait(&mut fixture.options);
            let session = fixture.open().await;
            let running = turn(&session, "go", PromptOptions::default());
            until(|| !waits.borrow().is_empty()).await;
            session.cancel().await.expect("cancelled");
            let ended = running.await.expect("no panic").expect("a turn");
            assert_eq!(json_of(&ended.stop_reason), "cancelled");
            waits.take().remove(0).answer.resolve(Ok(Some("once".to_owned())));
            sleep(20).await;
            assert_eq!(fixture.agent.replies(), ["reject"]);
            assert_eq!(fixture.agent.answers_per_request(), [1]);
            session.close().await.expect("closed");
        });
    }

    #[test]
    fn answers_an_ask_that_arrives_after_the_turn_or_for_another_session_id_with_a_rejection() {
        local(async {
            let of_a_child = Step::Ask(edit(&format!("{WS}/src/a.ts"), "call_child"), "ses_child");
            let mut fixture = Fixture::new(vec![of_a_child]);
            let (ask, invocations) = answers_with(&["once", "once"]);
            fixture.options.ask_permission = Some(ask);
            let session = fixture.open().await;
            go(&session).await.expect("a turn");
            assert_eq!(fixture.agent.ask(bash("ls", "call_stale"), SESSION).await, "reject");
            assert_eq!(
                fixture.agent.replies_by_call(),
                by_call(&[("call_child", "reject"), ("call_stale", "reject")])
            );
            assert!(invocations.borrow().is_empty());
            session.close().await.expect("closed");
        });
    }

    #[test]
    fn treats_two_asks_with_the_same_tool_call_id_as_two_invocations_each_answered_once() {
        local(async {
            let mut fixture = Fixture::new(vec![ask(bash("ls", "call_dup")), ask(bash("ls", "call_dup"))]);
            let (ask, invocations) = answers_with(&["once", "once"]);
            fixture.options.ask_permission = Some(ask);
            fixture.run().await;
            let invocations = invocations.take();
            assert_eq!(invocations.len(), 2);
            assert_ne!(invocations[0], invocations[1]);
            assert_eq!(fixture.agent.replies(), ["once", "once"]);
            assert_eq!(fixture.agent.answers_per_request(), [1, 1]);
        });
    }

    #[test]
    fn fails_the_turn_when_the_human_input_callback_fails_which_opencode_reads_as_a_rejection() {
        local(async {
            let mut fixture = Fixture::new(vec![ask(bash("make test", "call_bash"))]);
            fixture.options.ask_permission = Some(Rc::new(|_, _, _| {
                let failed = OrreryError::new(ErrorCode::Internal, "fixture: parking failed");
                Box::pin(async { Err(failed) })
            }));
            let session = open_acp_session(fixture.options.clone()).await.expect("a session");
            assert_refused(go(&session).await, ErrorCode::Internal);
            sleep(20).await;
            assert_eq!(fixture.agent.replies(), ["reject"]);
            session.close().await.expect("closed");
        });
    }
}
