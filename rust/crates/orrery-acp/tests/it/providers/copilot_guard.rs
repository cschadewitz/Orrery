//! Copilot CLI's guard: launch-profile refusals, the build pin, slash-command prompts, allow-all and
//! autopilot options and bounded "always" answers (#709).
//!
//! From packages/agents/test/copilot-cli-guard-709.test.ts. No Copilot runs here; the same checks
//! against the real one are in `copilot_acceptance`.

use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_acp::providers::copilot_cli::{
    COPILOT_CLI_VERIFIED_BUILDS, COPILOT_CLI_VERIFIED_VERSIONS, CopilotCliGuard, CopilotLaunch, bounded_option_id,
    copilot_cli_profile_problems, copilot_home_problems, is_copilot_cli_agent, parse_copilot_cli_version,
    starts_with_slash_command,
};
use orrery_acp::providers::{
    ProviderGuard, provider_guard_for, provider_guards, sha256_file, with_guards, with_provider_guards,
};
use orrery_base::{ErrorCode, Result};
use orrery_contracts::acp::{ContentBlock, RequestPermissionRequest};
use orrery_contracts::agents::model::AgentSpec;
use orrery_contracts::agents::{
    AgentHost, AgentSession, OpenSession, OpenSessionOptions, PromptInput, PromptOptions, SecretDelivery,
    SpawnAgentOptions,
};
use orrery_testkit::{TempWorkspace, local, until};
use serde_json::{Value, json};

use super::{
    NONE, Peer, Watched, assert_refused, assert_refused_with, digest, environment, mkdir, opens, text, variables,
};
#[cfg(unix)]
use super::{chmod, symlink};
use crate::common::{Here, agent, typed};

const AUTOPILOT: &str = "https://agentclientprotocol.com/protocol/session-modes#autopilot";

/// The profile Orrery documents. `COPILOT_HOME` is somewhere nothing is.
fn good() -> Value {
    json!({
        "id": "copilot",
        "command": "/opt/copilot/1.0.114/copilot",
        "args": ["--acp", "--stdio", "--no-auto-update", "--disable-builtin-mcps", "--no-ask-user"],
        "env": {
            "COPILOT_HOME": text(std::env::temp_dir().join("copilot-profile")),
            "COPILOT_AUTO_UPDATE": "false",
            "COPILOT_ALLOW_ALL": "false",
        },
    })
}

/// The documented profile with `over` in place of what it says.
fn copilot(over: Value) -> AgentSpec {
    let mut spec = good();
    for (key, value) in over.as_object().expect("an object") {
        spec[key] = value.clone();
    }
    agent(spec)
}

/// The documented profile with more variables, or others.
fn copilot_env(env: Value) -> AgentSpec {
    let mut spec = good();
    for (name, value) in env.as_object().expect("an object") {
        spec["env"][name] = value.clone();
    }
    agent(spec)
}

fn profile_problems<const A: usize, const S: usize>(
    agent: &AgentSpec,
    ambient: [(&str, &str); A],
    session: [(&str, &str); S],
) -> Vec<String> {
    let from_secrets: HashSet<String> = orrery_model::secrets::secret_refs(&agent.env)
        .map(|(name, _)| name.to_owned())
        .collect();
    copilot_cli_profile_problems(&CopilotLaunch {
        agent,
        ambient: &variables(ambient),
        local: true,
        session_env: &variables(session),
        from_secrets: &from_secrets,
    })
}

fn problems(agent: &AgentSpec) -> Vec<String> {
    profile_problems(agent, [], [])
}

/// The digest of the verified build for Linux.
fn linux() -> &'static str {
    let build = COPILOT_CLI_VERIFIED_BUILDS
        .iter()
        .find(|build| build.platform == "linux-x64");
    build.expect("a build for Linux").sha256
}

/// A guard on Linux that finds the verified build at every path.
fn guard<const N: usize>(ambient: [(&str, &str); N]) -> CopilotCliGuard {
    CopilotCliGuard {
        digest: digest(linux()).0,
        platform: "linux-x64".to_owned(),
        environment: environment(ambient),
    }
}

fn guarded(open: &OpenSession, guard: CopilotCliGuard) -> OpenSession {
    with_guards(open.clone(), vec![Rc::new(guard)])
}

fn idle_options() -> Value {
    json!([choice("allow_all", "off"), choice("mode", "#agent")])
}

fn choice(id: &str, current: &str) -> Value {
    json!({ "id": id, "name": id, "type": "select", "currentValue": current, "options": [] })
}

/// An executable that is a placeholder, and a home of its own for its Copilot that is not there yet.
struct Install {
    dir: TempWorkspace,
}

impl Install {
    fn new() -> Self {
        let dir = TempWorkspace::new();
        dir.write("copilot", "x");
        Install { dir }
    }

    fn command(&self) -> String {
        text(self.dir.join("copilot"))
    }

    fn home(&self) -> String {
        text(self.dir.join("profile"))
    }

    fn agent(&self) -> AgentSpec {
        self.agent_with(json!({}))
    }

    fn agent_with(&self, env: Value) -> AgentSpec {
        let mut agent = copilot_env(json!({ "COPILOT_HOME": self.home() }));
        agent.env.extend(copilot(json!({ "env": env })).env);
        agent.command = self.command();
        agent
    }

    fn options(&self) -> OpenSessionOptions {
        OpenSessionOptions::new(Here::new(), self.agent(), text(self.dir.path()))
    }
}

mod recognising_copilot {
    use super::*;

    #[test]
    fn matches_the_copilot_executable_and_package_runners_that_fetch_it() {
        assert!(is_copilot_cli_agent(&copilot(json!({}))));
        for (command, args, is_copilot) in [
            ("C:\\Tools\\Copilot.exe", json!(["--acp"]), true),
            ("npx", json!(["@github/copilot@1.0.114", "--acp"]), true),
            ("/usr/bin/codex-acp", json!(["--acp"]), false),
            ("npx", json!(["@github/copilot-language-server", "--acp"]), true),
        ] {
            let agent = copilot(json!({ "command": command, "args": args }));
            assert_eq!(is_copilot_cli_agent(&agent), is_copilot, "{command} {args}");
        }
    }

    #[test]
    fn leaves_every_other_agent_to_the_generic_session() {
        local(async {
            let other = copilot(json!({ "command": "claude-code-acp" }));
            let found = provider_guard_for(&other, &provider_guards()).expect("no two guards");
            assert!(found.is_none());
            let (open, opened) = opens("copilot", json!([]));
            let opening = with_provider_guards(open)(OpenSessionOptions::new(Here::new(), other, "/w"));
            assert!(opening.await.is_ok());
            assert_eq!(opened.borrow().len(), 1);
        });
    }
}

mod launch_profile {
    use super::*;

    #[test]
    fn accepts_the_documented_profile() {
        assert_eq!(problems(&copilot(json!({}))), NONE);
    }

    #[test]
    fn refuses_each_flag_that_grants_or_changes_what_runs() {
        for flag in [
            "--allow-all",
            "--allow-all-tools",
            "--yolo",
            "--allow-tool=shell(git:*)",
            "--allow-url",
            "--autopilot",
            "--add-dir",
            "--port",
        ] {
            let mut agent = copilot(json!({}));
            agent.args.push(flag.to_owned());
            let (name, _) = flag.split_once('=').unwrap_or((flag, ""));
            assert!(problems(&agent).join("\n").contains(name), "{flag}");
        }
    }

    #[test]
    fn refuses_autopilot_mode_and_a_profile_without_acp_or_no_auto_update() {
        let args = json!({ "args": ["--acp", "--no-auto-update", "--mode", "autopilot"] });
        assert_eq!(problems(&copilot(args)), ["args: --mode autopilot is not supported"]);
        assert_eq!(
            problems(&copilot(json!({ "args": ["--stdio"] }))),
            ["args: --acp is missing", "args: --no-auto-update is missing"]
        );
    }

    #[test]
    fn refuses_a_package_runner_a_relative_command_and_another_host() {
        let runner = json!({ "command": "npx", "args": ["@github/copilot", "--acp", "--no-auto-update"] });
        assert!(problems(&copilot(runner))[0].contains("package runner"));
        assert!(problems(&copilot(json!({ "command": "copilot" })))[0].contains("absolute path"));
        let remote = copilot_cli_profile_problems(&CopilotLaunch {
            agent: &copilot(json!({})),
            ambient: &IndexMap::new(),
            local: false,
            session_env: &IndexMap::new(),
            from_secrets: &HashSet::new(),
        });
        assert!(remote[0].contains("this computer only"));
    }

    #[test]
    fn refuses_allow_all_and_autopilot_variables_configured_or_inherited() {
        assert_eq!(
            problems(&copilot_env(json!({ "COPILOT_ALLOW_ALL": "true" }))),
            ["env: COPILOT_ALLOW_ALL approves tools without asking Orrery"]
        );
        let mut without = copilot(json!({}));
        without.env.shift_remove("COPILOT_ALLOW_ALL");
        assert_eq!(
            profile_problems(&without, [("COPILOT_ALLOW_ALL", "yes")], []),
            ["env: COPILOT_ALLOW_ALL approves tools without asking Orrery (inherited from the daemon's environment)"]
        );
        let agent = copilot(json!({}));
        assert!(profile_problems(&agent, [("COPILOT_PLAN_THEN_AUTOPILOT", "1")], [])[0].contains("AUTOPILOT"));
        assert_eq!(profile_problems(&agent, [("COPILOT_ALLOW_ALL", "true")], []), NONE);
    }

    #[test]
    fn needs_its_own_copilot_home_and_auto_update_off() {
        let without_home = copilot(json!({ "env": { "COPILOT_AUTO_UPDATE": "false" } }));
        assert!(problems(&without_home)[0].contains("COPILOT_HOME"));
        let updating = copilot(json!({ "env": { "COPILOT_HOME": "/p" } }));
        assert!(problems(&updating)[0].contains("COPILOT_AUTO_UPDATE"));
    }

    #[test]
    fn refuses_tokens_written_into_the_config_or_inherited_and_accepts_secret_references() {
        let written = copilot_env(json!({ "GH_TOKEN": "ghp_x" }));
        assert!(problems(&written)[0].contains("GH_TOKEN is written into Orrery's config"));
        let agent = copilot(json!({}));
        let inherited = profile_problems(&agent, [("GITHUB_TOKEN", "ghp_y")], []);
        assert!(inherited[0].contains("GITHUB_TOKEN is inherited"));
        assert_eq!(profile_problems(&agent, [("GITHUB_TOKEN", "")], []), NONE);
        let secret = copilot_env(json!({ "COPILOT_PROVIDER_API_KEY": { "secret": "byok" } }));
        assert_eq!(problems(&secret), NONE);
    }

    #[test]
    fn never_puts_a_token_value_in_a_problem() {
        let agent = copilot_env(json!({ "GH_TOKEN": "ghp_needle" }));
        let said = profile_problems(&agent, [("GITHUB_TOKEN", "ghp_needle2")], []).join(",");
        assert!(!said.contains("needle"));
    }
}

/// config.json as Copilot writes it: two comment lines, then JSON.
fn config(extra: Value) -> String {
    let mut config = json!({ "firstLaunchAt": "2026-11-23T09:28:01.155Z" });
    for (key, value) in extra.as_object().expect("an object") {
        config[key] = value.clone();
    }
    format!(
        "// User settings belong in settings.json.\n// This file is managed automatically.\n{}\n",
        orrery_js::json::stringify_indent(&config, 2)
    )
}

/// A profile with these files in it.
fn home<const N: usize>(files: [(&str, &str); N]) -> TempWorkspace {
    let home = TempWorkspace::new();
    for (name, text) in files {
        home.write(name, text);
    }
    home
}

async fn home_problems(home: impl AsRef<Path>) -> Vec<String> {
    copilot_home_problems(&text(home)).await
}

mod executable_identity_and_copilots_profile {
    use super::*;

    #[test]
    fn parses_copilot_version() {
        let said = "GitHub Copilot CLI 1.0.114.\nRun 'copilot update' to check for updates.\n";
        assert_eq!(parse_copilot_cli_version(said).as_deref(), Some("1.0.114"));
        assert_eq!(parse_copilot_cli_version("something else"), None);
        assert_eq!(COPILOT_CLI_VERIFIED_VERSIONS, ["1.0.114"]);
    }

    #[test]
    fn opens_a_verified_build_and_refuses_any_other_executable_or_platform_before_the_agent_starts() {
        local(async {
            // Each its own, because what a file's digest is is remembered.
            let [install, other, elsewhere, gone] = std::array::from_fn(|_| Install::new());
            let (open, opened) = opens("copilot", idle_options());
            guarded(&open, guard([]))(install.options()).await.expect("a session");
            assert_eq!(opened.borrow().len(), 1);

            let other_build = CopilotCliGuard {
                digest: digest(&"0".repeat(64)).0,
                ..guard([])
            };
            let opening = guarded(&open, other_build)(other.options());
            assert_refused_with(
                opening.await,
                ErrorCode::NotSupported,
                "not a verified Copilot CLI build",
            );
            let other_platform = CopilotCliGuard {
                platform: "win32-arm64".to_owned(),
                ..guard([])
            };
            let opening = guarded(&open, other_platform)(elsewhere.options());
            assert_refused_with(opening.await, ErrorCode::NotSupported, "not on win32-arm64");
            let mut absent = gone.options();
            absent.agent.command = "/nonexistent/copilot".to_owned();
            assert_refused(guarded(&open, guard([]))(absent).await, ErrorCode::AgentTransport);
            assert_eq!(opened.borrow().len(), 1);
        });
    }

    #[test]
    fn hashes_the_file() {
        local(async {
            let install = Install::new();
            assert_eq!(
                sha256_file(install.command()).await.expect("a digest"),
                "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881"
            );
        });
    }

    #[test]
    fn refuses_a_bad_profile_without_hashing_anything() {
        local(async {
            let install = Install::new();
            let (digest, hashed) = digest(linux());
            let (open, opened) = opens("copilot", idle_options());
            let mut options = install.options();
            options.agent = copilot(json!({ "args": ["--acp", "--yolo"] }));
            let opening = guarded(&open, CopilotCliGuard { digest, ..guard([]) })(options);
            assert_refused(opening.await, ErrorCode::ConfigInvalid);
            assert_eq!(hashed.get(), 0);
            assert!(opened.borrow().is_empty());
        });
    }

    #[test]
    fn accepts_a_fresh_or_signed_in_profile_and_the_state_copilot_writes_during_orrerys_sessions() {
        local(async {
            let fresh = TempWorkspace::new();
            assert_eq!(home_problems(fresh.join("copilot-profile")).await, NONE);
            let signed_in = config(json!({
                "loggedInUsers": [{ "host": "https://github.com", "login": "x" }],
                "lastLoggedInUser": { "login": "x" },
            }));
            let used = home([
                ("config.json", &signed_in),
                ("settings.json.lock", ""),
                ("session-store.db", ""),
                ("settings.json", r#"{ "banner": "never", "model": "gpt-5" }"#),
                (
                    "permissions-config.json",
                    r#"{ "locations": { "/w": { "tool_approvals": [], "allowed_directories": [] } } }"#,
                ),
                ("logs/process.log", "{}"),
                ("session-state/a", "{}"),
            ]);
            mkdir(used.join("installed-plugins"));
            assert_eq!(home_problems(used.path()).await, NONE);
        });
    }

    #[test]
    fn refuses_saved_approvals_trust_hooks_mcp_servers_plugins_unknown_files_and_shared_directories() {
        local(async {
            let dir = home([
                ("config.json", &config(json!({ "trustedFolders": ["/w"] }))),
                (
                    "settings.json",
                    r#"{ "allowedUrls": ["example.com"], "defaultPermissionMode": "allow-all", "banner": "never" }"#,
                ),
                (
                    "permissions-config.json",
                    r#"{ "locations": { "/w": { "tool_approvals": ["shell(touch)"] } } }"#,
                ),
                ("mcp-config.json", "{}"),
                ("hooks/a.json", "{}"),
                ("installed-plugins/p", "{}"),
            ]);
            let mut problems = home_problems(dir.path()).await;
            problems.sort();
            let mut expected = [
                "COPILOT_HOME config.json sets trustedFolders",
                "COPILOT_HOME settings.json sets allowedUrls",
                "COPILOT_HOME settings.json sets defaultPermissionMode",
                "COPILOT_HOME permissions-config.json holds saved approvals",
                "COPILOT_HOME holds mcp-config.json, which Orrery cannot tell is harmless",
                "COPILOT_HOME holds hooks, which Orrery cannot tell is harmless",
                "COPILOT_HOME has installed plugins",
            ];
            expected.sort_unstable();
            assert_eq!(problems, expected);
            let broken = home([("settings.json", "{ not json")]);
            assert_eq!(
                home_problems(broken.path()).await,
                ["COPILOT_HOME settings.json cannot be read"]
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_profile_others_can_write_and_a_link_to_one() {
        local(async {
            let dir = TempWorkspace::new();
            let (shared, link) = (dir.join("shared"), dir.join("shared-link"));
            mkdir(&shared);
            chmod(&shared, 0o777);
            assert_eq!(
                home_problems(&shared).await,
                [format!(
                    "COPILOT_HOME {} can be written by other users",
                    shared.display()
                )]
            );
            symlink(&shared, &link);
            assert!(home_problems(link).await[0].contains("symbolic link"));
        });
    }

    #[test]
    fn refuses_to_start_from_a_profile_with_problems() {
        local(async {
            let (open, opened) = opens("copilot", idle_options());
            let install = Install::new();
            install
                .dir
                .write("profile/settings.json", r#"{ "allowedUrls": ["example.com"] }"#);
            let opening = guarded(&open, guard([]))(install.options());
            assert_refused_with(
                opening.await,
                ErrorCode::ConfigInvalid,
                "settings.json sets allowedUrls",
            );
            assert!(opened.borrow().is_empty());
        });
    }
}

mod answers {
    use super::*;

    fn request(kinds: &[&str]) -> RequestPermissionRequest {
        let options: Vec<_> = kinds
            .iter()
            .map(|kind| json!({ "optionId": kind, "kind": kind, "name": kind }))
            .collect();
        typed(json!({
            "sessionId": "s",
            "toolCall": { "toolCallId": "t", "title": "touch x" },
            "options": options,
        }))
    }

    #[test]
    fn answers_copilots_always_allow_with_allow_once() {
        let offered = request(&["allow_once", "allow_always", "reject_once"]);
        let answer = |request, chosen| bounded_option_id(request, chosen);
        assert_eq!(answer(&offered, Some("allow_always")).as_deref(), Some("allow_once"));
        assert_eq!(answer(&offered, Some("allow_once")).as_deref(), Some("allow_once"));
        assert_eq!(answer(&offered, Some("reject_once")).as_deref(), Some("reject_once"));
        assert_eq!(answer(&offered, None), None);
        let no_once = request(&["allow_always", "reject_once"]);
        assert_eq!(answer(&no_once, Some("allow_always")), None);
    }

    #[test]
    fn wraps_the_persons_answer_on_the_way_out() {
        local(async {
            let install = Install::new();
            let (open, opened) = opens("copilot", idle_options());
            let mut options = install.options();
            options.ask_permission = Some(Rc::new(|_, _, _| {
                Box::pin(async { Ok(Some("allow_always".to_owned())) })
            }));
            guarded(&open, guard([]))(options).await.expect("a session");
            let ask = opened.borrow()[0].ask_permission.clone().expect("somebody to ask");
            let answer = ask(request(&["allow_once", "allow_always", "reject_once"]), None, None);
            assert_eq!(answer.await.expect("an answer").as_deref(), Some("allow_once"));
        });
    }
}

mod session_guard {
    use super::*;

    fn guard_session(session: &Rc<Watched>) -> Result<Rc<dyn AgentSession>> {
        CopilotCliGuard::default().guard(session.clone())
    }

    fn idle() -> Rc<Watched> {
        Watched::new("copilot", idle_options())
    }

    async fn prompt(session: &Rc<dyn AgentSession>, input: impl Into<PromptInput>) -> Result<()> {
        let turn = session.prompt(input.into(), PromptOptions::default()).await;
        turn.map(drop)
    }

    #[test]
    fn refuses_a_prompt_that_starts_with_a_slash_command_before_copilot_sees_it() {
        local(async {
            let inner = idle();
            let session = guard_session(&inner).expect("a session");
            for input in [
                PromptInput::from("/allow-all on"),
                PromptInput::from("  /yolo"),
                PromptInput::from("/ALLOW-ALL on"),
                PromptInput::Blocks(vec![ContentBlock::text("\n/autopilot on")]),
            ] {
                assert_refused(prompt(&session, input).await, ErrorCode::NotSupported);
            }
            assert!(inner.prompts.borrow().is_empty());
            prompt(&session, "fix the bug in /src/a.ts").await.expect("a turn");
            assert_eq!(inner.prompts.borrow().len(), 1);
            let blocks = vec![ContentBlock::text("ok"), ContentBlock::text("/yolo")];
            assert!(starts_with_slash_command(&PromptInput::Blocks(blocks)));
        });
    }

    #[test]
    fn refuses_to_turn_on_allow_all_or_autopilot() {
        local(async {
            let inner = idle();
            let session = guard_session(&inner).expect("a session");
            for (option, value) in [
                ("allow_all", "on".into()),
                ("allow_all", true.into()),
                ("mode", AUTOPILOT.into()),
            ] {
                let set = session.set_config_option(option, value).await;
                assert_refused(set, ErrorCode::NotSupported);
            }
            let set = session.set_config_option("model", "gpt-5".into()).await;
            set.expect("an option set");
            assert_eq!(inner.configured.take(), [("model".to_owned(), "gpt-5".into())]);
        });
    }

    #[test]
    fn refuses_a_session_that_opens_with_allow_all_on_and_closes_it() {
        local(async {
            let inner = Watched::new("copilot", json!([choice("allow_all", "on")]));
            assert_refused_with(guard_session(&inner), ErrorCode::NotSupported, "allow_all");
            until(|| inner.closes.get() > 0).await;
        });
    }

    #[test]
    fn ends_a_session_that_reports_autopilot_turned_on_and_fails_the_next_prompt() {
        local(async {
            let inner = idle();
            let session = guard_session(&inner).expect("a session");
            inner.report(json!([choice("allow_all", "off"), choice("mode", AUTOPILOT)]));
            until(|| inner.closes.get() > 0).await;
            assert!(inner.cancels.get() > 0);
            assert_refused(prompt(&session, "hello").await, ErrorCode::NotSupported);
        });
    }

    #[test]
    fn keeps_the_rest_of_the_session_as_it_was() {
        local(async {
            let inner = idle();
            let session = guard_session(&inner).expect("a session");
            assert_eq!(session.acp_session_id(), "a");
            assert_eq!(session.config_options(), inner.config_options());
        });
    }
}

mod the_environment_copilot_actually_receives {
    use super::*;

    /// A start with the guard that finds nothing wrong with the daemon's environment.
    async fn start(options: OpenSessionOptions) -> (Result<Rc<dyn AgentSession>>, usize) {
        let (open, opened) = opens("copilot", idle_options());
        let started = guarded(&open, guard([]))(options).await;
        let opened = opened.borrow().len();
        (started, opened)
    }

    async fn assert_not_started(options: OpenSessionOptions, text: &str) {
        let (started, opened) = start(options).await;
        assert_refused_with(started, ErrorCode::ConfigInvalid, text);
        assert_eq!(opened, 0);
    }

    #[test]
    fn checks_the_sessions_own_env_overrides_not_only_the_agents_config() {
        local(async {
            let install = Install::new();
            for (name, value, problem) in [
                ("COPILOT_ALLOW_ALL", "true", "COPILOT_ALLOW_ALL"),
                ("COPILOT_AUTO_UPDATE", "true", "COPILOT_AUTO_UPDATE"),
                ("GH_TOKEN", "ghp_x", "GH_TOKEN is written"),
            ] {
                let mut options = install.options();
                options.env = Some(variables([(name, value)]));
                assert_not_started(options, problem).await;
            }
        });
    }

    #[test]
    fn inspects_the_copilot_home_a_session_override_points_at() {
        local(async {
            let install = Install::new();
            let dirty = home([("settings.json", r#"{"allowedUrls":["example.com"]}"#)]);
            let mut options = install.options();
            options.env = Some(variables([("COPILOT_HOME", &text(dirty.path()))]));
            assert_not_started(options, "settings.json sets allowedUrls").await;
        });
    }

    #[test]
    fn refuses_control_variables_it_cannot_read_because_they_come_from_a_secret() {
        for variable in ["COPILOT_HOME", "COPILOT_ALLOW_ALL", "COPILOT_AUTO_UPDATE"] {
            let agent = copilot_env(json!({ variable: { "secret": "s" } }));
            let problem = format!("{variable} comes from a secret");
            assert!(problems(&agent).join(",").contains(&problem));
            // The host applies secrets after the session's overrides, so an override is not what runs.
            let home = text(std::env::temp_dir().join("copilot-profile"));
            let value = if variable == "COPILOT_HOME" { &home } else { "false" };
            let overridden = profile_problems(&agent, [], [(variable, value)]);
            assert!(overridden.join(",").contains(&problem));
        }
    }

    #[test]
    fn treats_a_variable_a_secret_fills_as_unreadable_even_under_a_session_override() {
        local(async {
            let install = Install::new();
            let mut options = install.options();
            options.agent = install.agent_with(json!({ "COPILOT_ALLOW_ALL": { "secret": "s" } }));
            let secret = json!({ "host": "local", "provider": "env", "name": "SOME_VALUE" });
            options.secrets = Some(typed(json!({ "s": secret })));
            options.env = Some(variables([("COPILOT_ALLOW_ALL", "false")]));
            assert_not_started(options, "COPILOT_ALLOW_ALL comes from a secret").await;
        });
    }

    #[test]
    fn checks_the_start_itself_with_the_arguments_the_host_is_given() {
        local(async {
            let install = Install::new();
            let host = Peer::new("s").host();
            let mut options = install.options();
            options.host = host.clone();
            let (agent, cwd) = (options.agent.clone(), options.cwd.clone());
            let prepared = guard([]).prepare(options).await.expect("a profile without problems");
            let start = async |env: Option<IndexMap<String, String>>, secrets: Option<Vec<SecretDelivery>>| {
                let options = SpawnAgentOptions {
                    cwd: cwd.clone(),
                    env,
                    secrets,
                    ..SpawnAgentOptions::default()
                };
                AgentHost::spawn_agent(&*prepared.host, &agent, options).await
            };

            let granting = start(Some(variables([("COPILOT_ALLOW_ALL", "true")])), None).await;
            assert_refused_with(granting, ErrorCode::ConfigInvalid, "COPILOT_ALLOW_ALL approves tools");
            let delivery = SecretDelivery {
                id: "s".to_owned(),
                source: typed(json!({ "provider": "env", "name": "X" })),
                env: vec!["COPILOT_AUTO_UPDATE".to_owned()],
            };
            let hidden = start(None, Some(vec![delivery])).await;
            let problem = "COPILOT_AUTO_UPDATE comes from a secret";
            assert_refused_with(hidden, ErrorCode::ConfigInvalid, problem);
            let other = Install::new();
            let moved = start(Some(variables([("COPILOT_HOME", &other.home())])), None).await;
            assert_refused_with(moved, ErrorCode::ConfigInvalid, "COPILOT_HOME changed");
            assert!(host.spawned.borrow().is_empty());

            // The start Orrery checked goes through to the host unchanged.
            start(None, None).await.expect("a start");
            let spawned = host.spawned.take();
            assert_eq!(spawned.len(), 1);
            assert_eq!(spawned[0].0, agent);
            assert_eq!(spawned[0].1.cwd, cwd);
        });
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_copilot_home_spelled_other_than_canonically_existing_or_not() {
        local(async {
            let install = Install::new();
            let dir = TempWorkspace::new();
            mkdir(dir.join("made"));
            let root = text(dir.path());
            for leaf in ["made", "missing"] {
                let written = text(dir.join(leaf));
                for spelling in [
                    format!("{root}/{leaf}/"),
                    format!("{root}//{leaf}"),
                    format!("{root}/./{leaf}"),
                    format!("{root}/x/../{leaf}"),
                ] {
                    let agent = copilot_env(json!({ "COPILOT_HOME": spelling }));
                    let problem = format!("write COPILOT_HOME as {written}, the path Orrery checks and Copilot opens");
                    assert_eq!(problems(&agent), [format!("env: {problem}")]);
                    assert_eq!(
                        home_problems(&spelling).await,
                        [format!(
                            "COPILOT_HOME {spelling} is not a canonical path; write it as {written}"
                        )]
                    );
                    let mut options = install.options();
                    options.env = Some(variables([("COPILOT_HOME", &spelling)]));
                    assert_not_started(options, &problem).await;
                }
            }
        });
    }

    #[cfg(unix)]
    #[test]
    fn launches_copilot_with_exactly_the_copilot_home_it_checked() {
        local(async {
            let install = Install::new();
            let dir = TempWorkspace::new();
            let seen = dir.join("seen");
            // Stands in for Copilot: records the COPILOT_HOME it was started with, byte for byte.
            let records = format!(
                "printf '%s' \"$COPILOT_HOME\" > '{0}.part' && mv '{0}.part' '{0}'",
                seen.display()
            );
            let command = text(dir.script("copilot", &records));
            for leaf in ["missing", "made"] {
                let home = text(dir.join(leaf));
                if leaf == "made" {
                    mkdir(&home);
                }
                assert_eq!(home_problems(&home).await, NONE);
                let mut options = install.options();
                options.agent = copilot_env(json!({ "COPILOT_HOME": home }));
                options.agent.command = command.clone();
                options.env = Some(variables([("COPILOT_HOME", &home)]));
                let start = SpawnAgentOptions {
                    cwd: text(dir.path()),
                    env: options.env.clone(),
                    ..SpawnAgentOptions::default()
                };
                let agent = options.agent.clone();
                let prepared = guard([]).prepare(options).await.expect("a profile without problems");
                let process = prepared.host.spawn_agent(&agent, start).await.expect("a start");
                until(|| seen.exists()).await;
                assert_eq!(dir.read("seen"), home);
                process.exited().await.expect("an exit");
                std::fs::remove_file(&seen).expect("removed");
            }
        });
    }

    #[test]
    fn treats_a_daemon_variable_the_host_withholds_as_absent_exactly_as_the_spawn_does() {
        local(async {
            let install = Install::new();
            let (open, opened) = opens("copilot", idle_options());
            let open = guarded(&open, guard([("GITHUB_TOKEN", "ghp_x")]));
            let mut options = install.options();
            let secret = json!({ "host": "local", "provider": "env", "name": "GITHUB_TOKEN" });
            options.secrets = Some(typed(json!({ "gh": secret })));
            open(options).await.expect("a session");
            assert_eq!(opened.borrow().len(), 1);
            let opening = open(install.options());
            assert_refused_with(opening.await, ErrorCode::ConfigInvalid, "GITHUB_TOKEN is inherited");
        });
    }
}

mod profile_entries_are_checked_for_type_ownership_and_permissions {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn refuses_case_variants_of_windows_launch_controls_and_ambiguous_profile_names() {
        local(async {
            for key in ["Copilot_Home", "copilot_allow_all", "gh_token"] {
                let problems = profile_problems(&copilot(json!({})), [(key, "x")], []);
                assert!(problems[0].contains(&key.to_uppercase()));
            }
            let dir = TempWorkspace::new();
            for name in ["profile.", "profile ", "profile:stream"] {
                assert!(home_problems(dir.join(name)).await[0].contains("local drive path"));
            }
        });
    }

    #[cfg(windows)]
    #[test]
    fn refuses_writable_windows_profiles_entries_and_parents_until_repaired() {
        // TEMP can be shared with other accounts, which the profile check refuses.
        let icacls = |path: &Path, change: &[&str]| {
            let status = std::process::Command::new("icacls.exe").arg(path).args(change).status();
            assert!(status.expect("icacls").success());
        };
        local(async {
            let user = std::env::var("USERPROFILE").expect("a home directory");
            let root = tempfile::Builder::new().tempdir_in(user).expect("a directory");
            let home = root.path().join("profile");
            let file = home.join("settings.json");
            mkdir(&home);
            std::fs::write(&file, "{}").expect("a file");
            for path in [root.path(), &home, &file] {
                icacls(path, &["/grant", "*S-1-1-0:M"]);
                let found = home_problems(&home).await;
                let missing = home_problems(root.path().join("missing")).await;
                icacls(path, &["/remove:g", "*S-1-1-0"]);
                assert!(found[0].contains("can be changed by other users"), "{found:?}");
                if path == root.path() {
                    assert!(missing[0].contains("can be changed by other users"), "{missing:?}");
                }
            }
            assert_eq!(home_problems(&home).await, NONE);
        });
    }

    #[test]
    fn treats_only_a_confirmed_absence_as_empty() {
        local(async {
            let root = home([("file", "x")]);
            assert_eq!(home_problems(root.join("missing")).await, NONE);
            let below = home_problems(root.join("file/below")).await;
            let expected = if cfg!(windows) {
                "is not a directory"
            } else {
                "cannot be inspected (ENOTDIR)"
            };
            assert!(below[0].contains(expected), "{below:?}");
            assert_eq!(
                home_problems(root.join("file")).await,
                [format!(
                    "COPILOT_HOME {} is not a directory",
                    root.join("file").display()
                )]
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn calls_a_missing_profile_private_only_where_no_one_else_can_create_it() {
        local(async {
            let root = TempWorkspace::new();
            assert_eq!(home_problems(root.join("a/b/profile")).await, NONE);

            let open = TempWorkspace::new();
            chmod(open.path(), 0o777);
            let problems = home_problems(open.join("profile")).await;
            assert!(problems[0].contains("can be written by other users"), "{problems:?}");
            // A link anywhere on the path is refused, even one to a private directory.
            let links = TempWorkspace::new();
            let link = links.join("link");
            symlink(root.path(), &link);
            mkdir(root.join("a"));
            let profile = link.join("a/profile");
            assert_eq!(
                home_problems(&profile).await,
                [format!(
                    "{}, on the path to COPILOT_HOME {}, is a symbolic link; give COPILOT_HOME as a path without links",
                    link.display(),
                    profile.display()
                )]
            );
            // A dangling link is not an absence: Copilot would follow it and create the profile
            // elsewhere.
            let dangling = TempWorkspace::new();
            let profile = dangling.join("profile");
            symlink(open.join("elsewhere"), &profile);
            assert_eq!(
                home_problems(&profile).await,
                [format!("COPILOT_HOME {} is a symbolic link", profile.display())]
            );
            let mid = dangling.join("mid");
            symlink(open.join("gone"), &mid);
            let profile = mid.join("profile");
            assert_eq!(
                home_problems(&profile).await,
                [format!(
                    "{}, where COPILOT_HOME {} would be created, is a symbolic link",
                    mid.display(),
                    profile.display()
                )]
            );

            let above = TempWorkspace::new();
            chmod(above.path(), 0o777);
            mkdir(above.join("mine"));
            let profile = above.join("mine/profile");
            assert_eq!(home_problems(&profile).await[0], changeable(&above, &profile));
        });
    }

    #[cfg(unix)]
    fn changeable(above: &TempWorkspace, profile: &Path) -> String {
        format!(
            "{}, on the path to COPILOT_HOME {}, can be changed by other users",
            above.path().display(),
            profile.display()
        )
    }

    #[cfg(unix)]
    #[test]
    fn checks_the_path_to_an_existing_profile_too_and_refuses_links_on_it() {
        local(async {
            let above = TempWorkspace::new();
            let profile = above.join("mine/profile");
            mkdir(&profile);
            assert_eq!(home_problems(&profile).await, NONE);
            chmod(above.path(), 0o777);
            assert_eq!(home_problems(&profile).await, [changeable(&above, &profile)]);

            // An existing profile reached through a link is refused, wherever the link leads.
            chmod(above.path(), 0o700);
            let closed = TempWorkspace::new();
            let via = closed.join("via");
            symlink(above.join("mine"), &via);
            assert_eq!(
                home_problems(via.join("profile")).await,
                [format!(
                    "{}, on the path to COPILOT_HOME {}, is a symbolic link; give COPILOT_HOME as a path without links",
                    via.display(),
                    via.join("profile").display()
                )]
            );
            let direct = closed.join("direct");
            symlink(&profile, &direct);
            assert_eq!(
                home_problems(&direct).await,
                [format!("COPILOT_HOME {} is a symbolic link", direct.display())]
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_recognised_entry_of_the_wrong_type_or_behind_a_link() {
        local(async {
            let root = home([("logs", "x")]);
            mkdir(root.join("config.json"));
            let elsewhere = home([("settings.json", "{}")]);
            symlink(elsewhere.join("settings.json"), root.join("settings.json"));
            symlink(elsewhere.path(), root.join("session-state"));
            assert_eq!(
                home_problems(root.path()).await,
                [
                    "COPILOT_HOME config.json is not a file",
                    "COPILOT_HOME logs is not a directory",
                    "COPILOT_HOME session-state is a symbolic link",
                    "COPILOT_HOME settings.json is a symbolic link",
                ]
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_recognised_entry_others_can_write() {
        local(async {
            let root = home([("permissions-config.json", "{}")]);
            chmod(root.join("permissions-config.json"), 0o666);
            mkdir(root.join("logs"));
            chmod(root.join("logs"), 0o777);
            assert_eq!(
                home_problems(root.path()).await,
                [
                    "COPILOT_HOME logs can be written by other users",
                    "COPILOT_HOME permissions-config.json can be written by other users",
                ]
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn refuses_an_entry_that_belongs_to_another_user() {
        // Only root can give a file away.
        if orrery_sys::process::getuid() != Some(0) {
            return;
        }
        local(async {
            let root = home([("config.json", "{}")]);
            std::os::unix::fs::chown(root.join("config.json"), Some(65534), Some(65534)).expect("given away");
            assert_eq!(
                home_problems(root.path()).await,
                ["COPILOT_HOME config.json belongs to another user"]
            );
        });
    }

    #[test]
    fn refuses_json_whose_top_level_is_not_an_object() {
        local(async {
            let root = home([("config.json", "[]"), ("settings.json", "null")]);
            assert_eq!(
                home_problems(root.path()).await,
                [
                    "COPILOT_HOME config.json cannot be read",
                    "COPILOT_HOME settings.json cannot be read",
                ]
            );
        });
    }
}
