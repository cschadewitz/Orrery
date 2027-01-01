//! Live controls and diagnostics (#1181).

use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;

use orrery_contracts::agents::{
    AgentSession, AgentSpec, LiveControlScope, LiveSessionControl, LiveSessionControls, SessionConfigOption,
};
use orrery_js::json::{stringify, to_value};
use orrery_testkit::{Lines, local, local_paused};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

use crate::codex_app_server_live_controls::{codex_listed_models, codex_live_hooks, codex_live_mcp_servers};
use crate::codex_config_fixture::*;
use crate::codex_session_fixture::*;
use crate::start::start;

fn with_server() -> AgentSpec {
    agent(json!({ "mcpServers": [{ "name": "m", "command": "/usr/bin/mcp-m" }] }))
}

/// A page of `mcpServerStatus/list`, a row for each name and status.
fn servers(rows: &[(&str, &str)]) -> Value {
    let row = |(name, status): &(&str, &str)| {
        json!({
            "name": name,
            "runtimeStatus": status,
            "tools": {
                "touch": { "name": "touch", "inputSchema": { "type": "object" } },
                "look": { "name": "look", "inputSchema": {} },
            },
            "toolsError": "server text that is never kept",
        })
    };
    let rows: Vec<_> = rows.iter().map(row).collect();
    json!({ "data": rows, "nextCursor": null })
}

fn connected(codex: Answers) -> Answers {
    codex.with("mcpServerStatus/list", servers(&[("m", "connected")]))
}

/// A Codex whose turns end when the test has them end.
fn held() -> Answers {
    playing(|_, _| {}, "none")
}

/// A Codex whose model list the test answers itself while the cell is set.
fn pausing(codex: Answers) -> (Answers, Rc<Cell<bool>>) {
    let paused = Rc::new(Cell::new(false));
    let waits = paused.clone();
    let codex = codex.on("model/list", move |_, _| (!waits.get()).then(models));
    (codex, paused)
}

fn live(session: &Rc<dyn AgentSession>) -> Rc<dyn LiveSessionControls> {
    session.live_controls().expect("live controls")
}

fn model(model: &str) -> LiveSessionControl {
    LiveSessionControl::Model {
        model: model.to_owned(),
    }
}

fn effort(effort: &str) -> LiveSessionControl {
    LiveSessionControl::Effort {
        effort: effort.to_owned(),
    }
}

/// Apply `control`: the line it records.
async fn applied(live: &Rc<dyn LiveSessionControls>, control: LiveSessionControl) -> String {
    live.apply(control, None).await.unwrap().record
}

async fn diagnostics(live: &Rc<dyn LiveSessionControls>) -> Value {
    to_value(&live.diagnostics().await.unwrap())
}

/// What the session's option `id` is set to.
fn current(session: &Rc<dyn AgentSession>, id: &str) -> String {
    let options = session.config_options();
    let found = options.into_iter().find_map(|option| match option {
        SessionConfigOption::Select(select) if select.id == id => Some(select.current_value),
        _ => None,
    });
    found.expect("the option")
}

#[test]
fn reports_the_model_efforts_orrerys_mcp_servers_and_the_hooks_and_offers_the_model_and_effort_switches_and_guidance() {
    local(async {
        let s = scripted(connected(base()));
        let session = open(&s, |o| o.agent = with_server()).await.unwrap();
        let live = live(&session);
        let kinds: Vec<_> = live.kinds().iter().map(|kind| kind.as_str()).collect();
        assert_eq!(kinds, ["model", "effort", "steer"]);
        let said = diagnostics(&live).await;
        assert_eq!(
            said,
            json!({
                "model": "gpt-5.5",
                "effort": "low",
                "permissionModes": [],
                "turnRunning": false,
                "models": [
                    { "value": "gpt-5.5", "name": "GPT-5.5", "description": "d" },
                    { "value": "gpt-5", "name": "GPT-5" },
                ],
                "commands": [],
                "mcpServers": [{ "name": "m", "status": "connected", "tools": 2 }],
                "tasks": [],
                "efforts": ["low", "high"],
                "hooks": [],
                "settingsApply": "next-turn",
                "unavailable": [],
            })
        );
        assert!(!stringify(&said).contains("never kept"));
        // The three parts are asked for together, in this order.
        let asked = s.peer().methods();
        assert_eq!(
            asked[asked.len() - 3..],
            ["model/list", "mcpServerStatus/list", "hooks/list"]
        );
        let asked = s.peer().all("mcpServerStatus/list");
        assert_eq!(
            asked.last().unwrap()["params"],
            json!({ "threadId": "thr_1", "detail": "toolsAndAuthOnly" })
        );
        session.close().await.unwrap();
    });
}

/// Background terminals (#1652).
mod terminals {
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::codex_app_server_session::options::CodexOfferedOrreryTools;

    const LIST: &str = "thread/backgroundTerminals/list";
    const STOP: &str = "thread/backgroundTerminals/terminate";

    fn row(id: impl Into<Value>, command: impl Into<Value>) -> Value {
        json!({
            "itemId": "call_1",
            "processId": id.into(),
            "command": command.into(),
            "cwd": cwd(),
            "osPid": null,
            "cpuPercent": null,
            "rssKb": null,
        })
    }

    /// The last page of a list.
    fn page(rows: Value) -> Value {
        json!({ "data": rows, "nextCursor": null })
    }

    fn sleeping() -> Answers {
        base().with(LIST, page(json!([row("1000", "sleep 9")])))
    }

    /// With Orrery's own tools a session asks for Codex's experimental API.
    async fn opened(s: &Rc<Scripted>) -> (Rc<dyn AgentSession>, Rc<dyn LiveSessionControls>) {
        let session = open(s, |o| o.orrery_tools = Some(CodexOfferedOrreryTools::default()));
        let session = session.await.unwrap();
        let live = live(&session);
        (session, live)
    }

    fn stop(id: &str) -> LiveSessionControl {
        LiveSessionControl::StopTask { task_id: id.to_owned() }
    }

    #[test]
    fn lists_them_over_every_page_cleaned_and_without_the_sessions_secrets_and_stops_one_it_lists() {
        local(async {
            let codex = base()
                .on(LIST, |asked, _| {
                    Some(if asked["params"]["cursor"] == "p2" {
                        let command = format!("curl -H 'k: s3cret-value-1652' {}", "x".repeat(300));
                        page(json!([row("1001", command)]))
                    } else {
                        json!({ "data": [row("1000", "npm\u{1b} run dev")], "nextCursor": "p2" })
                    })
                })
                .with(STOP, json!({ "terminated": true }));
            let behavior = Behavior {
                // The host read this secret for the process it started.
                secret: Some("s3cret-value-1652".to_owned()),
                ..Behavior::default()
            };
            let s = scripted_as(codex, behavior);
            let (session, live) = opened(&s).await;
            let kinds: Vec<_> = live.kinds().iter().map(|kind| kind.as_str()).collect();
            assert_eq!(kinds, ["model", "effort", "steer", "stop-task"]);
            let said = live.diagnostics().await.unwrap();
            let listed: Vec<_> = said.tasks.iter().map(|t| (&*t.task_id, &*t.r#type)).collect();
            assert_eq!(listed, [("1000", "terminal"), ("1001", "terminal")]);
            assert_eq!(said.tasks[0].description.as_deref(), Some("npm  run dev"));
            let cut = said.tasks[1].description.as_deref().unwrap();
            assert!(!cut.contains("s3cret"), "{cut}");
            assert!(cut.encode_utf16().count() <= 200, "{cut}");
            assert!(!said.tasks_unavailable);
            assert_eq!(applied(&live, stop("1001")).await, "background terminal 1001 stopped");
            assert_eq!(s.peer().count(STOP), 1);
            assert_eq!(
                s.peer().params(STOP),
                json!({ "threadId": "thr_1", "processId": "1001" })
            );
            session.close().await.unwrap();
        });
    }

    #[test]
    fn says_so_when_codex_does_not_list_them_and_does_not_report_that_none_runs() {
        local(async {
            let one = row("1", "sleep 9");
            for answer in [
                json!({ "data": "no", "nextCursor": null }),
                // Never ends, or does not say whether more follow.
                json!({ "data": [one], "nextCursor": "again" }),
                json!({ "data": [one], "nextCursor": 7 }),
                json!({ "data": [one], "nextCursor": "" }),
                json!({ "data": [one] }),
                // A command runs that Orrery cannot name.
                page(json!([one, row("../x", "bad id")])),
                page(json!([one, row(7, "no id")])),
            ] {
                let s = scripted(base().with(LIST, answer.clone()));
                let (session, live) = opened(&s).await;
                let said = live.diagnostics().await.unwrap();
                assert_has(&to_value(&said), json!({ "tasks": [], "tasksUnavailable": true }));
                assert_eq!(said.models.len(), 2);
                assert_fails(live.apply(stop("1"), None).await, json!({ "code": "AGENT_PROTOCOL" }));
                assert!(!s.peer().was_sent(STOP), "{answer}");
                session.close().await.unwrap();
            }
        });
    }

    #[test]
    fn refuses_one_codex_does_not_list_and_one_codex_says_it_did_not_stop() {
        local(async {
            let s = scripted(sleeping().with(STOP, json!({ "terminated": false })));
            let (session, live) = opened(&s).await;
            assert_fails(live.apply(stop("1002"), None).await, json!({ "code": "NOT_SUPPORTED" }));
            assert!(!s.peer().was_sent(STOP));
            let refused = failure(live.apply(stop("1000"), None).await);
            assert_contains(refused.message(), "was not stopped");
            session.close().await.unwrap();
        });
    }

    #[test]
    fn says_a_terminal_may_still_be_running_when_codex_does_not_confirm_the_stop() {
        local_paused(async {
            for codex in [sleeping().with(STOP, json!({})), sleeping().silent(STOP)] {
                let s = scripted(codex);
                let (session, live) = opened(&s).await;
                let unsure = failure(live.apply(stop("1000"), None).await);
                assert_eq!(unsure.code().as_str(), "AGENT_PROTOCOL");
                assert_contains(unsure.message(), "may still be running");
                assert_eq!(s.peer().count(STOP), 1);
                session.close().await.unwrap();
            }
        });
    }

    #[test]
    fn stops_nothing_once_the_step_let_go_of_the_session() {
        local(async {
            let on = Rc::new(Cell::new(true));
            let let_go = on.clone();
            let s = scripted(base().on(LIST, move |_, _| {
                let_go.set(false);
                Some(page(json!([row("1000", "sleep 9")])))
            }));
            let (session, live) = opened(&s).await;
            let scope = LiveControlScope {
                held: Rc::new(move || on.get()),
            };
            assert_fails(
                live.apply(stop("1000"), Some(scope)).await,
                json!({ "code": "RUN_STATE" }),
            );
            assert!(!s.peer().was_sent(STOP));
            session.close().await.unwrap();
        });
    }

    #[test]
    fn is_not_offered_and_asks_codex_nothing_in_a_session_without_the_experimental_api() {
        local(async {
            let s = scripted(base());
            let session = open(&s, |_| {}).await.unwrap();
            let live = live(&session);
            assert!(live.kinds().iter().all(|kind| kind.as_str() != "stop-task"));
            assert!(!live.diagnostics().await.unwrap().tasks_unavailable);
            assert_fails(live.apply(stop("1"), None).await, json!({ "code": "NOT_SUPPORTED" }));
            let asked = s.peer().methods();
            assert!(!asked.iter().any(|m| m.starts_with("thread/backgroundTerminals/")));
            session.close().await.unwrap();
        });
    }
}

#[test]
fn names_a_part_codex_does_not_answer_in_time_and_still_reports_the_rest() {
    local_paused(async {
        let quiet = Rc::new(Cell::new(false));
        let silent = quiet.clone();
        let s = scripted(base().on("hooks/list", move |_, _| (!silent.get()).then(no_hooks)));
        let session = open(&s, |_| {}).await.unwrap();
        quiet.set(true);
        let said = live(&session).diagnostics().await.unwrap();
        assert_eq!(to_value(&said.unavailable), json!(["hooks"]));
        assert_eq!(said.hooks, None);
        assert_eq!(said.models.len(), 2);
        session.close().await.unwrap();
    });
}

#[test]
fn switches_the_model_from_the_next_turn_mid_turn_too_and_puts_an_effort_the_new_model_does_not_take_back_to_its_default()
 {
    local(async {
        let mut listed = models();
        listed["data"].as_array_mut().unwrap().push(json!({
            "model": "gpt-5.5-mini",
            "displayName": "Mini",
            "description": "",
            "hidden": false,
            "supportedReasoningEfforts": [
                { "reasoningEffort": "medium", "description": "" },
                { "reasoningEffort": "high", "description": "" },
            ],
            "defaultReasoningEffort": "medium",
        }));
        let s = scripted(held().with("model/list", listed));
        let session = open(&s, |_| {}).await.unwrap();
        let live = live(&session);
        let peer = s.peer();
        let first = prompt(&session, "one");
        started(&peer, 1).await;
        assert!(live.diagnostics().await.unwrap().turn_running);
        assert_eq!(
            applied(&live, model("gpt-5.5-mini")).await,
            "model switched to gpt-5.5-mini from the next turn; reasoning effort set to its default, medium"
        );
        completed(&peer, "turn_1");
        first.await.unwrap();
        assert_eq!(
            applied(&live, effort("high")).await,
            "reasoning effort switched to high from the next turn"
        );
        let second = prompt(&session, "two");
        started(&peer, 2).await;
        let starts = peer.all("turn/start");
        assert_has(&starts[0]["params"], json!({ "model": "gpt-5.5", "effort": "low" }));
        assert_has(
            &starts[1]["params"],
            json!({ "model": "gpt-5.5-mini", "effort": "high" }),
        );
        assert_eq!(current(&session, "model"), "gpt-5.5-mini");
        completed(&peer, "turn_2");
        second.await.unwrap();
        // a model without efforts leaves the effort to Codex
        applied(&live, model("gpt-5")).await;
        assert_eq!(live.diagnostics().await.unwrap().effort, None);
        session.close().await.unwrap();
    });
}

/// A control of no kind Orrery knows, which the TypeScript also refuses here, is not a
/// [`LiveSessionControl`].
#[test]
fn refuses_a_model_codex_hides_or_does_not_list_an_effort_the_model_does_not_take_and_every_other_control() {
    use orrery_contracts::agents::LivePermissionMode;
    let task = || LiveSessionControl::StopTask {
        task_id: "t1".to_owned(),
    };
    let reconnect = || LiveSessionControl::McpReconnect { server: "m".to_owned() };
    let disable = || LiveSessionControl::McpEnabled {
        server: "m".to_owned(),
        enabled: false,
    };
    let plan = LiveSessionControl::PermissionMode {
        mode: LivePermissionMode::Plan,
    };
    local(async {
        let s = scripted(connected(base()));
        let session = open(&s, |o| o.agent = with_server()).await.unwrap();
        let live = live(&session);
        let sent = s.peer().methods().len();
        for (control, why) in [
            (model("secret"), "does not offer that model"),
            (model("nope"), "does not offer that model"),
            (effort("ultra-x"), "does not take that reasoning effort"),
            (plan, "do not take that control"),
            (task(), "do not take that control"),
            (reconnect(), "do not take that control"),
            (disable(), "do not take that control"),
        ] {
            let refused = failure(live.apply(control, None).await);
            assert_contains(refused.message(), why);
            for quoted in ["secret", "nope", "ultra-x"] {
                assert!(!refused.message().contains(quoted), "{}", refused.message());
            }
        }
        // nothing but reads went to Codex, and the session still runs on what it opened with
        let after: BTreeSet<_> = s.peer().methods().into_iter().skip(sent).collect();
        assert_eq!(after, BTreeSet::from(["model/list".to_owned()]));
        assert_has(
            &diagnostics(&live).await,
            json!({ "model": "gpt-5.5", "effort": "low" }),
        );
        session.close().await.unwrap();
    });
}

#[test]
fn no_control_sends_an_approval_policy_a_reviewer_or_a_sandbox_and_the_next_turn_carries_none() {
    local(async {
        let s = scripted(connected(held()));
        let session = open(&s, |o| o.agent = with_server()).await.unwrap();
        let live = live(&session);
        let peer = s.peer();
        let requests = || peer.received().into_iter().filter(|m| m.get("method").is_some());
        let sent = requests().count();
        applied(&live, model("gpt-5")).await;
        applied(&live, model("gpt-5.5")).await;
        applied(&live, effort("high")).await;
        diagnostics(&live).await;
        let turn = prompt(&session, "go");
        started(&peer, 1).await;
        completed(&peer, "turn_1");
        turn.await.unwrap();
        let after: Vec<_> = requests().skip(sent).collect();
        let methods: BTreeSet<_> = after.iter().map(|m| m["method"].as_str().unwrap()).collect();
        assert_eq!(
            methods,
            BTreeSet::from(["model/list", "hooks/list", "mcpServerStatus/list", "turn/start"])
        );
        for request in after {
            // Policy keys no request after the open may carry.
            for key in [
                "approvalPolicy",
                "approvalsReviewer",
                "sandbox",
                "sandboxPolicy",
                "permissions",
            ] {
                assert!(request["params"].get(key).is_none(), "{request}");
            }
        }
        session.close().await.unwrap();
    });
}

#[test]
fn cleans_what_codex_lists_hooks_by_event_and_source_model_labels_cut_rows_with_bad_ids_left_out() {
    assert_eq!(
        to_value(&codex_live_hooks(&orrery_hook_listed())),
        json!([{ "event": "preToolUse", "source": "sessionFlags", "enabled": true }])
    );
    let odd = json!({ "data": [{ "hooks": [{ "eventName": "x y", "source": "s", "enabled": true }, "junk"] }] });
    assert!(codex_live_hooks(&odd).is_empty());
    let long = format!("A\u{202e}B\n{}", "x".repeat(200));
    let listed = codex_listed_models(&json!({
        "data": [
            { "model": "ok-1", "displayName": long, "description": 3, "supportedReasoningEfforts": [] },
            { "model": "bad id", "displayName": "B" },
            { "model": "ok-1", "displayName": "dup" },
        ],
    }));
    assert_eq!(listed.len(), 1);
    let name = to_value(&listed[0].display_name);
    let name = name.as_str().unwrap();
    assert_eq!(name.encode_utf16().count(), 80);
    assert!(!name.contains(['\u{202e}', '\n']));
    let rows = servers(&[("m", "authenticationRequired"), ("x", "connected")]);
    assert_eq!(
        to_value(&codex_live_mcp_servers(&rows, &["m".to_owned()])),
        json!([{ "name": "m", "status": "needs-auth" }])
    );
}

#[test]
fn changes_nothing_when_the_session_closes_while_a_switch_waits_on_codexs_model_list() {
    local(async {
        let (codex, paused) = pausing(base());
        let s = scripted(codex);
        let session = open(&s, |_| {}).await.unwrap();
        let live = live(&session);
        let peer = s.peer();
        let listed = peer.count("model/list");
        paused.set(true);
        let switched = start(async move { live.apply(model("gpt-5"), None).await });
        until(|| peer.count("model/list") > listed).await;
        let waiting = peer.all("model/list").pop().unwrap();
        let closing = session.clone();
        let closing = start(async move { closing.close().await });
        // Codex answers the list only after the session began to close.
        peer.answer(&waiting, models());
        failure(switched.await);
        closing.await.unwrap();
        assert_eq!(current(&session, "model"), "gpt-5.5");
    });
}

#[test]
fn keeps_a_steps_switches_to_that_step_refused_once_it_let_go_put_back_for_the_next_steps_first_turn() {
    local(async {
        let (codex, paused) = pausing(held());
        let s = scripted(codex);
        let session = open(&s, |_| {}).await.unwrap();
        let live = live(&session);
        let peer = s.peer();
        let turn = async || {
            let n = peer.count("turn/start") + 1;
            let turn = prompt(&session, "go");
            started(&peer, n).await;
            completed(&peer, &format!("turn_{n}"));
            turn.await.unwrap();
            peer.all("turn/start").pop().unwrap()["params"].clone()
        };

        // Step A switches model and effort; its own next turn runs on them.
        let held_a = Rc::new(Cell::new(true));
        let scope_a = LiveControlScope {
            held: {
                let held_a = held_a.clone();
                Rc::new(move || held_a.get())
            },
        };
        let checkpoint_a = live.checkpoint().unwrap();
        live.apply(model("gpt-5.5"), Some(scope_a.clone())).await.unwrap();
        live.apply(effort("high"), Some(scope_a.clone())).await.unwrap();
        assert_has(&turn().await, json!({ "model": "gpt-5.5", "effort": "high" }));
        // A begins to let go while a switch is still reading the model list: it changes nothing.
        let listed = peer.count("model/list");
        paused.set(true);
        let late = live.clone();
        let late = start(async move { late.apply(model("gpt-5"), Some(scope_a)).await });
        until(|| peer.count("model/list") > listed).await;
        held_a.set(false);
        peer.answer(&peer.all("model/list").pop().unwrap(), models());
        assert_fails(late.await, json!({ "code": "RUN_STATE" }));
        paused.set(false);
        // A's switches are put back, and said so; step B's first turn runs on the session's own settings.
        assert_eq!(
            to_value(&checkpoint_a.restore().await.unwrap()),
            json!([{ "kind": "effort", "record": "reasoning effort put back to low for the next step" }])
        );
        assert_has(&turn().await, json!({ "model": "gpt-5.5", "effort": "low" }));
        assert!(checkpoint_a.restore().await.unwrap().is_empty());
        session.close().await.unwrap();
    });
}

#[test]
fn puts_a_model_switch_back_too_with_the_effort_the_new_model_forced() {
    local(async {
        let lines = Lines::new();
        let s = scripted(base());
        let session = open(&s, |o| o.logger = Some(lines.clone())).await.unwrap();
        let live = live(&session);
        let checkpoint = live.checkpoint().unwrap();
        applied(&live, model("gpt-5")).await;
        assert_eq!(live.diagnostics().await.unwrap().effort, None);
        assert_eq!(
            to_value(&checkpoint.restore().await.unwrap()),
            json!([
                { "kind": "model", "record": "model put back to gpt-5.5 for the next step" },
                { "kind": "effort", "record": "reasoning effort put back to low for the next step" },
            ])
        );
        assert_has(
            &diagnostics(&live).await,
            json!({ "model": "gpt-5.5", "effort": "low" }),
        );
        assert_eq!(current(&session, "reasoning_effort"), "low");
        // An effort put back to Codex's own default is said to be none.
        let checkpoint = {
            applied(&live, model("gpt-5")).await;
            live.checkpoint().unwrap()
        };
        applied(&live, model("gpt-5.5")).await;
        lines.take();
        checkpoint.restore().await.unwrap();
        let said: Vec<_> = lines
            .take()
            .into_iter()
            .map(|line| Value::Object(line.fields))
            .collect();
        let from = json!({ "agent": "codex", "host": "local" });
        assert_eq!(said, [merged(from, json!({ "model": "gpt-5", "effort": null }))]);
        session.close().await.unwrap();
    });
}

#[test]
fn refuses_the_controls_of_a_closed_session() {
    local(async {
        let s = scripted(base());
        let session = open(&s, |_| {}).await.unwrap();
        session.close().await.unwrap();
        let live = live(&session);
        assert_fails(live.diagnostics().await, json!({ "code": "RUN_STATE" }));
        assert_fails(live.apply(model("gpt-5"), None).await, json!({ "code": "RUN_STATE" }));
    });
}
