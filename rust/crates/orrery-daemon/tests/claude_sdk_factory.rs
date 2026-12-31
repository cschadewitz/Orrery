//! The session factory's route for `driver: claude-agent-sdk` (#1118, #1120): the launch checks run, then
//! a Claude Agent SDK session opens, and the ACP opener is never called. From
//! packages/cli/test/claude-sdk-factory-1118.test.ts, and the cases of tool-only-factory-1881.test.ts that
//! reach the route.

#![cfg(unix)]

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_claude::adapter::ClaudeAdapterProgram;
use orrery_contracts::agents::{AgentHost, AgentSession, ForkSession, OpenSession, OpenSessionOptions, PromptOptions};
use orrery_core::features::only_features;
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::session_factory::{OrrerySessions, SessionLayout};
use orrery_hosts::local_host::LocalHost;
use orrery_hosts::ssh_host::{SshHost, SshHostOptions};
use orrery_js::json::{from_value, stringify};
use orrery_model::{AGENT_SPEC_SCHEMA, AgentSpec, LocalHost as LocalSpec, SshHost as SshSpec};
use orrery_run::orchestrator::SessionFactory as _;
use orrery_testkit::{Lines, TempWorkspace, local};

const SIGNED_IN: &str = r#"echo '{"loggedIn":true,"authMethod":"oauth_token","apiProvider":"firstParty"}'; exit 0"#;

fn repository() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.."))
}

fn adapter() -> ClaudeAdapterProgram {
    let source = repository().join("packages/agents/src/claude-sdk-adapter.ts");
    ClaudeAdapterProgram {
        program: "node".to_owned(),
        args: vec![source.to_str().unwrap().to_owned()],
        env: Vec::new(),
    }
}

/// A factory in its own workspace, whose ACP client opens nothing.
struct Factory {
    workspace: TempWorkspace,
    sessions: OrrerySessions,
    acp_opened: Rc<Cell<usize>>,
}

impl Factory {
    /// The owner's opt-in (`experimental: { claude-agent-sdk: true }`) is on.
    fn new() -> Self {
        Self::configured(json!({ "experimental": { "claude-agent-sdk": true } }), Some(adapter()))
    }

    fn configured(config: Json, adapter: Option<ClaudeAdapterProgram>) -> Self {
        let workspace = TempWorkspace::new();
        let acp_opened: Rc<Cell<usize>> = Rc::default();
        let count = acp_opened.clone();
        let open: OpenSession = Rc::new(move |_| {
            count.set(count.get() + 1);
            Box::pin(async { Err(OrreryError::plain("ACP opened")) })
        });
        let loaded = LoadedConfig {
            config: parse_config(&config).unwrap(),
            config_dir: workspace.path().to_str().unwrap().to_owned(),
            config_file: None,
        };
        let layout = SessionLayout::of(&loaded);
        Factory {
            sessions: OrrerySessions::opening_with(layout, "0.0.0", Lines::new(), adapter, open),
            workspace,
            acp_opened,
        }
    }

    fn at(&self, relative: &str) -> String {
        self.workspace.join(relative).to_str().unwrap().to_owned()
    }

    /// A `claude` of version 2.1.357 that runs `before`, answers `auth status` with `auth`, and is the
    /// stand-in otherwise.
    fn claude(&self, name: &str, before: &str, auth: &str) -> String {
        let stand_in = repository().join("packages/agents/test/fixtures/claude-sdk-stand-in.mjs");
        let text = format!(
            r#"{before}
if [ "$1" = "--version" ]; then echo "2.1.357 (Claude Code)"; exit 0; fi
if [ "$1" = "auth" ]; then {auth}; fi
STAND_IN_LOG="{}" exec {} "{}" "$@""#,
            self.at("stand-in.log"),
            node(),
            stand_in.display(),
        );
        self.workspace.script(name, &text).to_str().unwrap().to_owned()
    }

    fn signed_in(&self) -> String {
        self.claude("claude", &format!("touch \"{}\"", self.at("ran")), SIGNED_IN)
    }

    fn exists(&self, relative: &str) -> bool {
        self.workspace.join(relative).exists()
    }

    fn options(&self, agent: Json) -> OpenSessionOptions {
        self.options_on(Rc::new(LocalHost::new(LocalSpec::new("local".to_owned()))), agent)
    }

    fn options_on(&self, host: Rc<dyn AgentHost>, agent: Json) -> OpenSessionOptions {
        let mut whole = json!({ "id": "claude", "driver": "claude-agent-sdk" });
        whole
            .as_object_mut()
            .unwrap()
            .extend(agent.as_object().unwrap().clone());
        whole.as_object_mut().unwrap().retain(|_, value| !value.is_null());
        let agent: AgentSpec = from_value(AGENT_SPEC_SCHEMA.safe_parse(&whole).unwrap()).unwrap();
        OpenSessionOptions::new(host, agent, self.workspace.path().to_str().unwrap())
    }

    async fn open(&self, options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>> {
        self.sessions.open(options, None).await
    }

    /// The error of an open that never reached the ACP client.
    async fn refused(&self, options: OpenSessionOptions) -> OrreryError {
        let Err(refused) = self.open(options).await else {
            panic!("a session was opened");
        };
        assert_eq!(self.acp_opened.get(), 0, "{refused:?}");
        refused
    }
}

/// The Node that runs the stand-in, for a `claude` that is started with a PATH of its own.
fn node() -> String {
    let path = std::env::var_os("PATH").unwrap();
    let found = std::env::split_paths(&path)
        .map(|dir| dir.join("node"))
        .find(|node| node.exists());
    found.unwrap().to_str().unwrap().to_owned()
}

fn says(refused: &OrreryError, what: &str) {
    assert!(refused.message().contains(what), "{refused:?}");
}

async fn answers(session: &Rc<dyn AgentSession>) {
    let result = session.prompt("hello".into(), PromptOptions::default()).await.unwrap();
    assert_eq!(result.stop_reason, "end_turn".into());
}

mod with_the_experimental_flag_off {
    use super::*;

    #[test]
    fn refuses_the_agent_with_the_opt_in_and_the_warning_before_anything_about_it_runs() {
        local(async {
            let _features = only_features(&[]);
            let factory = Factory::configured(json!({}), Some(adapter()));
            let options = factory.options(json!({ "command": factory.signed_in() }));
            let refused = factory.refused(options).await;
            assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
            let details = refused.details().unwrap();
            assert_eq!(
                [&details["agentId"], &details["feature"]],
                ["claude", "claude-agent-sdk"]
            );
            says(&refused, "experimental: { claude-agent-sdk: true }");
            says(
                &refused,
                "not officially approved by Anthropic. Use it at your own risk.",
            );
            assert!(!factory.exists("ran"));
        });
    }

    #[test]
    fn opens_with_orrery_experimental_naming_the_flag_as_for_any_experimental_flag() {
        const NAME: &str = "opens_with_orrery_experimental_naming_the_flag_as_for_any_experimental_flag";
        // An environment is its whole process's, so this runs again in a process of its own.
        if std::env::var_os("ORRERY_EXPERIMENTAL").is_none() {
            let again = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("with_the_experimental_flag_off::{NAME}")])
                .env("ORRERY_EXPERIMENTAL", "claude-agent-sdk")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&again.stdout);
            assert!(again.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        local(async {
            let factory = Factory::configured(json!({}), Some(adapter()));
            // Past the flag: the launch checks run and refuse the missing claude instead.
            let options = factory.options(json!({ "command": factory.at("missing") }));
            let refused = factory.refused(options).await;
            assert!(
                refused.details().is_none_or(|details| !details.contains_key("feature")),
                "{refused:?}"
            );
            says(&refused, "missing");
        });
    }
}

#[test]
fn checks_the_persons_claude_and_opens_a_claude_agent_sdk_session_without_opening_acp() {
    local(async {
        let _features = only_features(&[]);
        let factory = Factory::new();
        let options = factory.options(json!({ "command": factory.signed_in() }));
        let session = factory.open(options).await.unwrap();
        assert_eq!(session.agent_id(), "claude");
        answers(&session).await;
        session.close().await.unwrap();
        assert_eq!(factory.acp_opened.get(), 0);
    });
}

/// #1140.
#[test]
fn refuses_a_fork_for_an_agent_that_is_not_on_the_sdk_route_before_anything_opens() {
    local(async {
        let _features = only_features(&[]);
        let factory = Factory::new();
        let mut forked = factory.options(json!({ "driver": null, "command": "unused" }));
        forked.fork = Some(ForkSession {
            session_id: orrery_sys::crypto::random_uuid(),
            at: None,
            source_cwd: factory.at("elsewhere"),
            source_additional_directories: Vec::new(),
        });
        let refused = factory.refused(forked).await;
        assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
        says(&refused, "cannot fork a session");
    });
}

/// #1123, #1124.
#[test]
fn refuses_a_native_tool_hook_before_anything_runs_and_with_experimental_an_unverified_claude_code() {
    local(async {
        let _features = only_features(&[]);
        let factory = Factory::new();
        let command = factory.signed_in();
        let on = factory.options(json!({ "command": command, "nativeToolHook": "on" }));
        says(&factory.refused(on).await, "nativeToolHook: on");
        assert!(!factory.exists("ran"));
        // The version it would print is the pinned one, but the file is not a pinned image: it is refused
        // before it is run at all, so it never sees the session's environment.
        let experimental = factory.options(json!({
            "command": command,
            "nativeToolHook": "experimental",
            "env": { "ANTHROPIC_API_KEY": "sk-orrery-1124-credential" },
        }));
        let refused = factory.refused(experimental).await;
        // There are pinned images for Linux only.
        let why = if cfg!(target_os = "linux") {
            " is not a Claude Code Orrery verified "
        } else {
            ": Orrery does not attest Claude Code on "
        };
        for what in [
            "its Claude Code is not one Orrery verified: ",
            why,
            " Orrery refuses to run it at all",
        ] {
            says(&refused, what);
        }
        assert!(!factory.exists("ran") && !factory.exists("stand-in.log"));
    });
}

#[test]
fn refuses_the_session_when_claude_is_not_signed_in_before_starting_it() {
    local(async {
        let _features = only_features(&[]);
        let factory = Factory::new();
        let command = factory.claude("claude", "", r#"echo '{"loggedIn":false}'; exit 1"#);
        let refused = factory.refused(factory.options(json!({ "command": command }))).await;
        says(&refused, "claude auth login");
        assert!(!factory.exists("stand-in.log"));
    });
}

#[test]
fn refuses_what_the_route_does_not_carry_after_its_secrets_and_before_claude_is_asked_anything() {
    local(async {
        let _features = only_features(&[]);
        let factory = Factory::new();
        let mut options = factory.options(json!({ "command": factory.signed_in() }));
        options.require_embedded_context = Some(Rc::new(|| OrreryError::plain("skills need embedded context")));
        says(&factory.refused(options).await, "skills need embedded context");
        assert!(!factory.exists("ran"));
    });
}

/// #337, #1125.
#[test]
fn asks_whether_capabilities_may_be_delivered_last_and_starts_nothing_when_they_may_not() {
    local(async {
        let _features = only_features(&[]);
        let factory = Factory::new();
        let mut options = factory.options(json!({ "command": factory.signed_in() }));
        let checked_first = Rc::new(RefCell::new(None));
        let (ran, seen) = (factory.workspace.join("ran"), checked_first.clone());
        options.authorize_capability_delivery = Some(Rc::new(move || {
            seen.replace(Some(ran.exists()));
            Box::pin(async { Err(OrreryError::plain("the grant was taken back")) })
        }));
        says(&factory.refused(options).await, "the grant was taken back");
        assert_eq!(*checked_first.borrow(), Some(true));
        assert!(!factory.exists("stand-in.log"));
    });
}

#[test]
fn refuses_the_agent_when_nothing_brought_the_process_that_holds_the_sdk() {
    local(async {
        let _features = only_features(&[]);
        let factory = Factory::configured(json!({ "experimental": { "claude-agent-sdk": true } }), None);
        let refused = factory
            .refused(factory.options(json!({ "command": factory.signed_in() })))
            .await;
        assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
        says(&refused, "comes with 'orrery serve'");
        assert!(!factory.exists("ran"));
    });
}

/// #1130.
mod on_an_ssh_host {
    use super::*;

    /// An `ssh` that logs its arguments and runs the remote command line with the local shell.
    fn ssh_host(factory: &Factory) -> Rc<dyn AgentHost> {
        let log = factory.at("ssh.log");
        let ssh = factory.workspace.script(
            "ssh",
            &format!(
                r#"printf '%s' "$*" | tr '\n' ' ' >> "{log}"; echo >> "{log}"
while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do shift; done
shift
exec env -i PATH="/usr/bin:/bin" HOME="{}" bash -c "$*""#,
                factory.at("")
            ),
        );
        let spec = SshSpec {
            ssh_binary: ssh.to_str().unwrap().to_owned(),
            remote_shell: "bash -c".to_owned(),
            ..SshSpec::new("box".to_owned(), "box.invalid".to_owned())
        };
        Rc::new(SshHost::new(spec, SshHostOptions::default()))
    }

    fn options(factory: &Factory, more: Json) -> OpenSessionOptions {
        let remote_claude = factory.claude("remote-claude", "", SIGNED_IN);
        let mut agent = json!({ "hostId": "box", "command": remote_claude });
        agent.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        factory.options_on(ssh_host(factory), agent)
    }

    /// The host must be Linux: what is stopped there is found under /proc.
    #[cfg(target_os = "linux")]
    #[test]
    fn checks_claude_there_and_runs_the_sessions_claude_there_without_opening_acp() {
        local(async {
            let _features = only_features(&[]);
            let factory = Factory::new();
            let session = factory.open(options(&factory, json!({}))).await.unwrap();
            answers(&session).await;
            session.close().await.unwrap();
            // `--version`, `auth status`, the session's own claude, then its stop there: each over ssh.
            let log = factory.workspace.read("ssh.log");
            let lines: Vec<_> = log.lines().collect();
            assert_eq!(lines.len(), 4, "{log}");
            assert!(lines[2].contains("--permission-mode=default"), "{}", lines[2]);
            assert!(lines[3].contains("orrery_set stopped"), "{}", lines[3]);
            assert_eq!(factory.acp_opened.get(), 0);
        });
    }

    #[test]
    fn refuses_an_experimental_tool_hook_there_before_running_anything() {
        local(async {
            let _features = only_features(&[]);
            let factory = Factory::new();
            let hooked = options(&factory, json!({ "nativeToolHook": "experimental" }));
            let refused = factory.refused(hooked).await;
            says(
                &refused,
                "nativeToolHook: experimental, which Orrery applies only to agents on its own machine; it runs on \
                 ssh host box",
            );
            assert_eq!(refused.details().unwrap()["host"], "box");
            assert!(!factory.exists("ssh.log"));
        });
    }
}

#[test]
fn opens_an_agent_without_the_driver_exactly_as_before() {
    local(async {
        let _features = only_features(&[]);
        let factory = Factory::new();
        let options = factory.options(json!({ "driver": null, "command": "claude-agent-acp" }));
        let Err(opened) = factory.open(options).await else {
            panic!("the ACP client opens nothing");
        };
        says(&opened, "ACP opened");
        assert_eq!(factory.acp_opened.get(), 1);
    });
}

/// #1904: the Claude Agent SDK route hosts a tool-only session with both settings on, on this machine.
#[test]
fn qualifies_for_a_tool_only_session_only_with_both_settings_on() {
    local(async {
        for (coordinator, experimental, refused_as_unavailable) in
            [(true, true, false), (true, false, true), (false, true, true)]
        {
            let _features = only_features(if coordinator { &["coordinator"] } else { &[] });
            let config = json!({ "experimental": { "claude-agent-sdk": experimental } });
            let factory = Factory::configured(config, Some(adapter()));
            // A `claude` that does not exist: past the tool-only check, the route's own preflight refuses it.
            let mut options = factory.options(json!({ "command": "/nonexistent/claude" }));
            options.own_tools_none = true;
            let refused = factory.refused(options).await;
            let details = refused.details().map(|details| Json::Object(details.clone()));
            let details = details.unwrap_or_default();
            let unavailable = details["reason"] == "tool-only-unavailable";
            assert_eq!(unavailable, refused_as_unavailable, "{}", stringify(&details));
            if unavailable {
                assert_eq!(details["route"], "claude-agent-sdk");
            }
        }
    });
}
