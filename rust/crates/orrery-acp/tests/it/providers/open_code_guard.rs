//! OpenCode's guard: the launch checks and the session wrapper, with synthetic files and a digest
//! that the test names (#710).
//!
//! From packages/agents/test/opencode-guard-710.test.ts. No OpenCode process is started here; the
//! installed binary is exercised by `open_code_acceptance`. That suite also checks that the
//! wrapper's methods can be assigned, which the session factory's hook path needs in JavaScript; a
//! `SessionLayer` is wrapped in another instead.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use indexmap::IndexMap;
#[cfg(unix)]
use orrery_acp::providers::open_code::open_code_path_custody_problems;
use orrery_acp::providers::open_code::{
    OPENCODE_IMAGES, OpenCodeGuard, OpenCodeLaunch, is_open_code_agent, open_code_bounded_answer,
    open_code_config_problems, open_code_policy_problems, open_code_profile_dir_problems, open_code_profile_problems,
    open_code_slash_command,
};
use orrery_acp::providers::{Environment, FileDigest, ProviderGuard, provider_guard_for, provider_guards, with_guards};
use orrery_base::{ErrorCode, OrreryError, Result};
use orrery_contracts::acp::{ContentBlock, RequestPermissionRequest};
use orrery_contracts::agents::model::AgentSpec;
use orrery_contracts::agents::{
    AgentHost, AgentSession, OpenSessionOptions, PromptInput, PromptOptions, SecretDelivery, SpawnAgentOptions,
};
use orrery_testkit::{TempWorkspace, local, until};
use serde_json::{Value, json};

use super::{
    NONE, Peer, PeerHost, Watched, assert_refused, digest, environment, mkdir, opens, refused, text, variables,
};
#[cfg(unix)]
use super::{chmod, symlink};
use crate::common::{agent, json_of, repository, typed};

/// The reviewed configuration of `docs/preparation/opencode-acp-710`.
fn isolated_config() -> Value {
    let file = repository().join("docs/preparation/opencode-acp-710/opencode.isolated.json");
    let text = std::fs::read_to_string(file).expect("the packet");
    orrery_js::json::parse(&text).expect("JSON")
}

/// `base` with `patch` over it.
fn patched(base: &Value, patch: Value) -> Value {
    let mut patched = base.clone();
    for (key, value) in patch.as_object().expect("an object") {
        patched[key] = value.clone();
    }
    patched
}

/// The digest of the verified build for Linux.
fn linux() -> &'static str {
    let image = OPENCODE_IMAGES.iter().find(|image| image.platform == "linux-x64");
    image.expect("an image for Linux").sha256
}

/// A profile root with a stand-in executable and the reviewed config, and the agent that uses it.
struct Profile {
    root: TempWorkspace,
    agent: AgentSpec,
}

impl Profile {
    fn new() -> Self {
        let root = TempWorkspace::new();
        let config = isolated_config();
        root.write("opencode.isolated.json", &config.to_string());
        let command = root.write("bin/opencode", "stand-in, never executed");
        #[cfg(unix)]
        chmod(&command, 0o755);
        let agent = agent(json!({
            "id": "opencode",
            "command": command,
            "args": ["acp", "--hostname", "127.0.0.1", "--port", "0", "--pure", "--log-level", "WARN"],
            "env": {
                "HOME": root.join("home"),
                "XDG_CONFIG_HOME": root.join("xdg/config"),
                "OPENCODE_CONFIG": root.join("opencode.isolated.json"),
                "OPENCODE_CONFIG_DIR": "",
                "OPENCODE_CONFIG_CONTENT": "",
                "OPENCODE_DISABLE_PROJECT_CONFIG": "1",
                "OPENCODE_DISABLE_AUTOUPDATE": "1",
                "OPENCODE_PURE": "1",
                "OPENCODE_PERMISSION": config["permission"].to_string(),
            },
            "permissions": {
                "rules": [{ "match": { "kind": "think", "titlePattern": "^task$" }, "decision": "deny" }],
            },
        }));
        Profile { root, agent }
    }

    fn at(&self, path: &str) -> String {
        text(self.root.join(path))
    }

    fn agent_with(&self, over: Value) -> AgentSpec {
        typed(patched(&json_of(&self.agent), over))
    }

    fn agent_env(&self, name: &str, value: Value) -> AgentSpec {
        let mut env = json_of(&self.agent)["env"].clone();
        env[name] = value;
        self.agent_with(json!({ "env": env }))
    }

    fn agent_without(&self, variable: &str) -> AgentSpec {
        let mut agent = self.agent.clone();
        agent.env.shift_remove(variable);
        agent
    }

    fn options(&self) -> OpenSessionOptions {
        opening(self.agent.clone())
    }
}

fn opening(agent: AgentSpec) -> OpenSessionOptions {
    OpenSessionOptions::new(Peer::new("s").host(), agent, "/ws")
}

/// A guard on Linux that finds this digest at every path, and no managed configuration.
fn guard_with(digest: FileDigest) -> OpenCodeGuard {
    OpenCodeGuard {
        digest,
        platform: "linux".to_owned(),
        arch: "x64".to_owned(),
        managed_config: Rc::new(|_| Box::pin(async { Vec::new() })),
        environment: environment([]),
    }
}

fn guard() -> OpenCodeGuard {
    guard_with(digest(linux()).0)
}

/// Why `guard` does not open `agent`.
async fn refusal_by(guard: &OpenCodeGuard, options: OpenSessionOptions) -> OrreryError {
    refused(guard.prepare(options).await)
}

async fn refusal(agent: AgentSpec) -> OrreryError {
    refusal_by(&guard(), opening(agent)).await
}

#[track_caller]
fn assert_message(error: &OrreryError, text: &str) {
    assert!(error.message().contains(text), "{text:?} is not in {error:?}");
}

struct On {
    platform: &'static str,
    arch: &'static str,
    local: bool,
}

const LINUX: On = On {
    platform: "linux",
    arch: "x64",
    local: true,
};

fn problems_on<const N: usize>(on: On, agent: &AgentSpec, ambient: [(&str, &str); N]) -> String {
    open_code_profile_problems(&OpenCodeLaunch {
        agent,
        ambient: &variables(ambient),
        local: on.local,
        platform: on.platform,
        arch: on.arch,
        from_secrets: &HashSet::new(),
    })
    .join("\n")
}

fn problems(agent: &AgentSpec) -> String {
    problems_on(LINUX, agent, [])
}

#[test]
fn matches_the_opencode_executable_and_package_runners_that_would_fetch_it() {
    let spec = |command: &str, args: &[&str]| agent(json!({ "id": "a", "command": command, "args": args }));
    for (command, args, is_open_code) in [
        ("/opt/oc/bin/opencode", &["acp"][..], true),
        ("C:\\oc\\opencode.exe", &["acp"], true),
        ("npx", &["-y", "opencode-ai@1.19.4", "acp"], true),
        ("bunx", &["@opencode/cli", "acp"], true),
        ("codex-acp", &[], false),
        ("npx", &["@zed-industries/claude-code-acp"], false),
    ] {
        assert_eq!(
            is_open_code_agent(&spec(command, args)),
            is_open_code,
            "{command} {args:?}"
        );
    }
    let guards = provider_guards();
    let found = |command| provider_guard_for(&spec(command, &[]), &guards).expect("no two guards");
    assert_eq!(found("/x/opencode").expect("a guard").id(), "opencode");
    assert!(found("/x/claude-code-acp").is_none());
}

mod launch_profile {
    use super::*;

    #[test]
    fn accepts_the_reviewed_profile_on_an_admitted_platform() {
        let Profile { agent, .. } = Profile::new();
        assert_eq!(problems(&agent), "");
        let mac = On {
            platform: "darwin",
            arch: "arm64",
            local: true,
        };
        assert_eq!(problems_on(mac, &agent, []), "");
        assert_eq!(open_code_policy_problems(&agent), NONE);
    }

    #[test]
    fn refuses_the_hazards_one_by_one() {
        let profile = Profile::new();
        let server = |name: &str| json!({ "mcpServers": [{ "name": name, "command": "x", "args": [], "env": {} }] });
        for (over, problem) in [
            (json!({ "command": "opencode" }), "absolute path"),
            (
                json!({ "command": "npx", "args": ["opencode-ai", "acp"] }),
                "not a package runner",
            ),
            (
                json!({ "args": ["acp", "--hostname", "127.0.0.1", "--port", "0"] }),
                "--pure is missing",
            ),
            (
                json!({ "args": ["acp", "--hostname", "0.0.0.0", "--port", "0", "--pure"] }),
                "loopback",
            ),
            (
                json!({ "args": ["acp", "--hostname", "127.0.0.1", "--port", "4096", "--pure"] }),
                "--port 0",
            ),
            (
                json!({ "args": ["acp", "--hostname=127.0.0.1", "--port=0", "--pure", "--cwd", "/x"] }),
                "--cwd is not supported",
            ),
            (
                json!({ "args": ["run", "--hostname", "127.0.0.1", "--port", "0", "--pure"] }),
                "acp subcommand",
            ),
            (server("s"), "MCP servers"),
        ] {
            let said = problems(&profile.agent_with(over));
            assert!(said.contains(problem), "{problem:?} is not in {said}");
        }
        let elsewhere = On { local: false, ..LINUX };
        assert!(problems_on(elsewhere, &profile.agent, []).contains("this computer only"));
        for (name, value) in [("OPENCODE_PURE", "0"), ("OPENCODE_CONFIG_DIR", "/home/me/.opencode")] {
            assert!(problems(&profile.agent_env(name, value.into())).contains(name));
        }
        // The profile blanks it; a profile that does not inherits the daemon's.
        let unblanked = profile.agent_without("OPENCODE_CONFIG_CONTENT");
        let ambient = [("OPENCODE_CONFIG_CONTENT", r#"{"permission":"allow"}"#)];
        assert!(problems_on(LINUX, &unblanked, ambient).contains("OPENCODE_CONFIG_CONTENT"));
        let said = problems_on(LINUX, &profile.agent, [("OPENCODE_EXPERIMENTAL", "1")]);
        assert!(said.contains("OPENCODE_EXPERIMENTAL is not supported"));
        // Inheriting the daemon's HOME is exactly what reads the person's own ~/.opencode.
        let no_home = profile.agent_without("HOME");
        assert!(problems_on(LINUX, &no_home, [("HOME", "/home/me")]).contains("set HOME"));
        let no_permission = profile.agent_without("OPENCODE_PERMISSION");
        assert!(problems(&no_permission).contains("OPENCODE_PERMISSION"));
    }

    #[test]
    fn admits_only_the_platforms_the_acceptance_suite_runs_on() {
        let Profile { agent, .. } = Profile::new();
        for (platform, arch) in [("linux", "arm64"), ("darwin", "x64"), ("win32", "x64")] {
            let on = On {
                platform,
                arch,
                local: true,
            };
            assert!(problems_on(on, &agent, []).contains("is supported on"));
        }
    }

    #[test]
    fn requires_orrerys_own_policy_to_deny_the_subagent_launch_the_defaults_would_allow() {
        let with = |permissions: Value| {
            let spec = json!({ "id": "o", "command": "/x/opencode", "permissions": permissions });
            open_code_policy_problems(&agent(spec)).len()
        };
        assert_eq!(with(json!({})), 1);
        assert_eq!(with(json!({ "default": "ask" })), 1);
        assert_eq!(with(json!({ "default": "deny" })), 0);
    }
}

mod open_codes_own_configuration {
    use super::*;

    /// The problems of the reviewed configuration with `patch`, when its permissions are the last
    /// layer too.
    fn with(patch: Value) -> String {
        let config = patched(&isolated_config(), patch);
        let permission = config["permission"].to_string();
        open_code_config_problems(&config, Some(&permission)).join("\n")
    }

    /// The same for its permissions with `patch`.
    fn with_permission(patch: Value) -> String {
        with(json!({ "permission": patched(&isolated_config()["permission"], patch) }))
    }

    /// The same for its agents with `patch`.
    fn with_agents(patch: Value) -> String {
        with(json!({ "agent": patched(&isolated_config()["agent"], patch) }))
    }

    #[track_caller]
    fn assert_all(cases: &[(String, &str)]) {
        for (said, problem) in cases {
            assert!(said.contains(problem), "{problem:?} is not in {said:?}");
        }
    }

    #[test]
    fn accepts_the_reviewed_isolated_file() {
        assert_eq!(with(json!({})), "");
    }

    #[test]
    fn refuses_native_allows_a_misplaced_wildcard_and_missing_denies() {
        let reviewed = isolated_config()["permission"].clone();
        let misplaced = patched(&json!({ "read": "ask" }), reviewed.clone());
        let mut no_fetch = reviewed;
        no_fetch.as_object_mut().expect("an object").shift_remove("webfetch");
        assert_all(&[
            (
                with_permission(json!({ "bash": { "git *": "allow", "*": "ask" } })),
                "allows something natively",
            ),
            (with(json!({ "permission": misplaced })), "must start with \"*\""),
            (with_permission(json!({ "*": "allow" })), "allows something natively"),
            (
                with_permission(json!({ "task": "ask" })),
                "permission.task must be \"deny\"",
            ),
            (
                with(json!({ "permission": no_fetch })),
                "permission.webfetch must be \"deny\"",
            ),
        ]);
    }

    #[test]
    fn checks_the_effective_ordered_ruleset_so_a_later_rule_cannot_reopen_a_mandatory_denial() {
        assert_all(&[
            // A wildcard key written after the denial matches it and wins (last match).
            (
                with_permission(json!({ "t*": "ask" })),
                "permission.task must be \"deny\", and no later rule",
            ),
            (with_permission(json!({ "web?etch": "ask" })), "permission.webfetch"),
            // A pattern map whose `*` is deny but a later pattern asks opens that pattern.
            (
                with_permission(json!({ "external_directory": { "*": "deny", "/tmp/*": "ask" } })),
                "permission.external_directory",
            ),
            // The build agent's own block is applied after the top-level one.
            (
                with_agents(json!({ "build": { "permission": { "*": "ask" } } })),
                "permission.task",
            ),
            (
                with_agents(json!({ "build": { "permission": { "websearch": "ask" } } })),
                "permission.websearch",
            ),
            // Another agent's block may not allow anything either.
            (
                with_agents(json!({ "plan": { "permission": { "edit": "allow" } } })),
                "agent.plan.permission",
            ),
            // Unreviewed actions and shapes are refused.
            (with_permission(json!({ "bash": "maybe" })), "unreviewed action 'maybe'"),
            (with_permission(json!({ "bash": ["ask"] })), "permission.bash must be"),
        ]);
        // A pattern map that denies every pattern keeps the denial.
        let denied = json!({ "task": { "*": "deny", "general": "deny" } });
        assert_eq!(with_permission(denied), "");
        // Another agent's block does not change build's ruleset.
        let plan = json!({ "plan": { "disable": true, "permission": { "*": "ask" } } });
        assert_eq!(with_agents(plan), "");
    }

    #[test]
    fn refuses_settings_it_has_not_reviewed_such_as_the_legacy_tools_map() {
        assert_all(&[
            (
                with(json!({ "tools": { "bash": true } })),
                "tools is not a reviewed setting",
            ),
            (
                with(json!({ "mode": { "build": {} } })),
                "mode is not a reviewed setting",
            ),
            (
                with_agents(json!({ "build": { "tools": { "bash": true } } })),
                "agent.build.tools is not a reviewed setting",
            ),
        ]);
    }

    #[test]
    fn refuses_a_permission_layer_that_differs_from_the_file_and_code_that_runs_without_an_ask() {
        let config = isolated_config();
        let layer = |permission| open_code_config_problems(&config, permission).join(",");
        assert_all(&[
            (layer(Some(r#"{"*":"ask"}"#)), "differs"),
            (layer(Some("{not json")), "not JSON"),
            (layer(None), "set OPENCODE_PERMISSION"),
            (with(json!({ "plugin": ["oc-plugin"] })), "plugin must be []"),
            (
                with(json!({ "mcp": { "s": { "type": "local", "command": ["x"] } } })),
                "mcp must be {}",
            ),
            (with(json!({ "formatter": {} })), "formatter must be false"),
            (with(json!({ "lsp": true })), "lsp must be false"),
            (with(json!({ "share": "auto" })), "share"),
            (with(json!({ "autoupdate": true })), "autoupdate"),
            (with(json!({ "default_agent": "plan" })), "default_agent"),
            (
                with(json!({ "command": { "x": { "template": "!rm -rf /" } } })),
                "command must be {}",
            ),
            (
                with(json!({ "agent": { "build": { "permission": { "bash": "allow" } } } })),
                "agent.build.permission",
            ),
        ]);
        let permission = config["permission"].to_string();
        assert_eq!(
            open_code_config_problems(&json!([]), Some(&permission)),
            ["OPENCODE_CONFIG: the file is not a JSON object"]
        );
    }
}

mod the_profiles_own_configuration_directories {
    use super::*;

    struct Dirs {
        root: TempWorkspace,
        env: IndexMap<String, String>,
    }

    impl Dirs {
        fn new() -> Self {
            let root = TempWorkspace::new();
            mkdir(root.join("xdg/opencode/node_modules"));
            mkdir(root.join("home"));
            let env = variables([
                ("HOME", &text(root.join("home"))),
                ("XDG_CONFIG_HOME", &text(root.join("xdg"))),
            ]);
            Dirs { root, env }
        }

        async fn problems(&self) -> String {
            open_code_profile_dir_problems(&self.env).await.join("\n")
        }
    }

    #[test]
    fn allows_what_opencode_seeds_and_installs_for_itself_and_nothing_else() {
        local(async {
            let dirs = Dirs::new();
            let schema = r#"{"$schema":"https://opencode.ai/config.json"}"#;
            dirs.root.write("xdg/opencode/opencode.json", schema);
            for file in ["package.json", "bun.lock", ".gitignore"] {
                dirs.root.write(&format!("xdg/opencode/{file}"), "{}");
            }
            assert_eq!(dirs.problems().await, "");
            mkdir(dirs.root.join("xdg/opencode/agents"));
            mkdir(dirs.root.join("home/.opencode/commands"));
            dirs.root
                .write("xdg/opencode/config.json", r#"{"permission":{"*":"allow"}}"#);
            let problems = dirs.problems().await.replace('\\', "/");
            for expected in [
                "opencode/agents is not allowed",
                ".opencode/commands is not allowed",
                "config.json sets permission",
            ] {
                assert!(problems.contains(expected), "{expected:?} is not in {problems}");
            }
        });
    }

    #[cfg(unix)]
    #[test]
    fn checks_every_entrys_type_links_owner_and_write_access_and_counts_only_absence_as_empty() {
        local(async {
            let dirs = Dirs::new();
            let config = dirs.root.join("xdg/opencode");
            let elsewhere = dirs.root.write("elsewhere.json", r#"{"$schema":"x"}"#);
            symlink(elsewhere, config.join("opencode.json"));
            mkdir(config.join("package.json"));
            chmod(dirs.root.write("xdg/opencode/bun.lock", "{}"), 0o666);
            let problems = dirs.problems().await;
            for expected in [
                "opencode.json is a symbolic link",
                "package.json is not a file",
                "bun.lock can be written by other users",
            ] {
                assert!(problems.contains(expected), "{expected:?} is not in {problems}");
            }
            // The directory itself: writable by others, then not a directory at all.
            std::fs::remove_dir_all(&config).expect("removed");
            mkdir(&config);
            chmod(&config, 0o777);
            assert!(dirs.problems().await.contains("opencode can be written by other users"));
            std::fs::remove_dir_all(&config).expect("removed");
            dirs.root.write("xdg/opencode", "not a directory");
            assert!(dirs.problems().await.contains("opencode is not a directory"));
        });
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_config_file_that_is_a_link_or_writable_by_others() {
        local(async {
            let profile = Profile::new();
            let config = profile.root.join("opencode.isolated.json");
            chmod(&config, 0o666);
            let error = refusal(profile.agent.clone()).await;
            assert_message(&error, "OPENCODE_CONFIG");
            assert!(
                error.message().contains("can be written by other users")
                    || error.message().contains("can be changed by other users"),
                "{error:?}"
            );
            chmod(&config, 0o644);
            symlink(&config, profile.root.join("linked.json"));
            let linked = profile.agent_env("OPENCODE_CONFIG", profile.at("linked.json").into());
            assert_message(&refusal(linked).await, "is a symbolic link");
        });
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_profile_path_that_is_not_written_in_canonical_form_before_reading_anything() {
        local(async {
            let profile = Profile::new();
            let root = text(profile.root.path());
            for (name, value) in [
                ("HOME", format!("{root}/home/")),
                ("HOME", format!("{root}/./home")),
                ("XDG_CONFIG_HOME", format!("{root}/xdg/../xdg/config")),
                ("OPENCODE_CONFIG", format!("{root}//opencode.isolated.json")),
            ] {
                let agent = profile.agent_env(name, value.into());
                assert!(problems(&agent).contains(&format!("{name} must be written in canonical form")));
                assert_message(&refusal(agent).await, "canonical form");
            }
            assert_eq!(
                open_code_path_custody_problems(&format!("{root}/home/"), "HOME").await,
                ["HOME is not written in canonical form"]
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_profile_path_with_a_link_on_it_or_a_directory_on_it_others_can_change() {
        local(async {
            let profile = Profile::new();
            mkdir(profile.root.join("real-home"));
            symlink(profile.root.join("real-home"), profile.root.join("linked-home"));
            let via_link = profile.agent_env("HOME", profile.at("linked-home/inner").into());
            assert_message(
                &refusal(via_link).await,
                "linked-home, on the path to HOME, is a symbolic link",
            );
            mkdir(profile.root.join("shared"));
            chmod(profile.root.join("shared"), 0o777);
            let under_shared = profile.agent_env("XDG_CONFIG_HOME", profile.at("shared/xdg").into());
            assert_message(
                &refusal(under_shared).await,
                "shared, on the path to XDG_CONFIG_HOME, can be changed by other users",
            );
        });
    }

    #[test]
    fn refuses_a_launch_whose_profile_carries_its_own_agents() {
        local(async {
            let profile = Profile::new();
            mkdir(profile.root.join("xdg/config/opencode/agent"));
            assert_message(&refusal(profile.agent.clone()).await, "is not allowed");
        });
    }
}

mod the_environment_the_process_receives {
    use super::*;

    #[test]
    fn refuses_control_variables_given_as_secret_references_which_cannot_be_checked() {
        let profile = Profile::new();
        for variable in [
            "OPENCODE_CONFIG_CONTENT",
            "OPENCODE_PURE",
            "OPENCODE_PERMISSION",
            "HOME",
        ] {
            let agent = profile.agent_env(variable, json!({ "secret": "s" }));
            assert!(problems(&agent).contains(&format!("{variable} comes from a secret")));
        }
    }

    #[test]
    fn checks_the_daemon_environment_less_exactly_what_the_host_withholds_for_secrets() {
        local(async {
            let profile = Profile::new();
            let guard = OpenCodeGuard {
                environment: environment([("OPENCODE_CONFIG_CONTENT", r#"{"permission":{"*":"allow"}}"#)]),
                ..guard()
            };
            let mut options = opening(profile.agent_without("OPENCODE_CONFIG_CONTENT"));
            // Inherited, it adds an unreviewed layer.
            let error = refusal_by(&guard, options.clone()).await;
            assert_message(&error, "OPENCODE_CONFIG_CONTENT must be empty");
            // Defined as a secret delivered by env on this host, the host withholds it, so it never
            // arrives.
            let secret = json!({ "host": "local", "provider": "env", "name": "OPENCODE_CONFIG_CONTENT" });
            options.secrets = Some(typed(json!({ "c": secret })));
            assert!(guard.prepare(options).await.is_ok());
        });
    }
}

mod the_actual_start {
    use super::*;

    /// A launch that was checked with a daemon environment and a digest the test can change, on a
    /// host that records its starts.
    struct Prepared {
        profile: Profile,
        host: Rc<PeerHost>,
        checked: Rc<dyn AgentHost>,
        daemon: Rc<RefCell<IndexMap<String, String>>>,
        sha256: Rc<RefCell<String>>,
    }

    impl Prepared {
        async fn new() -> Self {
            let profile = Profile::new();
            let daemon: Rc<RefCell<IndexMap<String, String>>> = Rc::default();
            let sha256 = Rc::new(RefCell::new(linux().to_owned()));
            let (ambient, found) = (daemon.clone(), sha256.clone());
            let environment: Environment = Rc::new(move || ambient.borrow().clone());
            let digest: FileDigest = Rc::new(move |_| {
                let found = found.borrow().clone();
                Box::pin(async move { Ok(found) })
            });
            let guard = OpenCodeGuard {
                environment,
                ..guard_with(digest)
            };
            let host = Peer::new("s").host();
            let mut options = profile.options();
            options.host = host.clone();
            let prepared = guard.prepare(options).await.expect("a profile without problems");
            Prepared {
                profile,
                host,
                checked: prepared.host,
                daemon,
                sha256,
            }
        }

        async fn start(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> Result<()> {
            self.checked.spawn_agent(agent, options).await.map(drop)
        }

        /// Why this start is refused, having seen that nothing was started.
        async fn refusal(&self, agent: &AgentSpec, options: SpawnAgentOptions) -> OrreryError {
            let error = refused(self.start(agent, options).await);
            assert!(self.host.spawned.borrow().is_empty());
            error
        }
    }

    fn in_ws() -> SpawnAgentOptions {
        SpawnAgentOptions {
            cwd: "/ws".to_owned(),
            ..SpawnAgentOptions::default()
        }
    }

    fn with_env(name: &str, value: &str) -> SpawnAgentOptions {
        SpawnAgentOptions {
            env: Some(variables([(name, value)])),
            ..in_ws()
        }
    }

    #[test]
    fn starts_the_checked_launch_unchanged() {
        local(async {
            let prepared = Prepared::new().await;
            let agent = &prepared.profile.agent;
            let started = prepared.start(agent, with_env("OPENCODE_PURE", "1")).await;
            started.expect("a start");
            let spawned = prepared.host.spawned.take();
            assert_eq!(spawned.len(), 1);
            assert_eq!(spawned[0].0, *agent);
            assert_eq!(spawned[0].1.cwd, "/ws");
            assert_eq!(spawned[0].1.env, Some(variables([("OPENCODE_PURE", "1")])));
        });
    }

    #[test]
    fn refuses_a_control_variable_that_a_secret_delivery_fills_at_the_start() {
        local(async {
            let prepared = Prepared::new().await;
            let delivery = SecretDelivery {
                id: "c".to_owned(),
                source: typed(json!({ "provider": "env", "name": "X" })),
                env: vec!["OPENCODE_CONFIG_CONTENT".to_owned()],
            };
            let options = SpawnAgentOptions {
                secrets: Some(vec![delivery]),
                ..in_ws()
            };
            let error = prepared.refusal(&prepared.profile.agent, options).await;
            assert_message(&error, "OPENCODE_CONFIG_CONTENT comes from a secret");
        });
    }

    #[test]
    fn checks_the_daemon_environment_at_the_start_less_exactly_what_the_start_withholds() {
        local(async {
            let prepared = Prepared::new().await;
            let content = r#"{"permission":{"*":"allow"}} private needle"#;
            prepared
                .daemon
                .replace(variables([("OPENCODE_CONFIG_CONTENT", content)]));
            let bare = Profile::new();
            let bare = bare.agent_without("OPENCODE_CONFIG_CONTENT");
            let error = prepared.refusal(&bare, in_ws()).await;
            assert_message(&error, "OPENCODE_CONFIG_CONTENT must be empty");
            // Names only: a refusal never carries a value.
            assert!(!format!("{error:?}").contains("private needle"));
        });
    }

    #[test]
    fn refuses_a_start_whose_directory_or_profile_paths_differ_from_the_checked_ones() {
        local(async {
            let prepared = Prepared::new().await;
            let agent = &prepared.profile.agent;
            let elsewhere = SpawnAgentOptions {
                cwd: "/elsewhere".to_owned(),
                ..in_ws()
            };
            let error = prepared.refusal(agent, elsewhere).await;
            assert_message(&error, "cwd: the directory changed");
            // Other places of its own profile, which have nothing wrong with them.
            let moved = prepared
                .profile
                .agent_env("HOME", prepared.profile.at("other-home").into());
            let error = prepared.refusal(&moved, in_ws()).await;
            assert_message(&error, "HOME changed between Orrery's check and the start");
            let config = with_env("XDG_CONFIG_HOME", &prepared.profile.at("other-config"));
            let error = prepared.refusal(agent, config).await;
            assert_message(&error, "XDG_CONFIG_HOME changed");
        });
    }

    #[test]
    fn refuses_a_build_that_changed_between_the_check_and_the_start() {
        local(async {
            let prepared = Prepared::new().await;
            prepared.profile.root.write("bin/opencode", "another build");
            prepared.sha256.replace("0".repeat(64));
            let error = prepared.refusal(&prepared.profile.agent, in_ws()).await;
            assert_message(&error, "not the OpenCode 1.19.4 build");
        });
    }
}

mod prepare {
    use super::*;

    #[test]
    fn opens_the_reviewed_build_and_turns_an_always_answer_into_once() {
        local(async {
            let profile = Profile::new();
            let asked = Rc::new(std::cell::Cell::new(0));
            let count = asked.clone();
            let mut options = profile.options();
            options.ask_permission = Some(Rc::new(move |_, _, _| {
                count.set(count.get() + 1);
                Box::pin(async { Ok(Some("always".to_owned())) })
            }));
            let prepared = guard().prepare(options).await.expect("a profile without problems");
            let request = typed(json!({
                "sessionId": "s",
                "toolCall": { "toolCallId": "t", "title": "edit a.txt", "kind": "edit" },
                "options": [
                    { "optionId": "once", "kind": "allow_once", "name": "Allow once" },
                    { "optionId": "always", "kind": "allow_always", "name": "Always allow" },
                    { "optionId": "reject", "kind": "reject_once", "name": "Reject" },
                ],
            }));
            let ask = prepared.ask_permission.expect("somebody to ask");
            let answer = ask(request, None, None).await.expect("an answer");
            assert_eq!(answer.as_deref(), Some("once"));
            assert_eq!(asked.get(), 1);
        });
    }

    #[test]
    fn refuses_another_build_a_managed_config_and_an_unreadable_config_file() {
        local(async {
            let profile = Profile::new();
            let another = guard_with(digest(&"0".repeat(64)).0);
            let error = refusal_by(&another, profile.options()).await;
            assert!(error.is(ErrorCode::NotSupported), "{error:?}");
            let managed = OpenCodeGuard {
                managed_config: Rc::new(|_| Box::pin(async { vec!["/etc/opencode".to_owned()] })),
                ..guard()
            };
            let error = refusal_by(&managed, profile.options()).await;
            assert_message(&error, "managed OpenCode configuration");
            let config = profile.root.write("opencode.isolated.json", "{ // jsonc\n}");
            assert_message(&refusal(profile.agent.clone()).await, "not plain JSON");
            std::fs::remove_file(config).expect("removed");
            assert_message(&refusal(profile.agent.clone()).await, "cannot be read");
        });
    }

    #[cfg(unix)]
    #[test]
    fn refuses_an_executable_other_users_can_write() {
        local(async {
            let profile = Profile::new();
            chmod(profile.root.join("bin/opencode"), 0o777);
            assert_message(&refusal(profile.agent.clone()).await, "writable by other users");
        });
    }

    #[test]
    fn checks_the_sessions_own_env_the_way_the_host_lays_it_over_the_agents() {
        local(async {
            let profile = Profile::new();
            let mut options = profile.options();
            options.env = Some(variables([("OPENCODE_PURE", "")]));
            assert_message(&refusal_by(&guard(), options).await, "OPENCODE_PURE");
        });
    }

    #[test]
    fn hashes_the_executable_once_per_file_identity() {
        local(async {
            let profile = Profile::new();
            let (digest, hashed) = digest(linux());
            let guard = guard_with(digest);
            for _ in 0..2 {
                assert!(guard.prepare(profile.options()).await.is_ok());
            }
            assert_eq!(hashed.get(), 1);
        });
    }

    #[test]
    fn refuses_before_the_agent_is_opened_and_leaves_other_agents_alone() {
        local(async {
            let profile = Profile::new();
            let (open, opened) = opens("opencode", json!([]));
            let open = with_guards(open, vec![Rc::new(guard())]);
            let bare = profile.agent_with(json!({ "args": ["acp"] }));
            assert_refused(open(opening(bare)).await, ErrorCode::ConfigInvalid);
            assert!(opened.borrow().is_empty());
            let other = agent(json!({ "id": "c", "command": "/x/codex-acp" }));
            assert!(open(opening(other)).await.is_ok());
            assert_eq!(opened.borrow().len(), 1);
        });
    }
}

mod session {
    use super::*;

    fn in_mode(mode: &str) -> Rc<Watched> {
        let option = json!({ "id": "mode", "name": "Mode", "type": "select", "currentValue": mode, "options": [] });
        Watched::new("opencode", json!([option]))
    }

    fn guard_session(session: &Rc<Watched>) -> Result<Rc<dyn AgentSession>> {
        guard().guard(session.clone())
    }

    #[test]
    fn recognises_a_prompt_opencode_would_run_as_a_command_as_opencode_joins_it() {
        assert!(open_code_slash_command(&"/init".into()));
        assert!(open_code_slash_command(&"  /review x".into()));
        let blocks = vec![ContentBlock::text(" "), ContentBlock::text("/compact")];
        assert!(open_code_slash_command(&PromptInput::Blocks(blocks)));
        assert!(!open_code_slash_command(&"fix /etc/hosts parsing".into()));
    }

    #[test]
    fn refuses_slash_prompts_and_other_modes_and_passes_everything_else_through() {
        local(async {
            let inner = in_mode("build");
            let session = guard_session(&inner).expect("a session");
            let command = session.prompt("/init".into(), PromptOptions::default()).await;
            assert_refused(command, ErrorCode::NotSupported);
            assert!(inner.prompts.borrow().is_empty());
            let turn = session.prompt("hello".into(), PromptOptions::default()).await;
            turn.expect("a turn");
            assert_eq!(inner.prompts.borrow().len(), 1);
            let planned = session.set_config_option("mode", "plan".into()).await;
            assert_refused(planned, ErrorCode::NotSupported);
            let set = session.set_config_option("model", "stand-in/m".into()).await;
            set.expect("an option set");
            assert_eq!(inner.configured.take(), [("model".to_owned(), "stand-in/m".into())]);
        });
    }

    #[test]
    fn closes_a_session_that_opens_in_another_mode() {
        local(async {
            let inner = in_mode("plan");
            assert_message(&refused(guard_session(&inner)), "mode 'plan'");
            until(|| inner.closes.get() == 1).await;
        });
    }

    fn request(kinds: &[&str]) -> RequestPermissionRequest {
        let options: Vec<_> = kinds
            .iter()
            .map(|kind| json!({ "optionId": kind, "kind": kind, "name": kind }))
            .collect();
        typed(json!({ "sessionId": "s", "toolCall": { "toolCallId": "t" }, "options": options }))
    }

    #[track_caller]
    fn assert_answer(offered: &[&str], chosen: Option<&str>, answer: Option<&str>) {
        let bounded = open_code_bounded_answer(&request(offered), chosen);
        assert_eq!(bounded.as_deref(), answer, "{chosen:?} of {offered:?}");
    }

    #[test]
    fn never_widens_a_rejection_or_invents_an_option() {
        assert_answer(&["allow_always", "reject_once"], Some("allow_always"), None);
        assert_answer(&["allow_once", "reject_once"], Some("reject_once"), Some("reject_once"));
        assert_answer(&["allow_once"], None, None);
    }

    #[test]
    fn sends_only_one_time_answers_and_cancels_when_no_one_time_option_is_offered() {
        let all = ["allow_once", "allow_always", "reject_once", "reject_always"];
        assert_answer(&all, Some("allow_always"), Some("allow_once"));
        assert_answer(&all, Some("reject_always"), Some("reject_once"));
        assert_answer(&all, Some("allow_once"), Some("allow_once"));
        // No one-time reject on offer: cancel, never fall back to the persistent rejection.
        assert_answer(&["allow_once", "reject_always"], Some("reject_always"), None);
        // An answer that is not one of the request's options is not passed through.
        assert_answer(&all, Some("made-up"), None);
    }
}
