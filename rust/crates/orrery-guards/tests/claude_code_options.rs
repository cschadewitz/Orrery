//! From packages/agents/test/claude-code-options-1134.test.ts and claude-sdk-sandbox-1136.test.ts: an
//! agent's `claudeCode` config turned into Claude Code's options on both routes, and the sandbox's own
//! checks. Claude Code's network asks are tested with the permission bridge.

use std::cell::Cell;
use std::rc::Rc;

use orrery_base::{AbortController, JsonObject, OrreryError, json};
use orrery_contracts::acp::Implementation;
use orrery_contracts::agents::{ProtectedPaths, SessionMeta, SessionMetaContext};
use orrery_guards::claude_code_options::{
    ClaudeSdkSettingsWhere, claude_code_options, claude_code_session_meta, claude_sandbox_availability,
    claude_sandbox_write_paths_problem, claude_sdk_setting_options, with_claude_code_options,
};
use orrery_model::{AgentSpecClaudeCode, ClaudeSandboxRules};
use orrery_testkit::local;
use orrery_vectors::Answer;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Paths {
    read_only: Vec<String>,
    no_access: Vec<String>,
    agent_areas: Option<Vec<String>>,
}

impl From<Paths> for ProtectedPaths {
    fn from(paths: Paths) -> Self {
        Self {
            read_only: paths.read_only,
            no_access: paths.no_access,
            agent_areas: paths.agent_areas,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Where {
    remote: bool,
    host_asks: bool,
}

#[derive(Deserialize)]
struct Asked {
    config: Option<AgentSpecClaudeCode>,
    paths: Option<Paths>,
    #[serde(default, rename = "where")]
    at: Where,
}

fn failed(error: &OrreryError) -> Answer {
    let details = error.details().map(orrery_js::json::stringify);
    Answer::error(Some(error.code().as_str()), error.message(), details.as_deref())
}

fn config(value: Value) -> AgentSpecClaudeCode {
    orrery_js::json::from_value(value).expect("a claudeCode config")
}

#[test]
fn the_acp_routes_options_match_the_typescript() {
    orrery_vectors::load("guards/claude-code-options.acp").check_values(|case| {
        let Asked { config, paths, .. } = case.input();
        match claude_code_options(config.as_ref(), paths.map(Into::into).as_ref()) {
            Ok(Some(options)) => Answer::json(&options),
            Ok(None) => Answer::undefined(),
            Err(error) => failed(&error),
        }
    });
}

#[test]
fn the_sdk_routes_options_match_the_typescript() {
    orrery_vectors::load("guards/claude-code-options.sdk").check_values(|case| {
        let Asked { config, paths, at } = case.input();
        let at = ClaudeSdkSettingsWhere {
            remote: at.remote,
            host_asks: at.host_asks,
        };
        match claude_sdk_setting_options(config.as_ref(), paths.map(Into::into).as_ref(), at) {
            Ok(options) => {
                let mut said = json!({ "settingSources": options.setting_sources });
                if let Some(sandbox) = options.sandbox {
                    said["sandbox"] = sandbox;
                }
                Answer::json(&said)
            }
            Err(error) => failed(&error),
        }
    });
}

#[test]
fn options_are_added_beside_others_as_the_typescript_adds_them() {
    #[derive(Deserialize)]
    struct Given {
        meta: Option<JsonObject>,
        options: JsonObject,
    }
    orrery_vectors::load("guards/claude-code-options.meta").check_values(|case| {
        let Given { meta, options } = case.input();
        match with_claude_code_options(meta, options) {
            Ok(meta) => Answer::json(&meta),
            // The TypeScript throws a plain `Error` here, which has no code.
            Err(error) => Answer::error(None, error.message(), None),
        }
    });
}

fn at_initialize(name: Option<&str>) -> SessionMetaContext {
    SessionMetaContext {
        agent_info: name.map(|name| Implementation {
            name: name.to_owned(),
            title: None,
            version: "0.109.1".to_owned(),
            meta: None,
        }),
        ext: Rc::new(|_, _| Box::pin(async { Ok(Value::Null) })),
        agent_pid: Some(1),
        signal: AbortController::new().signal(),
    }
}

/// A session meta that answers `meta`, and how often it was asked.
fn inner(meta: Value) -> (SessionMeta, Rc<Cell<u32>>) {
    let calls = Rc::new(Cell::new(0));
    let counted = Rc::clone(&calls);
    let answer: SessionMeta = Rc::new(move |_| {
        counted.set(counted.get() + 1);
        let meta = meta.as_object().cloned();
        Box::pin(async move { Ok(meta) })
    });
    (answer, calls)
}

#[test]
fn a_config_that_asks_for_nothing_leaves_the_session_meta_as_it_is() {
    let (meta, _) = inner(json!({}));
    let same = claude_code_session_meta("a", None, None, Some(Rc::clone(&meta))).expect("no refusal");
    assert!(same.is_some_and(|same| Rc::ptr_eq(&same, &meta)));
    let none = claude_code_session_meta("a", Some(&config(json!({}))), None, None).expect("no refusal");
    assert!(none.is_none());
}

#[test]
fn the_claude_adapter_gets_the_options_after_the_inner_meta() {
    local(async {
        let (inner, calls) = inner(json!({ "claudeCode": { "options": { "settings": { "hooks": {} } } } }));
        let asked = config(json!({ "settingSources": [], "sandbox": "on" }));
        let meta = claude_code_session_meta("a", Some(&asked), None, Some(inner))
            .expect("no refusal")
            .expect("a session meta");
        let said = meta(at_initialize(Some("@agentclientprotocol/claude-agent-acp"))).await;
        assert_eq!(
            said.expect("no refusal").map(Value::Object),
            Some(json!({
                "claudeCode": {
                    "options": {
                        "settingSources": [],
                        "allowDangerouslySkipPermissions": false,
                        "settings": {
                            "hooks": {},
                            "sandbox": {
                                "enabled": true,
                                "failIfUnavailable": true,
                                "autoAllowBashIfSandboxed": false,
                                "allowUnsandboxedCommands": false,
                            },
                        },
                    },
                },
            }))
        );
        assert_eq!(calls.get(), 1);
    });
}

#[test]
fn an_agent_that_is_not_the_claude_adapter_or_does_not_say_is_refused() {
    local(async {
        let asked = config(json!({ "settingSources": [], "sandbox": "on" }));
        let meta = claude_code_session_meta("a", Some(&asked), None, None)
            .expect("no refusal")
            .expect("a session meta");
        let error = meta(at_initialize(Some("codex-acp"))).await.expect_err("a refusal");
        assert_eq!(error.code().as_str(), "NOT_SUPPORTED");
        assert!(error.message().contains("says it is codex-acp"), "{}", error.message());
        let error = meta(at_initialize(None)).await.expect_err("a refusal");
        assert_eq!(error.code().as_str(), "NOT_SUPPORTED");
        assert!(
            error.message().contains("did not say at initialize"),
            "{}",
            error.message()
        );
    });
}

fn write_paths(paths: &[&str]) -> ClaudeSandboxRules {
    ClaudeSandboxRules {
        write_paths: Some(paths.iter().map(|&path| path.to_owned()).collect()),
        ..Default::default()
    }
}

#[cfg(unix)]
#[test]
fn write_paths_that_are_lie_inside_or_hold_protected_paths_are_refused_links_followed() {
    let dir = tempfile::tempdir().expect("a directory");
    let dir = std::fs::canonicalize(dir.path()).expect("its real path");
    let at = |name: &str| dir.join(name).to_str().expect("a UTF-8 path").to_owned();
    std::fs::create_dir_all(at("cfg/.orrery/work")).expect("the store");
    std::fs::create_dir_all(at("cfg/auth")).expect("the credentials");
    std::fs::create_dir_all(at("ws")).expect("the workspace");
    let guards = ProtectedPaths {
        read_only: vec![at("cfg/orrery.config.yaml"), at("cfg/.orrery")],
        no_access: vec![at("cfg/auth")],
        agent_areas: Some(vec![at("cfg/.orrery/work")]),
    };
    let check = |path: &str, remote: bool| {
        claude_sandbox_write_paths_problem(Some(&write_paths(&[path])), Some(&guards), remote)
    };
    let refused = |path: &str| check(path, false).is_some_and(|problem| problem.contains("protected path"));

    assert_eq!(check(&at("elsewhere"), false), None);
    assert!(refused(&at("cfg/.orrery")));
    assert!(refused(&at("cfg/.orrery/work")), "no agent-area exception here");
    assert!(refused(&at("cfg/auth/sub")));
    assert!(refused(&at("cfg")), "it holds the store and the credentials");
    assert!(refused("/"));
    std::os::unix::fs::symlink(at("cfg/.orrery"), at("link")).expect("a link");
    assert!(refused(&at("link")));
    // On an SSH host the paths are on another machine: refused, whatever they are.
    assert!(check(&at("elsewhere"), true).is_some_and(|problem| problem.contains("SSH host")));
    let network = config(json!({ "settingSources": [], "sandbox": { "network": {} } }));
    assert!(
        claude_sdk_setting_options(
            Some(&network),
            Some(&guards),
            ClaudeSdkSettingsWhere {
                remote: true,
                host_asks: false
            }
        )
        .is_ok()
    );

    // The session's settings are refused with the reason, before anything starts.
    let refusal = |path: &str, remote: bool| {
        let asked = config(json!({ "settingSources": [], "sandbox": { "writePaths": [path] } }));
        claude_sdk_setting_options(
            Some(&asked),
            Some(&guards),
            ClaudeSdkSettingsWhere {
                remote,
                host_asks: false,
            },
        )
        .expect_err("a refusal")
        .message()
        .to_owned()
    };
    let said = refusal(&at("cfg/.orrery"), false);
    assert!(
        said.starts_with("claudeCode: sandbox writePaths ") && said.contains("protected path"),
        "{said}"
    );
    assert!(refusal("/tmp/x", true).contains("SSH host"));
}

#[cfg(unix)]
#[test]
fn on_linux_the_sandbox_needs_bwrap_and_socat_on_the_path_claude_code_runs_with() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("a directory");
    let bin = dir.path().to_str().expect("a UTF-8 path");
    let mode = |name: &str, mode: u32| {
        std::fs::set_permissions(dir.path().join(name), std::fs::Permissions::from_mode(mode)).expect("a new mode");
    };
    let missing = |path: Option<&str>| claude_sandbox_availability("linux", path).expect_err("no sandbox here");

    assert!(missing(Some(bin)).contains("needs bwrap and socat"));
    for name in ["bwrap", "socat"] {
        std::fs::write(dir.path().join(name), "#!/bin/sh\n").expect("a program");
        mode(name, 0o755);
    }
    // Not executable is not there.
    mode("socat", 0o644);
    assert!(missing(Some(bin)).contains("needs socat"));
    mode("socat", 0o755);
    assert_eq!(
        claude_sandbox_availability("linux", Some(&format!("/nowhere:{bin}"))),
        Ok(())
    );
    assert!(claude_sandbox_availability("linux", None).is_err());
}

#[test]
fn the_sandbox_is_refused_on_a_platform_orrery_does_not_run_it_on() {
    assert_eq!(
        claude_sandbox_availability("win32", Some("")),
        Err("Orrery does not run Claude Code's sandbox on win32".to_owned())
    );
}
