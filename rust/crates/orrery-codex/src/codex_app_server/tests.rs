//! From packages/cli/test/codex-app-server-driver-1154.test.ts: the launch, the refusals and the
//! login check. What the session factory does is tested with it.

#[cfg(unix)]
use orrery_contracts::agents::SecretRef;
use orrery_contracts::agents::{LocalHost, SshHost};

use super::*;

fn codex() -> AgentSpec {
    AgentSpec {
        command: "codex".to_owned(),
        driver: Some(AgentDriver::CodexAppServer),
        ..AgentSpec::new("codex".to_owned(), Default::default())
    }
}

#[test]
fn is_acp_unless_asked_for() {
    assert!(codex_app_server_requested(&codex()));
    for driver in [None, Some(AgentDriver::Acp), Some(AgentDriver::ClaudeAgentSdk)] {
        assert!(!codex_app_server_requested(&AgentSpec { driver, ..codex() }));
    }
}

#[test]
fn names_the_opt_in_while_the_flag_is_off() {
    let error = codex_app_server_not_enabled("codex");
    assert!(error.is(ErrorCode::NotSupported));
    assert!(
        error.message().starts_with(
            "agent codex has driver: codex-app-server, which is experimental and off. To turn it on, set \
             experimental: { codex-app-server: true } in orrery.config.yaml; or remove driver to run Codex through \
             its ACP adapter."
        ),
        "{error}"
    );
    assert_eq!(error.message(), error.message().trim_end());
    assert_eq!(
        error.details(),
        json!({ "agentId": "codex", "feature": "codex-app-server" }).as_object()
    );
}

#[test]
fn an_agent_that_does_not_ask_for_the_driver_is_refused_nowhere() {
    let acp = AgentSpec {
        driver: None,
        ..codex()
    };
    for at in [
        CodexAppServerBoundary::SessionFactory,
        CodexAppServerBoundary::NonLocalHost,
        CodexAppServerBoundary::Launch,
        CodexAppServerBoundary::RemoteDelegation,
    ] {
        assert!(codex_app_server_refused(&acp, at, None).is_none());
    }
}

#[test]
fn says_at_each_boundary_why_it_refuses() {
    let refused = |at, host: Option<&HostSpec>| codex_app_server_refused(&codex(), at, host).expect("a refusal");
    let pod: HostSpec = SshHost::new("pod".to_owned(), "pod.example".to_owned()).into();
    let error = refused(CodexAppServerBoundary::NonLocalHost, Some(&pod));
    assert_eq!(
        error.message(),
        "agent codex has driver: codex-app-server, but it runs on ssh host pod, and the driver runs only on Orrery's \
         own machine or an SSH host. Orrery refuses the session; remove driver, and set command back to the ACP \
         adapter (for example codex-acp) if it names the Codex CLI, to run Codex through its ACP adapter."
    );
    assert_eq!(
        error.details(),
        json!({ "agentId": "codex", "host": "pod" }).as_object()
    );
    let here: HostSpec = LocalHost::new("local".to_owned()).into();
    for (at, host, why) in [
        (
            CodexAppServerBoundary::SessionFactory,
            Some(&here),
            "but the route is not qualified yet (#1165).",
        ),
        (
            CodexAppServerBoundary::NonLocalHost,
            None,
            "but it runs on another host (unknown), and the driver runs only on Orrery's own machine or an SSH host.",
        ),
        (
            CodexAppServerBoundary::Launch,
            None,
            "but Orrery's ACP launch would start the Codex CLI as an ACP agent, and this driver is not ACP.",
        ),
        (
            CodexAppServerBoundary::RemoteDelegation,
            None,
            "but it is an orrery-daemon agent, and the driver applies to agents Orrery starts itself.",
        ),
    ] {
        let error = refused(at, host);
        assert!(error.is(ErrorCode::NotSupported));
        assert!(error.message().contains(why), "{error}");
    }
}

#[cfg(unix)]
mod launch {
    //! "the launch: the user's own Codex CLI".
    use std::os::unix::fs::PermissionsExt;

    use orrery_testkit::{TempWorkspace, local};

    use super::*;

    fn fake_codex(root: &TempWorkspace, dir: &str) -> String {
        let file = root.write(&format!("{dir}/codex"), "#!/bin/sh\nexit 0\n");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        text(root, &format!("{dir}/codex"))
    }

    fn text(root: &TempWorkspace, relative: &str) -> String {
        root.join(relative).to_str().expect("a UTF-8 path").to_owned()
    }

    async fn launch(agent: &AgentSpec, root: &TempWorkspace, path: &str) -> Result<CodexAppServerLaunch> {
        codex_app_server_launch(agent, &text(root, ""), Some(path), &[]).await
    }

    #[test]
    fn finds_codex_on_the_path_the_agent_sees_and_appends_app_server_after_the_agents_own_arguments() {
        local(async {
            let root = TempWorkspace::new();
            let command = fake_codex(&root, "bin");
            let agent = AgentSpec {
                args: vec!["-c".to_owned(), "model=gpt-5".to_owned()],
                ..codex()
            };
            let flags = ["-c".to_owned(), "approval_policy=\"on-request\"".to_owned()];
            let found = codex_app_server_launch(&agent, &text(&root, ""), Some(&text(&root, "bin")), &flags)
                .await
                .expect("a launch");
            assert_eq!(
                found,
                CodexAppServerLaunch {
                    command,
                    args: [
                        "-c",
                        "model=gpt-5",
                        "-c",
                        "approval_policy=\"on-request\"",
                        "app-server"
                    ]
                    .map(str::to_owned)
                    .to_vec(),
                    env: Env::default(),
                }
            );
        });
    }

    #[test]
    fn prefers_the_path_in_the_agents_own_environment_and_takes_a_configured_path_as_it_is() {
        local(async {
            let root = TempWorkspace::new();
            let mine = fake_codex(&root, "mine");
            fake_codex(&root, "system");
            let mut agent = codex();
            agent
                .env
                .insert("PATH".to_owned(), EnvValue::String(text(&root, "mine")));
            let found = launch(&agent, &root, &text(&root, "system")).await.expect("a launch");
            assert_eq!(found.command, mine);
            let pinned = fake_codex(&root, "pinned");
            let agent = AgentSpec {
                command: pinned.clone(),
                ..codex()
            };
            assert_eq!(launch(&agent, &root, "").await.expect("a launch").command, pinned);
        });
    }

    #[test]
    fn passes_the_agents_environment_through_exactly_codex_home_and_secret_references_included() {
        local(async {
            let root = TempWorkspace::new();
            fake_codex(&root, "bin");
            let secret = SecretRef {
                secret: "openai".to_owned(),
            };
            let env: Env = [
                ("PATH", EnvValue::String(text(&root, "bin"))),
                ("CODEX_HOME", EnvValue::String(text(&root, "home"))),
                ("OPENAI_API_KEY", EnvValue::SecretRef(secret)),
            ]
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect();
            let agent = AgentSpec {
                env: env.clone(),
                ..codex()
            };
            assert_eq!(launch(&agent, &root, "").await.expect("a launch").env, env);
        });
    }

    #[test]
    fn refuses_naming_what_to_do_when_no_codex_cli_is_found() {
        local(async {
            let root = TempWorkspace::new();
            let error = launch(&codex(), &root, &text(&root, "nothing"))
                .await
                .expect_err("a refusal");
            assert!(error.is(ErrorCode::AgentNotFound));
            assert_eq!(
                error.message(),
                "agent codex has driver: codex-app-server, but Orrery found no Codex CLI at \"codex\" on the agent's \
                 PATH. Install Codex (npm install -g @openai/codex) or set command to the path of its codex \
                 executable."
            );
            let missing = text(&root, "nowhere/codex");
            let agent = AgentSpec {
                command: missing.clone(),
                ..codex()
            };
            let error = launch(&agent, &root, "").await.expect_err("a refusal");
            assert!(
                error
                    .message()
                    .contains(&format!("found no Codex CLI at {}. Install Codex", quote(&missing))),
                "{error}"
            );
        });
    }

    #[test]
    fn does_not_take_a_file_that_is_not_executable() {
        local(async {
            let root = TempWorkspace::new();
            root.write("bin/codex", "not a program");
            let error = launch(&codex(), &root, &text(&root, "bin"))
                .await
                .expect_err("a refusal");
            assert!(error.is(ErrorCode::AgentNotFound));
        });
    }
}

/// "the login check over account/read".
#[test]
fn asks_codex_for_nothing_beyond_the_account() {
    assert_eq!(codex_account_read_params(), json!({}));
}

#[test]
fn passes_every_kind_of_account_codex_reports_reading_only_its_kind() {
    let account =
        |account: Value, requires: bool| json!({ "account": account, "userId": null, "requiresOpenaiAuth": requires });
    for (answer, kind) in [
        (account(json!({ "type": "apiKey" }), true), CodexAccountKind::ApiKey),
        (
            account(
                json!({ "type": "chatgpt", "email": "a@example.com", "planType": "plus", "workspaceName": null }),
                true,
            ),
            CodexAccountKind::Chatgpt,
        ),
        (
            account(
                json!({ "type": "amazonBedrock", "usesCodexManagedCredentials": false }),
                false,
            ),
            CodexAccountKind::AmazonBedrock,
        ),
        (account(json!({ "type": "gcp" }), false), CodexAccountKind::Gcp),
        // A provider that needs no OpenAI sign-in.
        (account(Value::Null, false), CodexAccountKind::None),
    ] {
        assert!(codex_login_refused("codex", &answer).is_none(), "{answer}");
        assert_eq!(codex_account_kind(&answer), Some(kind));
    }
}

#[test]
fn refuses_a_codex_that_needs_a_login_and_has_none_naming_codex_login() {
    let answer = json!({ "account": null, "userId": null, "requiresOpenaiAuth": true });
    let error = codex_login_refused("codex", &answer).expect("a refusal");
    assert!(error.is(ErrorCode::NotSupported));
    assert_eq!(
        error.details(),
        json!({ "agentId": "codex", "reason": "codex-login-required" }).as_object()
    );
    assert_eq!(
        error.message(),
        "agent codex: Codex is not signed in. Run `codex login` as the account Orrery runs Codex as (with the same \
         CODEX_HOME), then start the run again. Orrery does not sign in to Codex itself."
    );
}

#[test]
fn refuses_an_answer_of_any_other_shape_rather_than_guess() {
    for answer in [
        json!(null),
        json!([]),
        json!("signed in"),
        json!({}),
        json!({ "account": null }),
        json!({ "requiresOpenaiAuth": true }),
        json!({ "account": null, "requiresOpenaiAuth": "yes" }),
        json!({ "account": { "type": "oauth" }, "requiresOpenaiAuth": true }),
        json!({ "account": { "type": "none" }, "requiresOpenaiAuth": true }),
        json!({ "account": {}, "requiresOpenaiAuth": true }),
        json!({ "account": [], "requiresOpenaiAuth": false }),
        json!({ "account": "apiKey", "requiresOpenaiAuth": false }),
    ] {
        let error = codex_login_refused("codex", &answer).expect("a refusal");
        assert!(error.is(ErrorCode::AgentProtocol), "{answer}");
        assert_eq!(codex_account_kind(&answer), None);
    }
}
