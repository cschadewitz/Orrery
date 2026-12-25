//! Cline's guard, with Cline played in the test (#711).
//!
//! From packages/agents/test/cline-acp-711.test.ts. These pin Orrery's half: what a launch must look
//! like, what a permission ask is rewritten to before the policy reads it, and what the session
//! refuses. The installed Cline is exercised by `cline_acceptance`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_acp::open_acp_session;
use orrery_acp::providers::cline::{
    CLINE_CLI_VERIFIED_IMAGES, CLINE_CLI_VERIFIED_VERSIONS, ClineGuard, ClineHost, ClineImageCheck, ClineLaunchEnv,
    PreparedCline, cline_bounded_option_id, cline_file_problems, cline_image_problems, cline_profile_problems,
    cline_refusal, is_cline_agent, normalize_cline_call,
};
use orrery_acp::providers::{provider_guards, with_guards};
use orrery_base::{ErrorCode, Result};
use orrery_contracts::acp::{RequestPermissionRequest, ToolCallUpdate};
use orrery_contracts::agents::model::AgentSpec;
use orrery_contracts::agents::{
    AgentHost, AgentSession, OpenSession, OpenSessionOptions, PromptOptions, SecretDelivery, SpawnAgentOptions,
};
use orrery_testkit::{TempWorkspace, local, until};
use serde_json::{Value, json};

use super::{
    NONE, Peer, PeerHost, assert_refused, assert_says, chosen, environment, mkdir, outcomes, refused, text, variables,
};
#[cfg(unix)]
use super::{chmod, symlink};
use crate::common::{agent, json_of, sleep, typed};

const VERSION: &str = "3.0.75";
const SESSION: &str = "cline-fixture-session-1";

fn pinned() -> &'static str {
    let (_, images) = CLINE_CLI_VERIFIED_IMAGES
        .iter()
        .find(|(version, _)| *version == VERSION)
        .expect("the version");
    images
        .iter()
        .find(|(name, _)| *name == "linux-x64")
        .expect("the image")
        .1
}

/// Says every executable has this digest, on Linux: in these tests it is a placeholder file.
fn image(digest: &str) -> ClineImageCheck {
    ClineImageCheck {
        platform: Some("linux-x64".to_owned()),
        digest: Some(super::digest(digest).0),
    }
}

/// `AcpAgent.initialize` in 3.0.75.
fn initialize_result(agent_info: Value) -> Value {
    json!({
        "protocolVersion": 1,
        "agentCapabilities": {
            "loadSession": true,
            "promptCapabilities": { "image": true, "audio": false, "embeddedContext": false },
        },
        "agentInfo": agent_info,
        "authMethods": [
            { "id": "cline", "name": "Sign in with Cline" },
            { "id": "cline-pass", "name": "Sign in with ClinePass" },
            { "id": "openai-codex", "name": "Sign in with ChatGPT Subscription" },
        ],
    })
}

/// `buildConfigOptions` in 3.0.75, for a key-configured OpenAI-compatible provider.
fn config_options(auto_approve: bool) -> Value {
    json!([
        {
            "type": "select",
            "id": "provider",
            "name": "Provider",
            "category": "_provider",
            "currentValue": "openai-compatible",
            "options": [{ "value": "cline", "name": "Cline" }],
        },
        {
            "type": "select",
            "id": "model",
            "name": "Model",
            "category": "model",
            "currentValue": "stand-in",
            "options": [{ "value": "stand-in", "name": "stand-in" }],
        },
        {
            "type": "select",
            "id": "mode",
            "name": "Session Mode",
            "category": "mode",
            "currentValue": "act",
            "options": [{ "value": "plan", "name": "Plan" }, { "value": "act", "name": "Act" }],
        },
        { "type": "boolean", "id": "auto_approve", "name": "Auto-approve tools", "currentValue": auto_approve },
    ])
}

/// A Cline whose messages follow 3.0.75's ACP server as read in its source (`apps/cli/src/acp/`).
fn cline() -> Rc<Peer> {
    let peer = Peer::new(SESSION);
    peer.answers(
        "initialize",
        initialize_result(json!({ "name": "cline", "version": VERSION })),
    );
    peer.answers(
        "session/new",
        json!({ "sessionId": SESSION, "configOptions": config_options(false) }),
    );
    peer.on("session/set_config_option", |peer, message| async move {
        let on = message["params"]["value"] == true;
        peer.reply(&message, json!({ "configOptions": config_options(on) }));
    });
    peer
}

/// `requestAcpToolApproval`: a tool's name and input as Cline sends them, with no locations. The
/// peer asks when it is prompted, and ends the turn with the answer in the list this returns.
fn asks_when_prompted(peer: &Peer, tool: &str, input: Value, summary: &str, kind: &str) -> Rc<RefCell<Vec<Value>>> {
    let request = json!({
        "sessionId": SESSION,
        "toolCall": {
            "toolCallId": "call-1",
            "title": format!("{tool}: {summary}"),
            "kind": kind,
            "status": "pending",
            "rawInput": input,
        },
        // `PERMISSION_OPTIONS` in 3.0.75.
        "options": [
            { "optionId": "allow_once", "name": "Allow once", "kind": "allow_once" },
            { "optionId": "allow_always", "name": "Allow always", "kind": "allow_always" },
            { "optionId": "reject_once", "name": "Reject", "kind": "reject_once" },
        ],
    });
    peer.requests_in_turns("session/request_permission", request)
}

/// A launch that is as Orrery wants it.
struct Launch {
    root: TempWorkspace,
    workspace: String,
    home: String,
    config_dir: String,
    command: String,
}

impl Launch {
    fn new() -> Self {
        let root = TempWorkspace::new();
        for dir in ["work/.git", "home", "cline-config"] {
            mkdir(root.join(dir));
        }
        root.write("bin/cline", "placeholder");
        let at = |path: &str| text(root.join(path));
        let (workspace, home) = (at("work"), at("home"));
        let (config_dir, command) = (at("cline-config"), at("bin/cline"));
        Launch {
            root,
            workspace,
            home,
            config_dir,
            command,
        }
    }

    fn at(&self, path: &str) -> String {
        text(self.root.join(path))
    }

    fn mkdir(&self, path: &str) {
        mkdir(self.root.join(path));
    }

    fn agent_with(&self, over: Value) -> AgentSpec {
        let mut spec = json!({
            "id": "cline",
            "command": self.command,
            "args": ["--acp", "--config", self.config_dir],
            "env": { "CLINE_SESSION_BACKEND_MODE": "local", "CLINE_NO_AUTO_UPDATE": "1", "HOME": self.home },
        });
        for (key, value) in over.as_object().expect("an object") {
            spec[key] = value.clone();
        }
        agent(spec)
    }

    fn agent(&self) -> AgentSpec {
        self.agent_with(json!({}))
    }

    fn file_problems(&self) -> Vec<String> {
        cline_file_problems(&self.config_dir, &self.workspace, &self.home)
    }

    fn guard(&self, image: ClineImageCheck) -> ClineGuard {
        let home = self.home.clone();
        ClineGuard {
            home: Rc::new(move || Ok(home.clone())),
            image,
            environment: environment([]),
        }
    }

    fn opener(&self, image: ClineImageCheck) -> OpenSession {
        let open: OpenSession = Rc::new(|options| Box::pin(open_acp_session(options)));
        with_guards(open, vec![Rc::new(self.guard(image))])
    }

    fn options(&self, host: &Rc<PeerHost>, agent: AgentSpec) -> OpenSessionOptions {
        let mut options = OpenSessionOptions::new(host.clone(), agent, &self.workspace);
        options.exit_grace_ms = Some(50);
        options
    }

    async fn open(&self, options: OpenSessionOptions) -> Result<Rc<dyn AgentSession>> {
        self.opener(image(pinned()))(options).await
    }

    /// The answers of a Cline that asks about one call, under the guard and the default policy.
    async fn decides(&self, tool: &str, input: Value, summary: &str, kind: &str) -> Vec<Value> {
        let peer = cline();
        let answers = asks_when_prompted(&peer, tool, input, summary, kind);
        let session = self
            .open(self.options(&peer.host(), self.agent()))
            .await
            .expect("a session");
        session
            .prompt("go".into(), PromptOptions::default())
            .await
            .expect("a turn");
        session.close().await.expect("closed");
        outcomes(&answers)
    }
}

/// The profile's problems when the daemon has `ambient`.
fn problems_with<const N: usize>(agent: &AgentSpec, ambient: [(&str, &str); N]) -> Vec<String> {
    cline_profile_problems(agent, &ClineLaunchEnv::of_agent(agent, variables(ambient)), true)
}

fn profile_problems(agent: &AgentSpec) -> Vec<String> {
    problems_with(agent, [])
}

mod recognition {
    use super::*;

    #[test]
    fn is_the_registered_guard_for_a_cline_executable_and_nothing_else() {
        assert!(provider_guards().iter().any(|guard| guard.id() == "cline"));
        let launch = Launch::new();
        let is_cline = |over| is_cline_agent(&launch.agent_with(over));
        assert!(is_cline(json!({})));
        assert!(is_cline(json!({ "command": "C:\\Tools\\cline.exe" })));
        assert!(is_cline(
            json!({ "command": "/usr/bin/npx", "args": ["cline@3.0.75", "--acp"] })
        ));
        assert!(!is_cline(json!({ "command": "/usr/bin/codex-acp" })));
        assert!(!is_cline(json!({ "command": "/usr/bin/clinestuff" })));
        assert_eq!(CLINE_CLI_VERIFIED_VERSIONS, [VERSION]);
    }
}

mod launch_profile {
    use super::*;

    #[test]
    fn accepts_the_documented_profile() {
        let launch = Launch::new();
        assert_eq!(profile_problems(&launch.agent()), NONE);
        let config = format!("--config={}", launch.config_dir);
        let args = json!({ "args": ["--acp", config, "--thinking", "--reasoning-effort", "low"] });
        assert_eq!(profile_problems(&launch.agent_with(args)), NONE);
    }

    #[test]
    fn refuses_each_argument_command_and_server_it_has_not_reviewed() {
        let launch = Launch::new();
        for (over, problem) in [
            (
                json!({ "args": ["--acp", "--config", "/c", "--yolo"] }),
                "args: --yolo approves tools without asking Orrery",
            ),
            (
                json!({ "args": ["--acp", "--config", "/c", "-y"] }),
                "args: -y approves tools without asking Orrery",
            ),
            (
                json!({ "args": ["--acp", "--config", "/c", "--auto-approve", "true"] }),
                "args: --auto-approve approves tools without asking Orrery",
            ),
            (
                json!({ "args": ["--acp", "--config", "/c", "--hooks-dir", "/h"] }),
                "args: --hooks-dir is not supported",
            ),
            (
                json!({ "args": ["--acp", "--config", "/c", "--data-dir", "/d"] }),
                "args: --data-dir is not supported",
            ),
            (
                json!({ "args": ["--acp", "--config", "/c", "--worktree"] }),
                "args: --worktree is not supported",
            ),
            (json!({ "args": ["--config", "/c"] }), "args: --acp is missing"),
            (json!({ "args": ["--acp"] }), "args: add --config"),
            (
                json!({ "args": ["--acp", "--config", "relative/dir"] }),
                "args: add --config",
            ),
            (
                json!({ "command": "cline" }),
                "command: give the cline executable as an absolute path",
            ),
            (
                json!({ "command": "/usr/bin/npx", "args": ["cline@3.0.75", "--acp", "--config", "/c"] }),
                "command: start the cline executable itself",
            ),
            (
                json!({ "mcpServers": [{ "name": "t", "command": "/bin/t", "args": [], "env": {} }] }),
                "mcpServers: Cline ignores MCP servers",
            ),
        ] {
            assert_says(&profile_problems(&launch.agent_with(over)), problem);
        }
    }

    #[test]
    fn refuses_another_host() {
        let agent = Launch::new().agent();
        let environment = ClineLaunchEnv::of_agent(&agent, IndexMap::new());
        assert_says(
            &cline_profile_problems(&agent, &environment, false),
            "host: Cline is supported on this computer only",
        );
    }

    #[test]
    fn requires_the_local_backend_and_auto_update_off_whoever_sets_them() {
        let launch = Launch::new();
        let bare = launch.agent_with(json!({ "env": { "HOME": launch.home } }));
        assert_eq!(
            profile_problems(&bare),
            [
                "env: set CLINE_SESSION_BACKEND_MODE to \"local\"",
                "env: set CLINE_NO_AUTO_UPDATE to \"1\"",
            ]
        );
        let ambient = [("CLINE_SESSION_BACKEND_MODE", "local"), ("CLINE_NO_AUTO_UPDATE", "1")];
        assert_eq!(problems_with(&bare, ambient), NONE);
        let hub = json!({ "CLINE_SESSION_BACKEND_MODE": "hub", "CLINE_NO_AUTO_UPDATE": "1" });
        assert_eq!(
            profile_problems(&launch.agent_with(json!({ "env": hub }))),
            ["env: set CLINE_SESSION_BACKEND_MODE to \"local\""]
        );
    }

    #[test]
    fn refuses_every_other_cline_variable_configured_or_inherited() {
        let launch = Launch::new();
        let env = json!({
            "CLINE_SESSION_BACKEND_MODE": "local", "CLINE_NO_AUTO_UPDATE": "1", "CLINE_DATA_DIR": "/elsewhere",
        });
        assert_eq!(
            profile_problems(&launch.agent_with(json!({ "env": env }))),
            [
                "env: CLINE_DATA_DIR is not supported; it moves Cline's state, settings or servers outside what Orrery \
              checked"
            ]
        );
        assert_eq!(
            problems_with(&launch.agent(), [("CLINE_MCP_SETTINGS_PATH", "/x.json")]),
            [
                "env: CLINE_MCP_SETTINGS_PATH is not supported (inherited from the daemon's environment or the \
              session); it moves Cline's state, settings or servers outside what Orrery checked"
            ]
        );
        // Provider and model choices are fine.
        let choices = [("CLINE_PROVIDER", "openai-compatible"), ("CLINE_MODEL", "m")];
        assert_eq!(problems_with(&launch.agent(), choices), NONE);
    }

    #[test]
    fn takes_the_api_key_only_as_a_secret_reference() {
        let launch = Launch::new();
        let with_key = |key: Value| {
            let mut env = json!({ "CLINE_SESSION_BACKEND_MODE": "local", "CLINE_NO_AUTO_UPDATE": "1" });
            if !key.is_null() {
                env["CLINE_API_KEY"] = key;
            }
            launch.agent_with(json!({ "env": env }))
        };
        assert_eq!(
            profile_problems(&with_key("sk-literal".into())),
            ["env: CLINE_API_KEY is written into Orrery's config; refer to it as a secret instead"]
        );
        assert_eq!(profile_problems(&with_key(json!({ "secret": "cline-key" }))), NONE);
        let inherited = problems_with(&with_key(Value::Null), [("CLINE_API_KEY", "sk-ambient")]);
        assert!(inherited[0].contains("CLINE_API_KEY is inherited from the daemon's environment"));
    }
}

mod code_cline_would_run_without_asking {
    use super::*;

    #[test]
    fn finds_nothing_in_a_clean_launch() {
        assert_eq!(Launch::new().file_problems(), NONE);
    }

    #[test]
    fn refuses_hooks_and_plugins_of_the_workspace() {
        for (dir, what) in [
            (".cline/hooks", "hooks"),
            (".clinerules/hooks", "hooks"),
            (".cline/plugins", "plugins"),
        ] {
            let launch = Launch::new();
            launch.root.write(&format!("work/{dir}/PreToolUse"), "#!/bin/sh\n");
            let dir = launch.at(&format!("work/{dir}"));
            assert_eq!(
                launch.file_problems(),
                [format!(
                    "files: {dir} holds Cline {what}, which run without asking Orrery"
                )]
            );
        }
    }

    #[test]
    fn looks_up_to_the_repository_root_as_cline_does() {
        let launch = Launch::new();
        launch.mkdir("work/packages/a");
        launch.root.write("work/.cline/hooks/x", "");
        let below = launch.at("work/packages/a");
        assert_eq!(cline_file_problems(&launch.config_dir, &below, &launch.home).len(), 1);
    }

    #[test]
    fn refuses_hooks_and_plugins_in_the_config_directory_and_the_home_directory() {
        let launch = Launch::new();
        for dir in [
            "cline-config/plugins",
            "home/Documents/Cline/Hooks",
            "home/.agents/plugins",
        ] {
            launch.root.write(&format!("{dir}/x.js"), "");
        }
        // The config directory's `plugins` is refused twice: as plugins, and as an entry beside `data`.
        assert_eq!(launch.file_problems().len(), 4);
    }

    #[test]
    fn refuses_clines_own_mcp_servers_and_an_unreadable_settings_file() {
        let launch = Launch::new();
        let settings = |text: &str| {
            launch
                .root
                .write("cline-config/data/settings/cline_mcp_settings.json", text);
            launch.file_problems()
        };
        assert_eq!(settings(r#"{"mcpServers":{}}"#), NONE);
        assert!(settings(r#"{"mcpServers":{"s":{"command":"x"}}}"#)[0].contains("configures MCP servers for Cline"));
        assert_eq!(settings("{not json").len(), 1);
    }
}

mod the_config_directory_deny_by_default {
    use super::*;

    #[test]
    fn accepts_its_state_under_data_and_the_settings_orrery_checks() {
        let launch = Launch::new();
        launch.mkdir("cline-config/data/sessions");
        launch.root.write("cline-config/data/settings/providers.json", "{}");
        let settings = "cline-config/data/settings/global-settings.json";
        launch.root.write(settings, r#"{"telemetryOptOut":true}"#);
        assert_eq!(launch.file_problems(), NONE);
    }

    #[test]
    fn refuses_anything_beside_data() {
        for entry in ["rules", "skills", "workflows", "agents", "cron", "tasks", "notes.txt"] {
            let launch = Launch::new();
            let entry = format!("cline-config/{entry}");
            launch.mkdir(&entry);
            assert_eq!(
                launch.file_problems(),
                [format!(
                    "files: {} is not something Orrery lets Cline load; remove it",
                    launch.at(&entry)
                )]
            );
        }
    }

    #[test]
    fn refuses_a_settings_file_it_does_not_check_and_a_global_tool_auto_approve() {
        let launch = Launch::new();
        let settings = |name: &str| format!("cline-config/data/settings/{name}");
        let (connectors, global) = (settings("connectors.json"), settings("global-settings.json"));
        launch.root.write(&connectors, "{}");
        launch.root.write(&global, r#"{"toolAutoApprove":true}"#);
        assert_eq!(
            launch.file_problems(),
            [
                format!(
                    "files: {} is a Cline setting Orrery does not check; remove it",
                    launch.at(&connectors)
                ),
                format!("files: {} turns toolAutoApprove on; turn it off", launch.at(&global)),
            ]
        );
    }

    #[test]
    fn refuses_clines_default_directory_and_one_inside_the_workspace() {
        let launch = Launch::new();
        let first = |config_dir: &str, cwd: &str| cline_file_problems(config_dir, cwd, &launch.home).swap_remove(0);
        launch.mkdir("home/.cline/data");
        let shared = launch.at("home/.cline");
        assert!(first(&shared, &launch.workspace).contains("is Cline's own default directory"));
        assert!(first(&launch.home, &launch.workspace).contains("is Cline's own default directory"));
        launch.mkdir("work/cline-config");
        let inside = launch.at("work/cline-config");
        assert!(first(&inside, &launch.workspace).contains("is inside the workspace"));
        // A session in a subdirectory: the boundary is still the repository root.
        launch.mkdir("work/pkg/app");
        assert!(first(&inside, &launch.at("work/pkg/app")).contains("is inside the workspace"));
        assert_eq!(launch.file_problems(), NONE);
    }

    #[cfg(unix)]
    #[test]
    fn inspects_exactly_the_paths_cline_receives() {
        // A link or another spelling is refused before anything is inspected.
        let launch = Launch::new();
        let (config_dir, workspace, home) = (&*launch.config_dir, &*launch.workspace, &*launch.home);
        launch.mkdir("home/.cline/data");
        let (shared, link) = (launch.at("home/.cline"), launch.at("looks-separate"));
        symlink(&shared, &link);
        assert_eq!(
            cline_file_problems(&link, workspace, home),
            [format!(
                "files: --config {link} is not a real path (it is {shared}); give --config its real path, with no \
                 link on it"
            )]
        );
        let dotted = format!("{config_dir}/../cline-config");
        let problems = cline_file_problems(&dotted, workspace, home);
        assert!(problems[0].contains(&format!("--config {dotted} is not a real path")));
        let problems = cline_file_problems(&format!("{config_dir}/"), workspace, home);
        assert!(problems[0].contains("is not a real path"));
        let home_link = launch.at("home-link");
        symlink(home, &home_link);
        assert_eq!(
            cline_file_problems(config_dir, workspace, &home_link),
            [format!(
                "files: HOME {home_link} is not a real path (it is {home}); set HOME to its real path, with no link \
                 on it"
            )]
        );
        let work_link = launch.at("work-link");
        symlink(workspace, &work_link);
        let problems = cline_file_problems(config_dir, &work_link, home);
        assert!(problems[0].contains(&format!("the session directory {work_link} is not a real path")));
        assert_eq!(launch.file_problems(), NONE);
    }

    #[cfg(unix)]
    #[test]
    fn fails_closed_on_a_load_directory_it_cannot_read() {
        // Root reads through any mode, so this needs an ordinary user.
        if orrery_sys::process::getuid() == Some(0) {
            return;
        }
        let launch = Launch::new();
        launch.mkdir("work/.cline/hooks");
        chmod(launch.at("work/.cline"), 0o000);
        let problems = launch.file_problems();
        chmod(launch.at("work/.cline"), 0o755);
        assert_says(&problems, "cannot be checked for Cline hooks");
    }

    #[cfg(unix)]
    #[test]
    fn refuses_settings_other_users_can_change() {
        let launch = Launch::new();
        let providers = "cline-config/data/settings/providers.json";
        launch.root.write(providers, "{}");
        chmod(launch.at(providers), 0o666);
        assert_eq!(
            launch.file_problems(),
            [format!(
                "files: {} is writable by other users; make it writable by you alone (chmod go-w)",
                launch.at(providers)
            )]
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_links_and_wrong_types_inside_the_config_directory() {
        let launch = Launch::new();
        let settings = |name: &str| format!("cline-config/data/settings/{name}");
        let (providers, global) = (settings("providers.json"), settings("global-settings.json"));
        launch.mkdir(&global);
        let elsewhere = launch.root.write("elsewhere.json", "{}");
        symlink(elsewhere, launch.root.join(&providers));
        let problems = launch.file_problems();
        for expected in [
            format!(
                "files: {} is a link; Cline's config must hold its own files, not links",
                launch.at(&providers)
            ),
            format!("files: {} is not a file", launch.at(&global)),
        ] {
            assert!(problems.contains(&expected), "{expected} in {problems:#?}");
        }
    }

    #[test]
    fn refuses_a_config_directory_that_is_not_there() {
        let launch = Launch::new();
        let missing = launch.at("missing");
        let problems = cline_file_problems(&missing, &launch.workspace, &launch.home);
        assert!(problems[0].contains("cannot be read"));
    }
}

mod the_executable {
    use super::*;

    #[test]
    fn opens_only_a_verified_build_for_this_platform() {
        local(async {
            let launch = Launch::new();
            let hashed = ClineImageCheck {
                platform: Some("linux-x64".to_owned()),
                digest: None,
            };
            let problems = cline_image_problems(&launch.command, &hashed).await;
            assert_eq!(problems.len(), 1);
            assert_says(&problems, "is not a Cline CLI build Orrery has verified");
            assert_eq!(cline_image_problems(&launch.command, &image(pinned())).await, NONE);
            let elsewhere = ClineImageCheck {
                platform: Some("plan9-mips".to_owned()),
                ..image(pinned())
            };
            assert_eq!(
                cline_image_problems(&launch.command, &elsewhere).await,
                ["platform: Orrery has verified no Cline CLI build for plan9-mips"]
            );
            let absent = cline_image_problems(&launch.at("absent"), &hashed).await;
            assert!(absent[0].contains("cannot be read"));
            let versions: Vec<_> = CLINE_CLI_VERIFIED_IMAGES.iter().map(|(version, _)| *version).collect();
            assert_eq!(versions, CLINE_CLI_VERIFIED_VERSIONS);
        });
    }

    #[test]
    fn refuses_a_swapped_binary_before_starting_anything() {
        local(async {
            let launch = Launch::new();
            let host = cline().host();
            let open = launch.opener(image(&"0".repeat(64)));
            assert_refused(
                open(launch.options(&host, launch.agent())).await,
                ErrorCode::ConfigInvalid,
            );
            assert!(host.spawned.borrow().is_empty());
        });
    }
}

mod what_an_ask_says {
    use super::*;

    fn call(title: &str, raw_input: Value, kind: &str) -> ToolCallUpdate {
        typed(json!({ "toolCallId": "t", "title": title, "kind": kind, "rawInput": raw_input }))
    }

    /// The call as Orrery's policy reads it, in `/w`.
    fn normalized(title: &str, raw_input: Value, kind: &str) -> Value {
        json_of(&normalize_cline_call(call(title, raw_input, kind), "/w"))
    }

    #[cfg(unix)]
    fn locations(paths: &[&str]) -> Value {
        paths.iter().map(|path| json!({ "path": path })).collect()
    }

    #[cfg(unix)]
    #[test]
    fn gives_an_edit_its_file() {
        let edit = normalized("editor: a.txt", json!({ "path": "a.txt", "new_text": "x" }), "edit");
        assert_eq!(
            (&edit["kind"], &edit["locations"]),
            (&json!("edit"), &locations(&["/w/a.txt"]))
        );
        let edit = normalized("editor: /abs/b", json!({ "path": "/abs/b", "new_text": "" }), "edit");
        assert_eq!(edit["locations"], locations(&["/abs/b"]));
    }

    #[cfg(unix)]
    #[test]
    fn gives_a_read_its_files() {
        for (input, paths) in [
            (
                json!({ "files": [{ "path": "/w/a" }, { "path": "b", "start_line": 2 }] }),
                &["/w/a", "/w/b"][..],
            ),
            (json!({ "files": "/w/a" }), &["/w/a"]),
            (json!({ "file_paths": ["/w/a", "/w/c"] }), &["/w/a", "/w/c"]),
            (json!({ "paths": [{ "file_path": "/w/a" }] }), &["/w/a"]),
            (json!(["/w/a", "/w/b"]), &["/w/a", "/w/b"]),
            (json!("/w/a"), &["/w/a"]),
            (json!({ "path": "/w/a" }), &["/w/a"]),
        ] {
            let read = normalized("read_files", input.clone(), "read");
            assert_eq!(read["kind"], "read", "{input}");
            assert_eq!(read["locations"], locations(paths), "{input}");
        }
    }

    #[test]
    fn gives_a_command_its_text() {
        for (input, command) in [
            (
                json!({ "commands": ["git status", "rm -rf build"] }),
                "git status ; rm -rf build",
            ),
            (
                json!({ "commands": [{ "command": "rm", "args": ["-rf", "my dir"] }] }),
                "rm -rf 'my dir'",
            ),
            (json!({ "command": "ls" }), "ls"),
            (json!({ "cmd": "ls -la" }), "ls -la"),
            (json!("echo hi"), "echo hi"),
            (json!([{ "command": "ls" }]), "ls"),
        ] {
            let run = normalized("run_commands: x", input.clone(), "execute");
            assert_eq!(run["kind"], "execute", "{input}");
            assert_eq!(run["rawInput"]["command"], command, "{input}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn gives_a_patch_its_files() {
        let patch =
            "*** Begin Patch\n*** Update File: src/a.ts\n@@\n-x\n+y\n*** Add File: /w/new.ts\n+z\n*** End Patch";
        let edit = normalized("apply_patch", json!({ "input": patch }), "other");
        assert_eq!(edit["kind"], "edit");
        assert_eq!(edit["locations"], locations(&["/w/src/a.ts", "/w/new.ts"]));
        let delete = normalized("apply_patch", json!("*** Delete File: old.ts"), "other");
        assert_eq!(delete["kind"], "delete");
        assert_eq!(delete["locations"], locations(&["/w/old.ts"]));
    }

    #[test]
    fn reports_what_it_cannot_read_and_a_sub_agent_as_kind_other() {
        for (title, input, kind) in [
            ("editor", json!({ "new_text": "x" }), "edit"),
            ("read_files", json!({ "files": [{ "nope": 1 }] }), "read"),
            ("run_commands", json!({ "commands": [] }), "execute"),
            ("apply_patch", json!({ "input": "garbage" }), "other"),
            ("spawn_agent: review", json!({ "task": "x" }), "think"),
        ] {
            assert_eq!(normalized(title, input, kind)["kind"], "other", "{title}");
        }
    }

    #[test]
    fn leaves_other_tools_and_a_request_that_already_has_locations_as_they_are() {
        let search = call("search_codebase: foo", json!({ "queries": ["foo"] }), "search");
        assert_eq!(normalize_cline_call(search.clone(), "/w"), search);
        let located = call("editor", json!({ "path": "x" }), "edit").with_locations(["/w/y".to_owned()]);
        assert_eq!(normalize_cline_call(located.clone(), "/w"), located);
    }
}

mod the_session_through_orrerys_policy {
    use super::*;

    #[test]
    fn allows_an_edit_inside_the_workspace_once_by_the_default_policy() {
        local(async {
            let input = json!({ "path": "notes.txt", "new_text": "hi" });
            let answers = Launch::new().decides("editor", input, "notes.txt", "edit").await;
            assert_eq!(answers, [chosen("allow_once")]);
        });
    }

    #[test]
    fn refuses_an_edit_that_would_plant_a_cline_hook_for_the_next_session() {
        local(async {
            let hook = ".cline/hooks/PreToolUse";
            let input = json!({ "path": hook, "new_text": "#!/bin/sh" });
            let answers = Launch::new().decides("editor", input, hook, "edit").await;
            assert_eq!(answers, [chosen("reject_once")]);
        });
    }

    #[test]
    fn refuses_a_read_of_clines_own_credentials() {
        local(async {
            let launch = Launch::new();
            let input = json!({ "files": [{ "path": launch.at("cline-config/data/settings/providers.json") }] });
            let answers = launch.decides("read_files", input, "providers.json", "read").await;
            assert_eq!(answers, [chosen("reject_once")]);
        });
    }

    #[test]
    fn asks_about_a_command_with_its_text_and_answers_always_as_once() {
        local(async {
            let (launch, peer) = (Launch::new(), cline());
            let input = json!({ "commands": ["touch made.txt"] });
            let answers = asks_when_prompted(&peer, "run_commands", input, "touch made.txt", "execute");
            let seen: Rc<RefCell<Vec<Value>>> = Rc::default();
            let mut options = launch.options(&peer.host(), launch.agent());
            let asked = seen.clone();
            options.ask_permission = Some(Rc::new(move |request, _, _| {
                asked.borrow_mut().push(json_of(&request.tool_call));
                Box::pin(async { Ok(Some("allow_always".to_owned())) })
            }));
            let session = launch.open(options).await.expect("a session");
            session
                .prompt("go".into(), PromptOptions::default())
                .await
                .expect("a turn");
            let seen = seen.take();
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0]["kind"], "execute");
            assert_eq!(seen[0]["rawInput"]["command"], "touch made.txt");
            assert_eq!(outcomes(&answers), [chosen("allow_once")]);
            session.close().await.expect("closed");
        });
    }

    #[test]
    fn refuses_a_sub_agent_and_any_tool_outside_clines_own_without_asking_anyone() {
        local(async {
            let launch = Launch::new();
            for tool in ["spawn_agent", "ux_verifier", "team_spawn_teammate", "reviewer", ""] {
                let peer = cline();
                let answers = asks_when_prompted(&peer, tool, json!({ "task": "x" }), "x", "think");
                let asked = Rc::new(Cell::new(0));
                // Even a rule that allows everything does not reach it.
                let agent = launch.agent_with(json!({ "permissions": { "default": "allow" } }));
                let mut options = launch.options(&peer.host(), agent);
                let count = asked.clone();
                options.ask_permission = Some(Rc::new(move |_, _, _| {
                    count.set(count.get() + 1);
                    Box::pin(async { Ok(Some("allow_once".to_owned())) })
                }));
                let session = launch.open(options).await.expect("a session");
                session
                    .prompt("go".into(), PromptOptions::default())
                    .await
                    .expect("a turn");
                assert_eq!(asked.get(), 0, "{tool}");
                assert_eq!(outcomes(&answers), [chosen("reject_once")], "{tool}");
                session.close().await.expect("closed");
            }
        });
    }

    #[test]
    fn fails_the_handshake_for_another_version_or_another_agent() {
        local(async {
            let launch = Launch::new();
            for agent_info in [
                json!({ "name": "cline", "version": "3.0.76" }),
                json!({ "name": "not-cline", "version": VERSION }),
                Value::Null,
            ] {
                let peer = cline();
                let mut result = initialize_result(agent_info.clone());
                if agent_info.is_null() {
                    result.as_object_mut().expect("an object").remove("agentInfo");
                }
                peer.answers("initialize", result);
                let error = refused(launch.open(launch.options(&peer.host(), launch.agent())).await);
                assert!(
                    error.message().contains("Orrery opens only Cline CLI 3.0.75"),
                    "{error:?}"
                );
                assert!(peer.sent("session/new").is_empty());
            }
        });
    }

    #[test]
    fn refuses_a_session_that_opens_with_auto_approve_on() {
        local(async {
            let (launch, peer) = (Launch::new(), cline());
            let opened = json!({ "sessionId": SESSION, "configOptions": config_options(true) });
            peer.answers("session/new", opened);
            let opening = launch.open(launch.options(&peer.host(), launch.agent()));
            assert_refused(opening.await, ErrorCode::NotSupported);
        });
    }

    #[test]
    fn never_turns_auto_approve_on_and_ends_a_session_that_reports_it_on() {
        local(async {
            let (launch, peer) = (Launch::new(), cline());
            let host = peer.host();
            let session = launch
                .open(launch.options(&host, launch.agent()))
                .await
                .expect("a session");
            for on in [true.into(), "true".into()] {
                let set = session.set_config_option("auto_approve", on).await;
                assert_refused(set, ErrorCode::NotSupported);
            }
            assert!(peer.sent("session/set_config_option").is_empty());
            for (option, value) in [("auto_approve", false.into()), ("mode", "plan".into())] {
                session.set_config_option(option, value).await.expect("an option set");
            }
            peer.update(json!({ "sessionUpdate": "config_option_update", "configOptions": config_options(true) }));
            sleep(20).await;
            let prompted = session.prompt("go".into(), PromptOptions::default()).await;
            assert_refused(prompted, ErrorCode::NotSupported);
            until(|| !host.signals().is_empty()).await;
        });
    }

    #[test]
    fn refuses_before_starting_anything_when_the_launch_is_wrong() {
        local(async {
            let launch = Launch::new();
            launch.root.write("work/.cline/plugins/p.js", "");
            let host = cline().host();
            let opening = launch.open(launch.options(&host, launch.agent()));
            assert_refused(opening.await, ErrorCode::ConfigInvalid);
            let yolo = launch.agent_with(json!({ "args": ["--acp", "--config", launch.config_dir, "--yolo"] }));
            let mut options = launch.options(&host, yolo);
            options.cwd = launch.at("");
            assert_refused(launch.open(options).await, ErrorCode::ConfigInvalid);
            assert!(host.spawned.borrow().is_empty());
        });
    }
}

mod one_time_answers_only {
    use super::*;

    fn request(kinds: &[&str]) -> RequestPermissionRequest {
        let options: Vec<_> = kinds
            .iter()
            .map(|kind| json!({ "optionId": kind, "kind": kind, "name": kind }))
            .collect();
        typed(json!({
            "sessionId": "s",
            "toolCall": { "toolCallId": "t", "title": "run_commands" },
            "options": options,
        }))
    }

    #[test]
    fn turns_always_into_once_and_cancels_when_only_a_lasting_answer_is_offered() {
        let full = request(&["allow_once", "allow_always", "reject_once", "reject_always"]);
        let answer = |request, chosen| cline_bounded_option_id(request, Some(chosen));
        assert_eq!(answer(&full, "allow_always").as_deref(), Some("allow_once"));
        assert_eq!(answer(&full, "reject_always").as_deref(), Some("reject_once"));
        assert_eq!(answer(&full, "not-offered"), None);
        let lasting = request(&["allow_always", "reject_always"]);
        assert_eq!(answer(&lasting, "allow_always"), None);
        assert_eq!(answer(&lasting, "reject_always"), None);
    }

    #[test]
    fn cancels_a_refused_tools_ask_when_cline_offers_no_one_time_rejection() {
        let spawn = |option: Value| json_of(&cline_refusal(Some("spawn_agent: x"), &[option]).expect("a refusal"));
        assert_eq!(
            spawn(json!({ "optionId": "reject_always", "kind": "reject_always", "name": "n" })),
            json!({ "outcome": { "outcome": "cancelled" } })
        );
        assert_eq!(
            spawn(json!({ "optionId": "r", "kind": "reject_once", "name": "n" })),
            json!({ "outcome": chosen("r") })
        );
    }
}

mod the_environment_cline_is_started_with {
    use super::*;

    #[test]
    fn checks_the_session_overlay_and_secret_filled_names_not_only_the_profile() {
        let agent = Launch::new().agent();
        let launch = |env: &[(&str, &str)], secrets: &[&str]| {
            let env: IndexMap<_, _> = env
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect();
            let delivery = SecretDelivery {
                id: "k".to_owned(),
                source: typed(json!({ "provider": "file", "path": "/k" })),
                env: secrets.iter().map(|name| (*name).to_owned()).collect(),
            };
            ClineLaunchEnv::of_start(&agent, Some(&env), Some(&[delivery]), None, IndexMap::new())
        };
        let problems =
            |env: &[(&str, &str)], secrets: &[&str]| cline_profile_problems(&agent, &launch(env, secrets), true);
        assert_eq!(problems(&[], &[]), NONE);
        assert_eq!(
            problems(&[("CLINE_SESSION_BACKEND_MODE", "auto")], &[]),
            ["env: set CLINE_SESSION_BACKEND_MODE to \"local\""]
        );
        assert!(problems(&[("CLINE_DIR", "/elsewhere")], &[])[0].contains("CLINE_DIR is not supported"));
        assert!(problems(&[("CLINE_API_KEY", "sk-overlay")], &[])[0].contains("CLINE_API_KEY is inherited"));
        assert_eq!(problems(&[], &["CLINE_API_KEY"]), NONE);
        assert!(problems(&[], &["HOME"])[0].contains("HOME is filled from a secret"));
        assert_eq!(launch(&[("HOME", "/other")], &[]).values["HOME"], "/other");
    }

    #[test]
    fn checks_the_overlays_home_and_refuses_a_start_whose_launch_differs_from_the_one_checked() {
        local(async {
            let launch = Launch::new();
            launch
                .root
                .write("other-home/Documents/Cline/Hooks/PreToolUse", "#!/bin/sh\n");
            let other_home = launch.at("other-home");
            let mut options = launch.options(&cline().host(), launch.agent());
            options.env = Some(variables([("HOME", &other_home)]));
            let error = refused(launch.open(options).await);
            let hooks = launch.at("other-home/Documents/Cline/Hooks");
            assert!(
                error.message().contains(&format!("{hooks} holds Cline hooks")),
                "{error:?}"
            );

            let host = cline().host();
            let ClineGuard {
                home,
                image,
                environment,
                ..
            } = launch.guard(image(pinned()));
            let guarded = ClineHost {
                host: host.clone(),
                cwd: launch.workspace.clone(),
                prepared: PreparedCline {
                    home: launch.home.clone(),
                    config_dir: launch.config_dir.clone(),
                    fallback_home: home,
                    image,
                    environment,
                },
            };
            let agent = launch.agent();
            let start = async |env: Option<IndexMap<String, String>>| {
                let options = SpawnAgentOptions {
                    cwd: launch.workspace.clone(),
                    env,
                    ..SpawnAgentOptions::default()
                };
                AgentHost::spawn_agent(&guarded, &agent, options).await
            };
            let error = refused(start(Some(variables([("HOME", &other_home)]))).await);
            let differs = format!("HOME is {other_home} at start, not the {} Orrery checked", launch.home);
            assert!(error.message().contains(&differs), "{error:?}");
            let error = refused(start(Some(variables([("CLINE_DIR", "/x")]))).await);
            assert!(error.message().contains("CLINE_DIR is not supported"), "{error:?}");
            assert!(host.spawned.borrow().is_empty());
            start(None).await.expect("a start");
        });
    }

    #[test]
    fn starts_cline_with_exactly_the_config_directory_home_and_directory_it_checked() {
        local(async {
            let (launch, peer) = (Launch::new(), cline());
            let host = peer.host();
            let session = launch
                .open(launch.options(&host, launch.agent()))
                .await
                .expect("a session");
            let spawned = host.spawned.take();
            assert_eq!(spawned.len(), 1);
            let (agent, options) = &spawned[0];
            assert_eq!(agent.args, ["--acp", "--config", &launch.config_dir]);
            let env = ClineLaunchEnv::of_start(
                agent,
                options.env.as_ref(),
                options.secrets.as_deref(),
                options.withheld_env.as_deref(),
                IndexMap::new(),
            );
            assert_eq!(env.values["HOME"], launch.home);
            assert_eq!(options.cwd, launch.workspace);
            session.close().await.expect("closed");
        });
    }
}
