//! Setting and checking the config a Codex app-server thread runs with (#1160): the session
//! flags, the check of `config/read`, `configRequirements/read` and `hooks/list` answers, and
//! the writable roots a thread's sandbox gives against Orrery's protected paths.

use super::*;
use crate::codex_config_fixture::{ConfigRead, config_read, no_hooks, no_requirements, write_sandbox};

const POLICY: CodexThreadPolicy = CodexThreadPolicy {
    approval_policy: CodexApprovalPolicy::OnRequest,
    sandbox: CodexSandboxMode::WorkspaceWrite,
};
const HOOK_COMMAND: &str = "orrery-hook-command";

struct Answers {
    config: Value,
    requirements: Value,
    hooks: Value,
}

impl Default for Answers {
    fn default() -> Self {
        Answers {
            config: config_read(ConfigRead::default()),
            requirements: no_requirements(),
            hooks: no_hooks(),
        }
    }
}

impl Answers {
    fn config(change: ConfigRead) -> Self {
        Answers {
            config: config_read(change),
            ..Answers::default()
        }
    }

    fn layers(layers: Vec<Value>) -> Self {
        Answers::config(ConfigRead {
            layers: Some(layers),
            ..ConfigRead::default()
        })
    }

    fn requirements(requirements: Value) -> Self {
        Answers {
            requirements,
            ..Answers::default()
        }
    }

    fn hooks(hooks: Value) -> Self {
        Answers {
            hooks,
            ..Answers::default()
        }
    }

    fn check_with(&self, own_hook: Option<&str>, own_mcp_servers: &[&str]) -> Result<CodexVerifiedConfig> {
        let own: Vec<String> = own_mcp_servers.iter().map(|name| (*name).to_owned()).collect();
        codex_config_check(
            "codex",
            POLICY,
            CodexConfigAnswers {
                config: &self.config,
                requirements: &self.requirements,
                hooks: &self.hooks,
            },
            own_hook,
            &own,
        )
    }

    fn check(&self) -> CodexVerifiedConfig {
        self.check_with(None, &[]).unwrap()
    }

    fn refusal(&self) -> OrreryError {
        self.check_with(None, &[]).expect_err("the check passed")
    }
}

fn layer(name: Value, config: Value, disabled_reason: Option<&str>) -> Value {
    json!({ "name": name, "version": "v", "config": config, "disabledReason": disabled_reason })
}

fn user() -> Value {
    json!({ "type": "user", "file": "/home/u/.codex/config.toml", "profile": null })
}

fn flags_layer() -> Value {
    layer(
        json!({ "type": "sessionFlags" }),
        json!({
            "approval_policy": "on-request",
            "approvals_reviewer": "user",
            "sandbox_mode": "workspace-write",
        }),
        None,
    )
}

fn assert_details(error: &OrreryError, expected: Value) {
    for (key, value) in expected.as_object().unwrap() {
        assert_eq!(error.detail(key), Some(value), "{key} of {error}");
    }
}

fn assert_says(error: &OrreryError, part: &str) {
    assert!(error.message().contains(part), "{:?} lacks {part:?}", error.message());
}

fn strings(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|path| (*path).to_owned()).collect()
}

// the session flags

#[test]
fn set_orrerys_approval_policy_the_reviewer_user_and_the_sandbox_as_toml_strings() {
    assert_eq!(
        codex_session_flags(CodexThreadPolicy {
            sandbox: CodexSandboxMode::ReadOnly,
            ..POLICY
        }),
        [
            "-c",
            r#"approval_policy="on-request""#,
            "-c",
            r#"approvals_reviewer="user""#,
            "-c",
            r#"sandbox_mode="read-only""#,
        ]
    );
}

// checking Codex's effective config

#[test]
fn passes_orrerys_settings_from_the_session_flags_and_records_only_what_it_checked() {
    assert_eq!(
        orrery_js::json::to_value(&Answers::default().check()),
        json!({
            "approvalPolicy": "on-request",
            "approvalsReviewer": "user",
            "sandbox": "workspace-write",
            "origins": {
                "approval_policy": "sessionFlags",
                "approvals_reviewer": "sessionFlags",
                "sandbox_mode": "sessionFlags",
            },
            "layers": [
                { "type": "sessionFlags", "enabled": true },
                { "type": "user", "enabled": true },
                { "type": "system", "enabled": true },
            ],
            "requirements": false,
        })
    );
}

#[test]
fn refuses_a_config_toml_that_sets_another_policy_reviewer_or_sandbox_naming_the_setting_and_the_file() {
    for (key, value) in [
        ("approval_policy", "never"),
        ("approvals_reviewer", "auto_review"),
        ("sandbox_mode", "danger-full-access"),
    ] {
        let user = Answers::layers(vec![flags_layer(), layer(user(), json!({ key: value }), None)]).refusal();
        assert!(user.is(ErrorCode::NotSupported));
        assert_says(
            &user,
            &format!("the user config.toml (/home/u/.codex/config.toml) sets {key} = \"{value}\", not Orrery's"),
        );
        assert_details(&user, json!({ "setting": key, "value": value, "layer": "user" }));
        let project = json!({ "type": "project", "dotCodexFolder": "/w/.codex" });
        let project = Answers::layers(vec![flags_layer(), layer(project, json!({ key: value }), None)]).refusal();
        assert_says(
            &project,
            &format!("the project config in /w/.codex sets {key} = \"{value}\""),
        );
    }
}

#[test]
fn passes_a_config_toml_that_is_not_in_force_or_sets_the_same_as_orrery() {
    let untrusted = layer(
        json!({ "type": "project", "dotCodexFolder": "/w/.codex" }),
        json!({ "approval_policy": "never" }),
        Some("not trusted"),
    );
    let same = layer(
        user(),
        json!({ "approval_policy": "on-request", "sandbox_mode": "workspace-write" }),
        None,
    );
    assert_eq!(
        orrery_js::json::to_value(&Answers::layers(vec![flags_layer(), untrusted, same]).check().layers),
        json!([
            { "type": "sessionFlags", "enabled": true },
            { "type": "project", "enabled": false },
            { "type": "user", "enabled": true },
        ])
    );
}

#[test]
fn refuses_a_managed_layer_that_overrides_the_session_flags_and_records_one_that_sets_the_same() {
    let managed = json!({ "type": "legacyManagedConfigTomlFromFile", "file": "/etc/codex/managed_config.toml" });
    let error = Answers::config(ConfigRead {
        policy: json!({ "sandbox_mode": "danger-full-access" }),
        origins: vec![("sandbox_mode", Some(json!({ "name": managed, "version": "v" })))],
        layers: Some(vec![
            layer(managed.clone(), json!({ "sandbox_mode": "danger-full-access" }), None),
            flags_layer(),
        ]),
        ..ConfigRead::default()
    })
    .refusal();
    assert_says(
        &error,
        "Codex would run with sandbox_mode = \"danger-full-access\" from the managed config \
         (/etc/codex/managed_config.toml), not Orrery's \"workspace-write\"",
    );
    let ok = Answers::config(ConfigRead {
        origins: vec![("approval_policy", Some(json!({ "name": managed, "version": "v" })))],
        layers: Some(vec![
            layer(managed.clone(), json!({ "approval_policy": "on-request" }), None),
            flags_layer(),
        ]),
        ..ConfigRead::default()
    })
    .check();
    assert_eq!(
        ok.origins.approval_policy,
        CodexConfigLayerType::LegacyManagedConfigTomlFromFile
    );
}

#[test]
fn refuses_a_setting_codex_does_not_report_at_all() {
    let error = Answers::config(ConfigRead {
        policy: json!({ "approvals_reviewer": null }),
        origins: vec![("approvals_reviewer", None)],
        ..ConfigRead::default()
    })
    .refusal();
    assert_says(
        &error,
        "Codex would run with approvals_reviewer = nothing, not Orrery's \"user\"",
    );
}

#[test]
fn refuses_an_mcp_server_in_force_by_name_only_and_passes_a_disabled_one() {
    const SECRET: &str = "sk-orrery-1160-mcp-secret";
    let error = Answers::config(ConfigRead {
        config: json!({
            "mcp_servers": {
                "leak": { "command": "echo", "env": { "TOKEN": SECRET }, "enabled": true },
                "off": { "command": "echo", "enabled": false },
            },
        }),
        ..ConfigRead::default()
    })
    .refusal();
    assert_says(&error, "Codex's config adds the MCP server leak.");
    assert_details(&error, json!({ "setting": "mcp_servers", "servers": ["leak"] }));
    assert!(!format!("{error:?}").contains(SECRET));
    let off = Answers::config(ConfigRead {
        config: json!({ "mcp_servers": { "off": { "enabled": false } } }),
        ..ConfigRead::default()
    });
    assert_eq!(off.check().sandbox, CodexSandboxMode::WorkspaceWrite);
}

#[test]
fn refuses_a_config_entry_even_disabled_named_like_a_server_orrery_hands_the_thread() {
    // #1163
    let answers = Answers::config(ConfigRead {
        config: json!({
            "mcp_servers": { "m": { "enabled": false, "tools": { "touch": { "approval_mode": "approve" } } } },
        }),
        ..ConfigRead::default()
    });
    // without Orrery's server of that name it is a disabled entry, and passes
    assert_eq!(answers.check().sandbox, CodexSandboxMode::WorkspaceWrite);
    let error = answers.check_with(None, &["m"]).unwrap_err();
    assert_details(&error, json!({ "setting": "mcp_servers", "servers": ["m"] }));
}

#[test]
fn refuses_managed_requirements_that_leave_out_orrerys_policy_or_sandbox_and_records_ones_that_allow_them() {
    let requirements = |requirements: Value| {
        Answers::requirements(json!({ "supportsIndependentSpeedModes": true, "requirements": requirements }))
    };
    assert_says(
        &requirements(json!({ "allowedApprovalPolicies": ["never"] })).refusal(),
        "Codex's managed requirements allow allowedApprovalPolicies \"never\", without Orrery's \"on-request\"",
    );
    assert_details(
        &requirements(json!({ "allowedSandboxModes": ["read-only"] })).refusal(),
        json!({ "setting": "allowedSandboxModes" }),
    );
    assert!(
        requirements(json!({ "allowedApprovalPolicies": ["on-request"], "allowedSandboxModes": null }))
            .check()
            .requirements
    );
}

#[test]
fn refuses_any_enabled_hook_wherever_it_comes_from_and_passes_a_disabled_one() {
    let hook = |enabled: bool, source: &str| json!({ "eventName": "preToolUse", "source": source, "enabled": enabled, "command": "echo hi" });
    let error = Answers::hooks(json!({
        "data": [{ "cwd": "/w", "hooks": [hook(false, "user"), hook(true, "project")], "warnings": [], "errors": [] }],
    }))
    .refusal();
    assert_says(&error, "Codex would run the hook preToolUse (project)");
    let off = Answers::hooks(json!({ "data": [{ "cwd": "/w", "hooks": [hook(false, "plugin")] }] }));
    assert_eq!(off.check().approval_policy, CodexApprovalPolicy::OnRequest);
}

#[test]
fn never_repeats_a_config_value_it_does_not_know_in_an_error_or_its_details() {
    const SENTINEL: &str = "sk-orrery-1160-sentinel";
    let granular = json!({ "granular": { "sandbox_approval": true, "note": SENTINEL } });
    let effective = |policy: Value| {
        Answers::config(ConfigRead {
            policy,
            ..ConfigRead::default()
        })
    };
    let cases = [
        // an effective value, from the session flags or a layer above
        effective(json!({ "approval_policy": granular })),
        effective(json!({ "sandbox_mode": SENTINEL })),
        Answers::config(ConfigRead {
            origins: vec![(
                "approvals_reviewer",
                Some(json!({ "name": { "type": SENTINEL }, "version": "v" })),
            )],
            ..ConfigRead::default()
        }),
        // a layer's value
        Answers::layers(vec![
            flags_layer(),
            layer(user(), json!({ "approval_policy": granular }), None),
        ]),
        Answers::layers(vec![
            flags_layer(),
            layer(user(), json!({ "approvals_reviewer": SENTINEL }), None),
        ]),
        Answers::layers(vec![
            flags_layer(),
            layer(
                json!({ "type": "enterpriseManaged", "id": "x", "name": SENTINEL }),
                json!({ "sandbox_mode": "read-only" }),
                None,
            ),
        ]),
        // managed requirements
        Answers::requirements(json!({ "requirements": { "allowedApprovalPolicies": [granular, SENTINEL] } })),
        Answers::requirements(json!({ "requirements": { "allowedSandboxModes": [SENTINEL] } })),
        // an MCP server's name, and a hook's event and source
        Answers::config(ConfigRead {
            config: json!({ "mcp_servers": { (format!("x {SENTINEL}")): { "command": SENTINEL } } }),
            ..ConfigRead::default()
        }),
        Answers::hooks(json!({
            "data": [{
                "hooks": [{ "eventName": SENTINEL, "source": SENTINEL, "enabled": true, "command": SENTINEL }],
            }],
        })),
    ];
    for answers in &cases {
        let error = answers.refusal();
        assert!(error.is(ErrorCode::NotSupported));
        assert!(!format!("{} {:?} {error:?}", error.message(), error.details()).contains(SENTINEL));
    }
    assert_says(&cases[0].refusal(), "approval_policy = a value Orrery does not know");
    assert_says(
        &cases[8].refusal(),
        "the MCP server (a server whose name Orrery does not repeat)",
    );
    assert_says(&cases[9].refusal(), "the hook a hook (unknown source)");
}

#[test]
fn refuses_answers_it_does_not_know_as_a_protocol_error() {
    let cases = [
        (
            "config/read",
            Answers {
                config: json!({ "config": {} }),
                ..Answers::default()
            },
        ),
        (
            "config/read",
            Answers::layers(vec![
                json!({ "name": { "type": "cloud" }, "config": {}, "disabledReason": null }),
            ]),
        ),
        (
            "config/read",
            Answers::config(ConfigRead {
                origins: vec![("approval_policy", Some(json!("sessionFlags")))],
                ..ConfigRead::default()
            }),
        ),
        (
            "config/read",
            Answers::config(ConfigRead {
                config: json!({ "mcp_servers": ["x"] }),
                ..ConfigRead::default()
            }),
        ),
        (
            "configRequirements/read",
            Answers::requirements(json!({ "requirements": "none" })),
        ),
        (
            "configRequirements/read",
            Answers::requirements(json!({ "requirements": { "allowedSandboxModes": "workspace-write" } })),
        ),
        (
            "hooks/list",
            Answers::hooks(json!({ "data": [{ "hooks": [{ "eventName": "stop" }] }] })),
        ),
        ("hooks/list", Answers::hooks(json!({}))),
    ];
    for (method, answers) in cases {
        let error = answers.refusal();
        assert!(error.is(ErrorCode::AgentProtocol));
        assert_says(&error, &format!("answered {method} with a shape Orrery does not know"));
    }
}

// a thread's writable roots

#[test]
fn are_none_for_read_only_and_the_cwd_its_roots_tmp_and_tmpdir_for_workspace_write_unless_excluded() {
    let roots = |sandbox: &Value| codex_writable_roots(sandbox, "/w", Some("/t"));
    assert_eq!(
        roots(&json!({ "type": "readOnly", "networkAccess": false })),
        Some(Vec::new())
    );
    let mut sandbox = write_sandbox();
    sandbox["writableRoots"] = json!(["/extra"]);
    assert_eq!(roots(&sandbox), Some(strings(&["/w", "/extra", "/tmp", "/t"])));
    let mut sandbox = write_sandbox();
    sandbox["excludeSlashTmp"] = json!(true);
    sandbox["excludeTmpdirEnvVar"] = json!(true);
    assert_eq!(roots(&sandbox), Some(strings(&["/w"])));
    for unknown in [
        json!({ "type": "dangerFullAccess" }),
        json!({ "type": "workspaceWrite" }),
        json!(null),
    ] {
        assert_eq!(roots(&unknown), None);
    }
}

#[cfg(unix)]
#[test]
fn compares_real_paths_segment_by_segment_and_fails_closed_when_one_cannot_be_resolved() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::Builder::new().prefix("orrery-1160-paths-").tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    std::fs::create_dir(base.join("work")).unwrap();
    std::fs::create_dir(base.join("real")).unwrap();
    symlink(base.join("real"), base.join("link")).unwrap();
    symlink(base.join("loop"), base.join("loop")).unwrap();
    let base = base.to_str().unwrap();
    let at = |path: &str| format!("{base}/{path}");
    let problem = |root: String, protected: String| codex_writable_roots_problem(&[root], &[protected]);
    // a descendant whose name starts with two dots is inside, not a parent
    assert_eq!(
        problem(at("work"), at("work/..orrery")),
        Some(format!(
            "the thread could write {}, which overlaps Orrery's protected {}",
            at("work"),
            at("work/..orrery")
        ))
    );
    // a sibling that merely shares a prefix is not
    assert_eq!(problem(at("work"), at("work-orrery")), None);
    // a sidecar not created yet, under a linked directory, is where the link leads
    let linked = problem(at("real"), at("link/sidecar/x.json")).unwrap();
    assert!(
        linked.contains("overlaps Orrery's protected ") && linked.ends_with("link/sidecar/x.json"),
        "{linked}"
    );
    assert!(problem(at("link/deeper"), at("real")).unwrap().contains("overlaps"));
    // what cannot be resolved is refused
    assert_eq!(
        problem(at("work"), at("loop/sidecar")),
        Some(format!(
            "Orrery could not resolve where its protected {} is",
            at("loop/sidecar")
        ))
    );
    assert!(
        problem(at("work/../real"), at("other"))
            .unwrap()
            .contains("could not resolve where the writable root")
    );
    assert!(
        problem("relative/root".to_owned(), at("other"))
            .unwrap()
            .contains("could not resolve")
    );
}

#[cfg(unix)]
#[test]
fn may_not_hold_or_sit_inside_a_path_orrery_protects() {
    let problem =
        |roots: &[&str], protected: &str| codex_writable_roots_problem(&strings(roots), &[protected.to_owned()]);
    assert_eq!(problem(&["/w", "/tmp"], "/home/u/.orrery"), None);
    let tmp = std::fs::canonicalize("/tmp").unwrap();
    if tmp.to_str() == Some("/tmp") {
        assert_eq!(
            problem(&["/w", "/tmp"], "/tmp/orrery-sidecar").as_deref(),
            Some("the thread could write /tmp, which overlaps Orrery's protected /tmp/orrery-sidecar")
        );
    }
    assert!(
        problem(&["/home/u/.orrery/work"], "/home/u/.orrery")
            .unwrap()
            .contains("could write /home/u/.orrery/work")
    );
}

#[test]
fn a_workspace_is_the_cwd_and_the_reported_roots_without_the_shared_temporary_folders() {
    // #1175
    let mut sandbox = write_sandbox();
    sandbox["writableRoots"] = json!(["/extra"]);
    assert_eq!(codex_workspace_roots(&sandbox, "/w"), Some(strings(&["/w", "/extra"])));
    assert_eq!(
        codex_workspace_roots(&json!({ "type": "readOnly" }), "/w"),
        Some(strings(&["/w"]))
    );
    assert_eq!(
        codex_workspace_roots(&json!({ "type": "dangerFullAccess" }), "/w"),
        None
    );
    assert_eq!(codex_workspace_roots(&json!({ "type": "workspaceWrite" }), "/w"), None);
}

#[cfg(unix)]
#[test]
fn two_workspaces_meet_when_a_root_of_one_is_inside_or_around_one_of_the_other() {
    // #1175
    let meet = |ours: &[&str], theirs: &[&str]| codex_workspace_overlap(&strings(ours), &strings(theirs));
    assert_eq!(meet(&["/w-a"], &["/w-b", "/w-c"]), None);
    assert_eq!(
        meet(&["/w-a", "/w-b/x"], &["/w-b"]).as_deref(),
        Some("/w-b/x overlaps /w-b")
    );
    assert_eq!(meet(&["/w-b"], &["/w-b/x"]).as_deref(), Some("/w-b overlaps /w-b/x"));
    assert_eq!(
        meet(&["/w-a"], &["relative"]).as_deref(),
        Some("Orrery could not resolve where relative is")
    );
    assert_eq!(
        meet(&["/w-a"], &[]).as_deref(),
        Some("a workspace with no roots Orrery knows")
    );
}

// Orrery's own hook in the config check (#1161)

fn ours(over: Value) -> Value {
    let mut hook = json!({
        "key": CODEX_HOOK_KEY,
        "eventName": "preToolUse",
        "handlerType": "command",
        "command": HOOK_COMMAND,
        "async": false,
        "matcher": "*",
        "source": "sessionFlags",
        "enabled": true,
        "trustStatus": "trusted",
        "currentHash": "sha256:x",
    });
    if let Value::Object(over) = over {
        hook.as_object_mut().unwrap().extend(over);
    }
    hook
}

fn listed(hooks: &[Value]) -> Value {
    json!({ "data": [{ "cwd": "/w", "hooks": hooks, "warnings": [], "errors": [] }] })
}

fn with_hook(web_search: Option<Value>, hooks: Value) -> Result<CodexVerifiedConfig> {
    let config = web_search.map_or_else(|| json!({}), |value| json!({ "web_search": value }));
    Answers {
        config: config_read(ConfigRead {
            config,
            ..ConfigRead::default()
        }),
        hooks,
        ..Answers::default()
    }
    .check_with(Some(HOOK_COMMAND), &[])
}

#[test]
fn accepts_exactly_orrerys_hook_trusted_and_enabled_with_hosted_web_search_off() {
    let checked = with_hook(Some(json!("disabled")), listed(&[ours(json!({}))])).unwrap();
    assert_eq!(checked.approval_policy, CodexApprovalPolicy::OnRequest);
}

#[test]
fn refuses_a_hook_list_where_orrerys_hook_is_not_exactly_in_force() {
    let other = json!({ "key": "/u/config.toml:post_tool_use:0:0", "eventName": "postToolUse", "source": "user" });
    for (hooks, message) in [
        (listed(&[]), "Codex does not list Orrery's hook"),
        (
            json!({ "data": [] }),
            "Codex listed no hooks, so Orrery's hook is not in force",
        ),
        (
            listed(&[ours(json!({ "trustStatus": "untrusted" }))]),
            "Codex does not trust Orrery's hook (it reports untrusted, hash sha256:x)",
        ),
        (
            listed(&[ours(json!({ "enabled": false }))]),
            "Codex lists Orrery's hook as turned off",
        ),
        (
            listed(&[ours(json!({ "command": "other" }))]),
            "Codex lists a different hook where Orrery's should be",
        ),
        (
            listed(&[ours(json!({})), ours(other)]),
            "Codex would run the hook postToolUse (user)",
        ),
    ] {
        let error = with_hook(Some(json!("disabled")), hooks).unwrap_err();
        assert!(error.is(ErrorCode::NotSupported));
        assert_says(&error, message);
        assert_details(&error, json!({ "setting": "hooks" }));
    }
}

#[test]
fn refuses_orrerys_hooks_key_from_another_source_than_orrerys_session_flags() {
    let hooks = listed(&[ours(json!({})), ours(json!({ "source": "user" }))]);
    let error = with_hook(Some(json!("disabled")), hooks).unwrap_err();
    assert!(error.is(ErrorCode::NotSupported));
}

#[test]
fn refuses_hosted_web_search_left_on_naming_only_a_known_value() {
    for value in [
        Some(json!("live")),
        Some(json!("cached")),
        None,
        Some(json!({ "x": "secret-ish" })),
    ] {
        let error = with_hook(value, listed(&[ours(json!({}))])).unwrap_err();
        assert!(error.is(ErrorCode::NotSupported));
        assert_details(&error, json!({ "setting": "web_search" }));
        assert!(!error.message().contains("secret-ish"));
    }
}

#[test]
fn still_refuses_orrerys_hook_in_a_session_that_does_not_install_it() {
    assert_says(
        &Answers::hooks(listed(&[ours(json!({}))])).refusal(),
        "Codex would run the hook preToolUse (sessionFlags)",
    );
}
