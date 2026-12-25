//! Codex's config (#1160).

use std::rc::Rc;

use orrery_base::OrreryError;
use orrery_js::json::{stringify, to_value};
use orrery_testkit::{Lines, local};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::codex_app_server_session::options::OpenCodexAppServerSessionOptions;
use crate::codex_config_fixture::{ConfigRead, config_read, no_hooks, write_sandbox};
use crate::codex_session_fixture::*;

/// The app-server that was started, and why the session was refused.
async fn refused(
    answers: Answers,
    change: impl FnOnce(&mut OpenCodexAppServerSessionOptions),
) -> (Rc<Proc>, OrreryError) {
    let s = scripted(answers);
    let error = failure(open(&s, change).await);
    assert!(s.peer().was_killed());
    (s.peer(), error)
}

#[test]
fn refuses_a_user_config_toml_that_sets_another_approval_policy_before_any_thread_starts() {
    local(async {
        let layers = vec![
            json!({ "name": { "type": "sessionFlags" }, "version": "v", "config": {}, "disabledReason": null }),
            json!({
                "name": { "type": "user", "file": "/h/.codex/config.toml", "profile": null },
                "version": "v",
                "config": { "approval_policy": "never" },
                "disabledReason": null,
            }),
        ];
        let change = ConfigRead {
            policy: json!({}),
            layers: Some(layers),
            ..ConfigRead::default()
        };
        let (peer, error) = refused(base().with("config/read", config_read(change)), |_| {}).await;
        assert_has(&error_json(&error), json!({ "code": "NOT_SUPPORTED" }));
        assert_contains(
            error.message(),
            r#"the user config.toml (/h/.codex/config.toml) sets approval_policy = "never""#,
        );
        assert!(!peer.was_sent("thread/start"));
    });
}

#[test]
fn checks_again_on_the_thread_and_refuses_a_hook_the_started_thread_would_run() {
    local(async {
        let hook = json!({ "eventName": "preToolUse", "source": "project", "enabled": true });
        let answers = base().on("hooks/list", move |request, _| {
            Some(if request["params"].get("threadId").is_some() {
                json!({ "data": [{ "cwd": cwd(), "hooks": [hook] }] })
            } else {
                no_hooks()
            })
        });
        let (peer, error) = refused(answers, |_| {}).await;
        assert_contains(error.message(), "Codex would run the hook preToolUse (project)");
        assert!(peer.was_sent("thread/start"));
        assert!(!peer.was_sent("model/list"));
    });
}

#[test]
fn refuses_a_thread_whose_sandbox_is_not_the_one_orrery_asked_for() {
    local(async {
        let started = |sandbox: Value| base().with("thread/start", thread(json!({ "sandbox": sandbox })));
        let (_, error) = refused(started(json!({ "type": "readOnly", "networkAccess": false })), |_| {}).await;
        assert_contains(
            error.message(),
            r#"Codex started the thread with sandbox "readOnly", not what Orrery asked for"#,
        );
        let (_, full) = refused(started(json!({ "type": "dangerFullAccess" })), |_| {}).await;
        assert_contains(full.message(), r#"sandbox "dangerFullAccess""#);
    });
}

#[test]
fn refuses_a_thread_that_could_write_a_path_orrery_protects() {
    local(async {
        let cwd = cwd();
        let (_, error) = refused(base(), |o| o.protected_paths = vec![format!("{cwd}/.orrery")]).await;
        assert_has(&error_json(&error), json!({ "code": "NOT_SUPPORTED" }));
        assert_contains(
            error.message(),
            &format!("the thread could write {cwd}, which overlaps Orrery's protected {cwd}/.orrery"),
        );
        let no_temp = merged(
            write_sandbox(),
            json!({ "excludeSlashTmp": true, "excludeTmpdirEnvVar": true }),
        );
        let s = scripted(base().with("thread/start", thread(json!({ "sandbox": no_temp }))));
        let session = open(&s, |o| o.protected_paths = vec!["/tmp/orrery-sidecar".to_owned()]).await;
        session.unwrap().close().await.unwrap();
    });
}

#[test]
fn records_what_it_verified_and_logs_no_config_value_beyond_it() {
    const SECRET: &str = "sk-orrery-1160-sentinel";
    local(async {
        let lines = Lines::new();
        let verified: Seen<Value> = Seen::new();
        let change = ConfigRead {
            policy: json!({}),
            config: json!({ "mcp_servers": { "off": { "env": { "TOKEN": SECRET }, "enabled": false } } }),
            ..ConfigRead::default()
        };
        let s = scripted(base().with("config/read", config_read(change)));
        let session = open(&s, |o| {
            o.logger = Some(lines.clone());
            let verified = verified.clone();
            o.on_verified_config = Some(Rc::new(move |config| verified.push(to_value(config))));
        })
        .await
        .unwrap();
        assert_eq!(verified.len(), 1);
        assert_has(
            &verified.at(0),
            json!({
                "approvalPolicy": "on-request",
                "approvalsReviewer": "user",
                "sandbox": "workspace-write",
                "origins": {
                    "approval_policy": "sessionFlags",
                    "approvals_reviewer": "sessionFlags",
                    "sandbox_mode": "sessionFlags",
                },
            }),
        );
        let logged: Vec<String> = lines
            .all()
            .iter()
            .map(|line| format!("{} {}", line.message, stringify(&line.fields)))
            .collect();
        let logged = logged.join("\n");
        assert_contains(&logged, "Codex's effective config verified");
        assert!(!logged.contains(SECRET), "{logged}");
        session.close().await.unwrap();
    });
}
