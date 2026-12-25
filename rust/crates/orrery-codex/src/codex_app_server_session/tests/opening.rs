//! Opening a session, and what is refused.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::child_process::{ProcessExit, Signal};
use orrery_base::{OrreryError, Result};
use orrery_contracts::agents::{
    AgentHost, AgentProcessHandle, AgentSpec, ExecOptions, ExecResult, HostFileSystem, HostSpec, SpawnAgentOptions,
    SshHost,
};
use orrery_schema::Parse;
use orrery_testkit::local;
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::codex_app_server_session::open_codex_app_server_session;
use crate::codex_session_fixture::*;

#[test]
fn handshakes_checks_the_login_and_starts_the_thread_with_reviewer_user_and_the_given_policy() {
    local(async {
        let s = scripted(base());
        let session = open(&s, |_| {}).await.unwrap();
        let peer = s.peer();
        assert_eq!(session.acp_session_id(), "thr_1");
        assert_eq!(
            peer.methods()[..12],
            [
                "initialize",
                "initialized",
                "account/read",
                // what Codex will run with, checked before the thread starts and again on it
                "config/read",
                "configRequirements/read",
                "hooks/list",
                "thread/start",
                "config/read",
                "configRequirements/read",
                "hooks/list",
                // the thread's MCP servers, Orrery's only (#1163)
                "mcpServerStatus/list",
                "model/list",
            ]
        );
        let lists: Vec<Value> = peer.all("hooks/list").iter().map(|m| m["params"].clone()).collect();
        assert_eq!(lists, [json!({ "cwds": [cwd()] }), json!({ "threadId": "thr_1" })]);
        assert_eq!(
            peer.params("config/read"),
            json!({ "includeLayers": true, "cwd": cwd() })
        );
        assert_eq!(peer.params("account/read"), json!({}));
        // no cwd: the process runs in it, and a named cwd has Codex record the project as trusted
        assert_eq!(
            peer.params("thread/start"),
            json!({ "approvalPolicy": "on-request", "approvalsReviewer": "user", "sandbox": "workspace-write" })
        );
        // the launch is the agent's command, Orrery's policy as session flags, then app-server
        let started = &s.spawns()[0].agent;
        let program = std::env::current_exe().unwrap();
        assert_eq!(
            started.command,
            std::fs::canonicalize(program).unwrap().to_str().unwrap()
        );
        assert_eq!(
            started.args,
            [
                "-c",
                r#"approval_policy="on-request""#,
                "-c",
                r#"approvals_reviewer="user""#,
                "-c",
                r#"sandbox_mode="workspace-write""#,
                "-c",
                "features.apps=false",
                "app-server",
            ]
        );
        session.close().await.unwrap();
        assert_has(
            peer.received().last().unwrap(),
            json!({ "method": "thread/unsubscribe", "params": { "threadId": "thr_1" } }),
        );
        assert!(peer.was_killed());
    });
}

#[test]
fn passes_the_agents_default_model_to_the_thread() {
    local(async {
        let s = scripted(base());
        let session = open(&s, |o| o.agent = agent(json!({ "defaultModel": "gpt-5" })))
            .await
            .unwrap();
        assert_has(&s.peer().params("thread/start"), json!({ "model": "gpt-5" }));
        session.close().await.unwrap();
    });
}

/// The app-server that was started, once the session is refused with `code` and a message with each
/// of `parts`.
async fn refused_with(answers: Answers, parts: &[&str], code: &str) -> Rc<Proc> {
    let s = scripted(answers);
    let error = failure(open(&s, |_| {}).await);
    assert_eq!(error.code().as_str(), code);
    for part in parts {
        assert_contains(error.message(), part);
    }
    assert!(s.peer().was_killed());
    s.peer()
}

#[test]
fn refuses_a_thread_whose_reviewer_is_not_user() {
    local(async {
        for reviewer in [Some("auto_review"), Some("guardian_subagent"), None] {
            let mut started = thread(json!({ "approvalsReviewer": reviewer }));
            if reviewer.is_none() {
                started.as_object_mut().unwrap().remove("approvalsReviewer");
            }
            refused_with(
                base().with("thread/start", started),
                &[
                    "Codex started the thread with approvals reviewer ",
                    ", not what Orrery asked for. Orrery refuses the session.",
                ],
                "NOT_SUPPORTED",
            )
            .await;
        }
    });
}

#[test]
fn refuses_a_thread_with_another_approval_policy_or_working_directory() {
    local(async {
        for (over, part, code) in [
            (
                json!({ "approvalPolicy": "never" }),
                r#"approval policy "never""#,
                "NOT_SUPPORTED",
            ),
            (
                json!({ "cwd": "/somewhere/else" }),
                r#"working directory "/somewhere/else""#,
                "NOT_SUPPORTED",
            ),
            (json!({ "thread": {} }), "without a thread id", "AGENT_PROTOCOL"),
        ] {
            refused_with(base().with("thread/start", thread(over)), &[part], code).await;
        }
    });
}

#[test]
fn refuses_a_codex_with_no_login_and_starts_no_thread() {
    local(async {
        let signed_out = json!({ "account": null, "userId": null, "requiresOpenaiAuth": true });
        let peer = refused_with(
            base().with("account/read", signed_out),
            &["Run `codex login`"],
            "NOT_SUPPORTED",
        )
        .await;
        assert!(!peer.was_sent("thread/start"));
    });
}

#[test]
fn refuses_an_unpinned_codex_before_anything_else() {
    local(async {
        let other = merged(init(), json!({ "userAgent": "orrery/0.170.0" }));
        let peer = refused_with(
            base().with("initialize", other),
            &["only with Codex 0.171.0"],
            "NOT_SUPPORTED",
        )
        .await;
        assert_eq!(peer.methods(), ["initialize"]);
    });
}

/// A Codex that stops before the handshake finishes (#1269).
mod stops_early {
    use super::*;
    use pretty_assertions::assert_eq;

    const SECRETISH: &str = "provider said: token sk-live-abc123 for /home/someone/.codex/auth.json";

    #[derive(Clone, Default)]
    struct Stop {
        stderr: String,
        exits_first: bool,
        ignores_kill: bool,
        /// Raised while Orrery waits on the handshake, once it is listening.
        stream_error: Option<String>,
    }

    async fn stopped(how: Stop) -> (OrreryError, Rc<Proc>) {
        let s = scripted_with(move |_| {
            let behavior = Behavior {
                hang: how.ignores_kill,
                open_stdout: true,
                stderr: how.stderr.clone(),
                stdout_error: how.stream_error.clone(),
                ..Behavior::default()
            };
            let answers = Answers::default().on("initialize", |_, peer| {
                peer.end_stdout();
                None
            });
            let proc = Proc::new(4242, answers, behavior);
            if how.exits_first {
                proc.exit(ProcessExit::code(1));
            }
            if how.stream_error.is_none() {
                proc.end_stdout();
            }
            proc
        });
        let error = failure(open(&s, |o| o.overrides.exit_grace_ms = Some(20)).await);
        assert_eq!(error.code().as_str(), "AGENT_TRANSPORT");
        // Nothing Codex printed, nor the stream's own error, reaches the public error or a cause.
        assert!(error.cause().is_none());
        let shown = format!("{error} {error:?} {}", error_json(&error));
        for leak in ["sk-live", "/home/someone", "auth.json", "provider said"] {
            assert!(!shown.contains(leak), "{shown}");
        }
        (error, s.peer())
    }

    #[test]
    fn names_a_recognized_reason_with_a_fixed_diagnosis_and_the_exit_it_observed() {
        local(async {
            let (error, _) = stopped(Stop {
                stderr: format!(
                    "{SECRETISH}\nError: approval_policy = \"untrusted\" is no longer supported; remove this setting"
                ),
                exits_first: true,
                ..Stop::default()
            })
            .await;
            assert_contains(
                error.message(),
                "exited with code 1 before Orrery's handshake finished: a Codex config sets approval_policy = \
                 \"untrusted\"",
            );
            assert_eq!(
                error_json(&error)["details"],
                json!({
                    "agentId": "codex",
                    "reason": "untrusted-approval-policy",
                    "exited": true,
                    "exitCode": 1,
                    "signal": null,
                })
            );
        });
    }

    #[test]
    fn repeats_nothing_of_output_it_does_not_recognize() {
        local(async {
            let (error, _) = stopped(Stop {
                stderr: SECRETISH.to_owned(),
                exits_first: true,
                ..Stop::default()
            })
            .await;
            assert_contains(error.message(), "exited with code 1 ");
            assert_contains(error.message(), "Orrery does not recognize its reason");
            assert_eq!(
                error_json(&error)["details"],
                json!({
                    "agentId": "codex",
                    "reason": "unrecognized",
                    "exited": true,
                    "exitCode": 1,
                    "signal": null,
                })
            );
        });
    }

    #[test]
    fn does_not_claim_an_exit_it_did_not_see_when_only_the_connection_closed() {
        local(async {
            let (error, peer) = stopped(Stop {
                stderr: SECRETISH.to_owned(),
                ..Stop::default()
            })
            .await;
            assert_contains(
                error.message(),
                "closed its connection before Orrery's handshake finished, and Orrery stopped it",
            );
            assert_eq!(
                error_json(&error)["details"],
                json!({ "agentId": "codex", "reason": "unrecognized", "exited": false, "stopped": true })
            );
            assert!(peer.was_killed());
        });
    }

    #[test]
    fn says_orrery_only_attempted_the_stop_when_it_did_not_see_the_process_exit() {
        local(async {
            let (error, peer) = stopped(Stop {
                stderr: SECRETISH.to_owned(),
                ignores_kill: true,
                ..Stop::default()
            })
            .await;
            assert!(peer.kills().contains(&Signal::KILL));
            assert_contains(error.message(), "Orrery attempted to stop it but did not see it exit");
            assert!(!error.message().contains("Orrery stopped it"));
            assert_eq!(
                error_json(&error)["details"],
                json!({ "agentId": "codex", "reason": "unrecognized", "exited": false, "stopped": false })
            );
        });
    }

    #[test]
    fn keeps_a_sensitive_stream_error_out_of_the_error_and_its_cause() {
        local(async {
            let (error, _) = stopped(Stop {
                exits_first: true,
                stream_error: Some(SECRETISH.to_owned()),
                ..Stop::default()
            })
            .await;
            assert_has(
                &error_json(&error),
                json!({ "details": { "reason": "unrecognized", "exited": true } }),
            );
        });
    }
}

/// A host on another machine that is not one of Orrery's SSH hosts.
struct Elsewhere {
    spec: HostSpec,
    spawned: RefCell<usize>,
}

#[async_trait(?Send)]
impl AgentHost for Elsewhere {
    fn id(&self) -> &str {
        self.spec.id()
    }
    fn spec(&self) -> &HostSpec {
        &self.spec
    }
    fn fs(&self) -> Rc<dyn HostFileSystem> {
        unreachable!("no files are read there")
    }
    async fn spawn_agent(&self, _: &AgentSpec, _: SpawnAgentOptions) -> Result<Rc<dyn AgentProcessHandle>> {
        *self.spawned.borrow_mut() += 1;
        Err(OrreryError::plain("nothing starts there"))
    }
    async fn exec(&self, _: &str, _: ExecOptions) -> Result<ExecResult> {
        unreachable!("no commands run there")
    }
    fn join_path(&self, parts: &[&str]) -> String {
        parts.join("/")
    }
}

/// The TypeScript also refuses a policy that is missing, `never`, `untrusted` or full access: here
/// `CodexThreadPolicy` has no such value.
#[test]
fn refuses_another_host_and_an_acp_agent() {
    local(async {
        let elsewhere = Rc::new(Elsewhere {
            spec: SshHost::new("box".to_owned(), "box".to_owned()).into(),
            spawned: RefCell::default(),
        });
        let error = failure(open_codex_app_server_session(options(elsewhere.clone())).await);
        assert_contains(error.message(), "runs on ssh host box");
        assert_eq!(*elsewhere.spawned.borrow(), 0);

        let s = scripted(base());
        let acp = AgentSpec::parse(&json!({ "id": "codex", "command": "codex-acp" })).unwrap();
        let error = failure(open(&s, |o| o.agent = acp).await);
        assert_contains(error.message(), "does not ask for driver: codex-app-server");
        assert!(s.spawns().is_empty());
    });
}
