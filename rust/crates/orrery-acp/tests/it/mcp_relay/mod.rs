//! From packages/agents/test/mcp-relay-704.test.ts: Orrery runs a hooked session's MCP servers itself and
//! serves them to the agent over ACP (#704). Here a real ACP agent over stdio is given a server, and a real
//! stdio MCP server stands behind it. The agent must learn the server's name and nothing else: not its
//! command, not its environment, not the secret in it. The server starts only for a request made after the
//! session is admitted, and never if admission is refused. Past admission, every request is checked again
//! when it is dispatched: a tool call only in the session's live turn and only as Orrery's policy decides it
//! then, each request within a deadline, and a server that never finishes starting is stopped on its
//! deadline or when the session closes.

mod judged;
mod line;
mod setup;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use orrery_base::{AbortController, OrreryError, Promise, Result};
use orrery_contracts::agents::{AgentSecretDelivery, PromptOptions, SecretSpawnOptions, SessionSecretPlan};
use orrery_guards::secrets::EnvSecretDelivery;
use orrery_testkit::local;
use serde_json::{Value, json};

use self::setup::{
    Between, SECRET, Setup, Stalling, WITHHELD, call, deny, expect_gone, failed, refused, sidecar, touch_listed,
    touched,
};
use crate::common::{json_of, settled, sleep};

fn no_list() -> Vec<(&'static str, &'static str)> {
    vec![("NO_LIST", "1")]
}

#[test]
fn tells_the_agent_a_name_and_an_id_and_runs_the_server_itself_with_its_secret() {
    local(async {
        let relay = Setup::default().open().await;
        let seen = relay.seen().await;
        let given = &seen["params"]["mcpServers"];
        assert!(given[0]["serverId"].is_string());
        assert_eq!(
            *given,
            json!([{ "type": "acp", "name": "tools", "serverId": given[0]["serverId"] }])
        );
        let said = seen.to_string();
        assert!(!said.contains(SECRET) && !said.contains("relay-server.mjs"), "{said}");
        let discovered = json!({
            "supportedVersions": ["2026-07-28"],
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "real-server", "version": "3" },
        });
        assert_eq!(relay.listed().await, [discovered, touch_listed()]);
        assert_eq!(relay.call("touch").await, touched());
        // The old-era server was opened the old way, and was never sent the new handshake.
        let log = relay.server_log();
        for line in [
            "initialize",
            "notifications/initialized",
            "tools/list",
            "tools/call touch",
        ] {
            assert!(log.lines().any(|said| said == line), "{line} in {log}");
        }
        assert!(!log.contains("server/discover"), "{log}");
        assert!(!relay.logged().contains(SECRET));
        relay.close().await;
    });
}

#[test]
fn starts_nothing_while_admission_is_pending_and_nothing_at_all_once_it_is_refused() {
    local(async {
        let (admission, admitted) = Promise::<Result<()>>::with_resolver();
        let relay = Setup {
            also: Box::new(|options, _| options.admission = Some(admission)),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.seen().await;
        sleep(300).await;
        assert_eq!(relay.server_log(), "");
        admitted.resolve(Err(OrreryError::plain("not the runtime Orrery verified")));
        refused(&relay.listed().await[0], "the session was not admitted");
        assert_eq!(relay.server_log(), "");
        relay.close().await;
    });
}

#[test]
fn ends_a_request_at_its_deadline_while_it_waits_for_admission_and_starts_nothing() {
    local(async {
        let (admission, _never) = Promise::<Result<()>>::with_resolver();
        let relay = Setup {
            also: Box::new(|options, _| {
                options.admission = Some(admission);
                options.mcp_request_timeout_ms = Some(300);
            }),
            ..Setup::default()
        };
        let relay = relay.open().await;
        let started = Instant::now();
        failed(&relay.listed().await[0], "deadline");
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(relay.server_log(), "");
        relay.close().await;
    });
}

#[test]
fn starts_the_server_for_the_first_request_after_the_session_is_admitted() {
    local(async {
        let (admission, admitted) = Promise::<Result<()>>::with_resolver();
        let relay = Setup {
            also: Box::new(|options, _| options.admission = Some(admission)),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.seen().await;
        sleep(300).await;
        assert_eq!(relay.server_log(), "");
        admitted.resolve(Ok(()));
        relay.listed().await;
        assert_eq!(relay.call("touch").await, touched());
        relay.close().await;
    });
}

#[test]
fn refuses_a_tool_call_outside_a_live_turn_however_admitted_the_session_is() {
    local(async {
        let relay = Setup {
            agent_env: vec![("OUTSIDE_CALL", "1")],
            ..Setup::default()
        };
        let relay = relay.open().await;
        let listed = relay.listed().await;
        assert_eq!(listed[1], touch_listed());
        refused(&listed[2], "no live turn");
        assert_eq!(relay.called(), [""; 0]);
        relay.close().await;
    });
}

#[test]
fn decides_each_tool_call_by_orrerys_policy_at_dispatch_and_a_deny_never_reaches_the_server() {
    local(async {
        let touch = json!({ "kind": "other", "titlePattern": "^tools: touch$" });
        let relay = Setup {
            permissions: json!({ "default": "allow", "rules": [{ "match": touch, "decision": "deny" }] }),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.listed().await;
        refused(&relay.call("touch").await, "policy says deny");
        assert_eq!(relay.called(), [""; 0]);
        relay.close().await;
    });
}

#[test]
fn puts_an_ask_to_a_person_as_a_one_time_allow_for_that_exact_call() {
    local(async {
        let asked: Rc<RefCell<Vec<Value>>> = Rc::default();
        let answer = Rc::new(Cell::new("reject"));
        let (told, says) = (asked.clone(), answer.clone());
        let relay = Setup {
            permissions: json!({ "default": "ask", "rules": [] }),
            also: Box::new(|options, _| {
                options.ask_permission = Some(Rc::new(move |request, _, _| {
                    told.borrow_mut().push(json_of(&request.tool_call));
                    let answer = says.get().to_owned();
                    Box::pin(async { Ok(Some(answer)) })
                }));
            }),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.listed().await;
        refused(&relay.call("touch").await, "not allowed");
        assert_eq!(relay.called(), [""; 0]);
        answer.set("allow");
        assert_eq!(relay.call("touch").await, touched());
        assert_eq!(asked.borrow().len(), 2);
        for call in &*asked.borrow() {
            assert_eq!(call["title"], "tools: touch");
            assert_eq!(call["kind"], "other");
            assert_eq!(call["rawInput"], json!({}));
        }
        relay.close().await;
    });
}

#[test]
fn refuses_requests_orrery_does_not_relay() {
    local(async {
        let relay = Setup::default().open().await;
        relay.listed().await;
        let ops = json!([["resources/read", { "uri": "file:///etc/passwd" }], ["initialize", {}]]);
        let answers = relay.turn(ops).await;
        refused(&answers[0], "resources/read is not relayed");
        refused(&answers[1], "initialize is not relayed");
        assert!(!relay.server_log().contains("resources/read"));
        relay.close().await;
    });
}

#[test]
fn ends_a_request_at_its_deadline_and_tells_the_server_it_was_cancelled() {
    local(async {
        let relay = Setup {
            also: Box::new(|options, _| options.mcp_request_timeout_ms = Some(300)),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.listed().await;
        let slow = relay.call("slow").await;
        assert_eq!(slow["acpError"]["message"], "the request's deadline passed");
        failed(&slow, "deadline");
        setup::wait_for("the server is told", || {
            relay.server_log().contains("notifications/cancelled")
        })
        .await;
        relay.close().await;
    });
}

#[test]
fn stops_a_server_that_does_not_finish_starting_within_its_deadline() {
    local(async {
        let relay = Setup {
            server_env: vec![("HANG_INIT", "1")],
            also: Box::new(|options, _| options.mcp_start_timeout_ms = Some(300)),
            ..Setup::default()
        };
        let relay = relay.open().await;
        let discover = &relay.listed().await[0];
        refused(discover, "did not start");
        failed(discover, "start-timeout");
        expect_gone(relay.server_pid().await).await;
        relay.close().await;
    });
}

#[test]
fn stops_a_server_that_is_still_starting_when_the_session_closes() {
    local(async {
        let relay = Setup {
            server_env: vec![("HANG_INIT", "1")],
            also: Box::new(|options, _| options.mcp_start_timeout_ms = Some(60_000)),
            ..Setup::default()
        };
        let relay = relay.open().await;
        let pid = relay.server_pid().await;
        relay.close().await;
        expect_gone(pid).await;
    });
}

#[test]
fn withholds_from_a_server_what_the_session_withholds_from_its_agent() {
    local(async {
        assert!(std::env::var_os(WITHHELD).is_some(), "run by Cargo");
        let relay = Setup {
            withheld: true,
            ..Setup::default()
        };
        let relay = relay.open().await;
        assert_eq!(relay.seen().await["env"].get(WITHHELD), None);
        relay.listed().await;
        assert_eq!(relay.call("touch").await, touched());
        relay.close().await;
    });
}

#[test]
fn passes_on_a_servers_error_as_its_code_and_a_bounded_redacted_message_and_nothing_else() {
    local(async {
        let relay = Setup::default().open().await;
        relay.listed().await;
        let leak = relay.call("leak").await;
        let error = &leak["acpError"];
        assert_eq!(error["code"], -32050);
        let message = error["message"].as_str().unwrap();
        let rest = message.strip_prefix("token [REDACTED] rejected ").unwrap_or_default();
        let rest = rest.strip_suffix('…').unwrap_or_default();
        assert!(!rest.is_empty() && rest.chars().all(|c| c == 'x'), "{message}");
        assert!(message.encode_utf16().count() <= 501);
        assert_eq!(error.get("data"), None);
        let leak = leak.to_string();
        assert!(!leak.contains(SECRET) && !leak.contains("relay-server.mjs"), "{leak}");
        assert!(!relay.logged().contains(SECRET));
        relay.close().await;
    });
}

#[test]
fn decides_a_call_again_once_its_server_has_started_at_the_write() {
    local(async {
        let relay = Setup {
            agent_env: no_list(),
            server_env: vec![("SLOW_INIT", "800")],
            also: Box::new(|options, dir| {
                options.permission_files = Some(vec![sidecar(dir).to_str().unwrap().to_owned()]);
            }),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.seen().await;
        let denied = async {
            // The call was allowed when it arrived; while its server starts, a deny is recorded.
            setup::wait_for("the server starts", || relay.server_log().contains("initialize")).await;
            std::fs::write(sidecar(&relay.dir), deny("touch")).unwrap();
        };
        let (answer, ()) = tokio::join!(relay.call("touch"), denied);
        refused(&answer, "denies it now");
        assert_eq!(relay.called(), [""; 0]);
        relay.close().await;
    });
}

#[test]
fn stops_a_server_whose_input_is_stuck_without_waiting_on_the_write() {
    local(async {
        let stuck = Rc::default();
        let relay = Setup {
            agent_env: no_list(),
            host: Between::new(Stalling(Rc::clone(&stuck))),
            also: Box::new(|options, _| options.mcp_request_timeout_ms = Some(60_000)),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.seen().await;
        let session = relay.session.clone();
        let ops = json!([call("touch")]).to_string();
        let turn = orrery_base::spawn(async move { session.prompt(ops.into(), PromptOptions::default()).await });
        let pid = relay.server_pid().await;
        setup::wait_for("the write is stuck", || *stuck.borrow()).await;
        relay.close().await;
        expect_gone(pid).await;
        let _ = turn.await;
    });
}

#[test]
fn starts_no_server_for_a_request_whose_deadline_passed_while_it_was_decided() {
    local(async {
        let relay = Setup {
            agent_env: no_list(),
            permissions: json!({ "default": "ask", "rules": [] }),
            also: Box::new(|options, _| {
                options.mcp_request_timeout_ms = Some(200);
                options.ask_permission = Some(Rc::new(|_, _, _| {
                    Box::pin(async {
                        sleep(400).await;
                        Ok(Some("allow".to_owned()))
                    })
                }));
            }),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.seen().await;
        failed(&relay.call("touch").await, "deadline");
        sleep(300).await;
        assert_eq!(relay.server_log(), "");
        relay.close().await;
    });
}

#[test]
fn ends_the_wait_for_a_person_at_the_requests_deadline_and_retires_the_ask() {
    local(async {
        let retired: Rc<Cell<Option<Instant>>> = Rc::default();
        let ended = retired.clone();
        let relay = Setup {
            agent_env: no_list(),
            permissions: json!({ "default": "ask", "rules": [] }),
            also: Box::new(|options, _| {
                options.mcp_request_timeout_ms = Some(300);
                // Nobody answers: the ask is only ever ended by its signal, or the test's own timeout.
                options.ask_permission = Some(Rc::new(move |_, invocation, _| {
                    let ended = ended.clone();
                    Box::pin(async move {
                        let signal = invocation.expect("an invocation").signal;
                        if settled(5_000, signal.wait()).await.is_some() {
                            ended.set(Some(Instant::now()));
                        }
                        Ok(Some("allow".to_owned()))
                    })
                }));
            }),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.seen().await;
        let started = Instant::now();
        // A parallel turn stays open after its answer, so only the request's own end can retire the ask.
        let answers = relay.turn(json!(["PARALLEL", call("touch")])).await;
        let retired = retired.get().expect("the ask was retired");
        assert!(retired - started < Duration::from_millis(1_500));
        failed(&answers[0], "deadline");
        assert_eq!(relay.server_log(), "");
        relay.close().await;
    });
}

#[test]
fn does_not_fail_the_live_turn_when_a_retired_asks_callback_fails_late() {
    local(async {
        let relay = Setup {
            agent_env: no_list(),
            permissions: json!({ "default": "ask", "rules": [] }),
            also: Box::new(|options, _| {
                // Enough for the list on a busy machine too.
                options.mcp_request_timeout_ms = Some(1_500);
                // The host's callback learns the ask was withdrawn, and only then fails.
                options.ask_permission = Some(Rc::new(|_, invocation, _| {
                    Box::pin(async move {
                        invocation.expect("an invocation").signal.wait().await;
                        Err(OrreryError::plain("the host could not record the withdrawn ask"))
                    })
                }));
            }),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.seen().await;
        // A parallel turn stays open after its answer: the failure lands while it is live.
        failed(&relay.turn(json!(["PARALLEL", call("touch")])).await[0], "deadline");
        // The session still takes turns.
        assert_eq!(relay.turn(json!([["tools/list", {}]])).await, [touch_listed()]);
        relay.close().await;
    });
}

#[test]
fn settles_a_request_at_its_deadline_while_its_server_is_still_starting() {
    local(async {
        let relay = Setup {
            agent_env: no_list(),
            server_env: vec![("SLOW_INIT", "3000")],
            also: Box::new(|options, _| options.mcp_request_timeout_ms = Some(300)),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.seen().await;
        let started = Instant::now();
        failed(&relay.call("touch").await, "deadline");
        assert!(started.elapsed() < Duration::from_secs(2));
        relay.close().await;
    });
}

/// An answer JSON-RPC does not allow settles its request at once and as a failure.
fn settles_as_a_failure(tool: &'static str) {
    local(async move {
        let relay = Setup {
            also: Box::new(|options, _| options.mcp_request_timeout_ms = Some(60_000)),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.listed().await;
        let started = Instant::now();
        failed(&relay.call(tool).await, "invalid-response");
        assert!(started.elapsed() < Duration::from_secs(5));
        // The server itself is still usable.
        assert_eq!(relay.call("touch").await, touched());
        relay.close().await;
    });
}

#[test]
fn settles_a_request_answered_with_a_result_that_is_not_an_object() {
    settles_as_a_failure("bad-result");
}

#[test]
fn settles_a_request_answered_with_both_a_result_and_an_error() {
    settles_as_a_failure("both");
}

#[test]
fn settles_a_request_answered_with_an_error_that_is_not_an_object() {
    settles_as_a_failure("bad-error");
}

#[test]
fn fails_everything_pending_and_stops_a_server_whose_answer_matches_no_request_then_starts_it_again() {
    local(async {
        let relay = Setup {
            also: Box::new(|options, _| options.mcp_request_timeout_ms = Some(60_000)),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.listed().await;
        let pid = relay.server_pid().await;
        let started = Instant::now();
        failed(&relay.call("wrong-id").await, "invalid-response");
        assert!(started.elapsed() < Duration::from_secs(5));
        expect_gone(pid).await;
        assert_eq!(relay.call("touch").await, touched());
        relay.close().await;
    });
}

#[test]
fn stops_its_servers_when_the_agents_transport_is_lost() {
    local(async {
        let relay = Setup::default().open().await;
        relay.listed().await;
        let pid = relay.server_pid().await;
        let exit = json!(["EXIT"]).to_string();
        relay
            .session
            .prompt(exit.into(), PromptOptions::default())
            .await
            .expect_err("it exited");
        expect_gone(pid).await;
        relay.close().await;
    });
}

#[test]
fn refuses_to_open_when_the_agent_cannot_take_mcp_servers_over_acp() {
    local(async {
        let relay = Setup {
            agent_env: vec![("NO_ACP", "1")],
            ..Setup::default()
        };
        let (opened, server_log) = relay.try_open().await;
        let error = opened.err().expect("a refusal");
        assert!(error.message().contains("does not offer MCP over ACP"), "{error:?}");
        assert_eq!(server_log, "");
    });
}

#[test]
fn stops_the_server_when_the_session_closes() {
    local(async {
        let relay = Setup::default().open().await;
        relay.listed().await;
        let pid = relay.server_pid().await;
        relay.close().await;
        expect_gone(pid).await;
    });
}

/// The session signals the program it started, and that one says nothing to the server it runs. The
/// server learns of it from the end of its input, which is closed when that program exits.
#[test]
fn stops_a_server_that_was_started_by_a_script() {
    local(async {
        let relay = Setup {
            also: Box::new(|options, _| {
                let server = &mut options.agent.mcp_servers[0];
                server.args.insert(0, "node \"$0\"; exit $?".to_owned());
                server.args.insert(0, "-c".to_owned());
                server.command = "bash".to_owned();
            }),
            ..Setup::default()
        };
        let relay = relay.open().await;
        relay.listed().await;
        let pid = relay.server_pid().await;
        relay.close().await;
        expect_gone(pid).await;
    });
}

/// The TypeScript redacts whatever `prompt` throws, a refusal before anything is sent too.
#[test]
fn keeps_a_secret_out_of_the_refusal_of_a_turn_that_was_cancelled_before_it() {
    local(async {
        let setup = Setup {
            agent_token: true,
            ..Setup::default()
        };
        let relay = setup.open().await;
        let cancel = AbortController::new();
        cancel.abort(format!("stopped with {SECRET}").as_str());
        let options = PromptOptions {
            signal: Some(cancel.signal()),
            ..PromptOptions::default()
        };
        let refused = relay.session.prompt("go".into(), options).await.unwrap_err();
        assert_eq!(refused.message(), "stopped with [REDACTED]");
        relay.close().await;
    });
}

/// A stand-in for a key store: it keeps the values out of the agent process, while the host still reads
/// them for the MCP server Orrery runs.
struct Store;

impl AgentSecretDelivery for Store {
    fn kind(&self) -> &str {
        "test-store"
    }

    fn spawn_options(&self, plan: &SessionSecretPlan) -> SecretSpawnOptions {
        let mut secrets = plan.deliveries.clone();
        for delivery in &mut secrets {
            delivery.env.clear();
        }
        SecretSpawnOptions {
            secrets: Some(secrets),
            withheld_env: Some(plan.withheld_env.clone()),
        }
    }
}

#[test]
fn hands_the_agent_its_own_secret_backed_env_through_one_swappable_delivery() {
    local(async {
        // The default puts the value in the agent's environment, as Orrery always has.
        let relay = Setup {
            agent_token: true,
            ..Setup::default()
        };
        let relay = relay.open().await;
        assert_eq!(relay.seen().await["env"]["AGENT_TOKEN"], SECRET);
        assert_eq!(EnvSecretDelivery.kind(), "env");
        relay.close().await;

        let relay = Setup {
            agent_token: true,
            delivery: Some(Rc::new(Store)),
            ..Setup::default()
        };
        let relay = relay.open().await;
        let seen = relay.seen().await;
        assert_eq!(seen["env"].get("AGENT_TOKEN"), None);
        assert!(!seen.to_string().contains(SECRET));
        relay.listed().await;
        assert_eq!(relay.call("touch").await, touched());
        relay.close().await;
    });
}
