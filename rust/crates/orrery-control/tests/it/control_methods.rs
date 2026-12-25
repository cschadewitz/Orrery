//! From packages/daemon/test/control-methods.test.ts: the control methods over a run that is parked at
//! a gate, and the agent methods. The control, config and agent models are called as their methods call
//! them. `hello` and the subscriptions are the server's.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, OrreryError, Promise, Result, json};
use orrery_config::config_model::{ConfigModel, ConfigModelOptions};
use orrery_control::control::{AnswerCall, ControlModel, ControlModelOptions};
use orrery_engine::executors::builtin_executors;
use orrery_js::json::from_value;
use orrery_model::*;
use orrery_protocol::*;
use orrery_run::human_input::PausingHumanInput;
use orrery_run::orchestrator::{Orchestrator, OrchestratorControl, StartRunOptions, run_lease_resource};
use orrery_schema::Parse;
use orrery_store::{LeaseRequest, Stores, memory_stores};
use orrery_sys::fs::LinkKind;
use orrery_sys::fs::sync::symlink;
use orrery_testkit::{TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::support::agent::Agent;
use crate::support::agents::{Agents, HANDSHAKE_MS};
use crate::support::continuations::{Work, directory, orchestrator};
use crate::support::people::{People, Responder};
use crate::support::refusal;
use crate::support::runs::{Runs, of_type, options, workflow};
use crate::support::runtime::{control, control_options, runtime};
use crate::support::seam::Latch;
use crate::support::stores::Watched;

const GATED: &str = "
id: gated
name: gated
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: \"Ship it?\", options: [ship, hold] }
  shipped: { type: end }
  held: { type: end, outcome: failure }
edges:
  - { from: s, to: gate }
  - { from: gate, to: shipped, when: \"choice == 'ship'\" }
  - { from: gate, to: held }
";

const TALKY: &str = "
id: talky
name: talky
start: s
nodes:
  s: { type: start }
  work: { type: agent, agent: builder, prompt: \"say something\" }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: e }]
";

struct Harness {
    stores: Stores,
    orchestrator: Rc<Runs>,
    control: ControlModel,
}

fn harness() -> Harness {
    harness_with(Agent::new(async |_| Ok(())))
}

fn harness_with(agent: Rc<Agent>) -> Harness {
    let stores = memory_stores(None);
    let mut options = options(stores.clone(), [workflow(GATED), workflow(TALKY)]);
    let executors = builtin_executors();
    executors.register(agent);
    options.executors = Some(Rc::new(executors));
    // The daemon's port: every gate parks to the log rather than being held open in memory.
    options.human_input = Some(Rc::new(PausingHumanInput));
    let orchestrator = Runs::new(options);
    Harness {
        control: control(orchestrator.clone()),
        stores,
        orchestrator,
    }
}

/// A run of `gated`, driven until it parks at the gate, with the id of the open question.
struct Parked {
    h: Harness,
    run_id: String,
    request_id: String,
}

async fn parked() -> Parked {
    let h = harness();
    let run_id = h.orchestrator.start("gated", None).await.unwrap();
    let state = h.orchestrator.run(&run_id).await.unwrap();
    assert_eq!(state.run.status, RunStatus::Paused);
    let pending = h.orchestrator.pending_inputs(Some(&run_id), None).await.unwrap();
    assert_eq!(pending.len(), 1);
    Parked {
        h,
        run_id,
        request_id: pending[0].id.clone(),
    }
}

impl Parked {
    async fn answer(&self, option: &str) -> Result<InputsAnswerResult> {
        self.answer_noting(option, None).await
    }

    async fn answer_noting(&self, option: &str, note: Option<&str>) -> Result<InputsAnswerResult> {
        let params = InputsAnswerParams {
            note: note.map(str::to_owned),
            ..InputsAnswerParams::new(self.request_id.clone(), option.to_owned())
        };
        self.h.control.answer_input(params, AnswerCall::default()).await
    }

    async fn pending(&self) -> usize {
        let pending = self.h.orchestrator.pending_inputs(Some(&self.run_id), None);
        pending.await.unwrap().len()
    }

    async fn state(&self) -> RunState {
        self.h.orchestrator.get_state(&self.run_id).await.unwrap()
    }
}

#[test]
fn accepts_one_conflicting_concurrent_answer_and_resumes_only_that_choice() {
    local(async {
        let p = parked().await;
        // Both answers must reach the atomic acceptance boundary after observing the same open
        // request: release them only after both have passed the daemon's validation.
        let (arrivals, together) = (Rc::new(Cell::new(0)), Latch::new());
        let (arrived, release) = (arrivals.clone(), together.clone());
        p.h.orchestrator.answered.always(move |_, accept| {
            arrived.set(arrived.get() + 1);
            if arrived.get() == 2 {
                release.release();
            }
            let release = release.clone();
            async move {
                release.wait().await;
                accept.await
            }
        });
        let (hold, ship) = tokio::join!(p.answer("hold"), p.answer("ship"));
        assert_eq!(arrivals.get(), 2);
        let accepted: Vec<_> = [hold, ship].into_iter().flatten().collect();
        assert_eq!(accepted.len(), 1);
        let answer = accepted[0].answer.as_str();
        let events = p.h.orchestrator.log(&p.run_id).await;
        let answers = of_type(&events, "human.answered");
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0]["payload"]["answer"], json!(answer));
        assert_eq!(of_type(&events, "run.completed").len(), 1);
        let state = p.state().await;
        let (outcome, node) = match answer {
            "ship" => (RunOutcome::Success, "shipped"),
            _ => (RunOutcome::Failure, "held"),
        };
        assert_eq!(state.run.outcome, Some(outcome));
        let ends = state.steps.values().map(|step| step.node_id.as_str());
        let ends: Vec<_> = ends.filter(|node| ["held", "shipped"].contains(node)).collect();
        assert_eq!(ends, [node]);
        assert_eq!(p.pending().await, 0);
    });
}

#[test]
fn answers_a_parked_gate_and_the_run_runs_on_to_its_end() {
    local(async {
        let p = parked().await;
        let answered = p.answer("ship").await.unwrap();
        assert_includes(
            &answered,
            json!({ "requestId": p.request_id, "runId": p.run_id, "answer": "ship" }),
        );
        // The call returns once the run has stopped again, so this is a settled status.
        assert_eq!(answered.run.unwrap().status, DisplayStatus::Succeeded);
        assert_eq!(p.state().await.run.status, RunStatus::Completed);
        assert_eq!(p.pending().await, 0);
    });
}

#[test]
fn records_the_note_on_human_answered_where_the_run_keeps_it() {
    local(async {
        let p = parked().await;
        let note = "the staging soak is still red";
        p.answer_noting("hold", Some(note)).await.unwrap();
        // In the run's log, not the daemon's: until #238 this note reached whichever terminal the
        // daemon was logging to and nothing that outlived the run.
        let answered = of_type(&p.h.orchestrator.log(&p.run_id).await, "human.answered");
        assert_includes(&answered[0]["payload"], json!({ "answer": "hold", "note": note }));
    });
}

#[test]
fn refuses_an_option_the_question_does_not_offer_and_names_the_ones_it_does() {
    local(async {
        let p = parked().await;
        let refused = refusal(p.answer("maybe").await);
        assert_eq!(refused.code, "INPUT_OPTION_UNKNOWN");
        assert_includes(&refused.details, json!({ "options": ["ship", "hold"] }));
    });
}

#[test]
fn tells_a_second_answer_that_the_question_is_already_settled() {
    local(async {
        let p = parked().await;
        p.answer("ship").await.unwrap();
        // Two people looking at the same attention list is the ordinary case, not the odd one: the
        // second one has to be told what happened, not handed a generic RUN_STATE.
        let again = refusal(p.answer("hold").await);
        assert_eq!(again.code, "INPUT_ANSWERED");
        assert!(again.message.contains("ship"), "{}", again.message);
    });
}

#[test]
fn refuses_a_run_another_live_process_is_interpreting_and_says_where_it_is() {
    local(async {
        let p = parked().await;
        // A lease held by somebody else, freshly renewed: a live interpreter, not a lapsed one.
        let lease = LeaseRequest {
            resource: run_lease_resource(&p.run_id),
            holder: "some-other-process".to_owned(),
            ttl_ms: Some(60_000),
            note: None,
        };
        p.h.stores.leases.acquire(lease).await.unwrap();
        let refused = refusal(p.answer("ship").await);
        assert_eq!(refused.code, "RUN_LEASED_ELSEWHERE");
        // The holder's pid and host, because "do it over there" is only useful with a there.
        let details = refused.details.unwrap();
        assert_includes(&details, json!({ "runId": p.run_id, "holder": "some-other-process" }));
        assert!(details["pid"].is_number());
        assert!(details["host"].is_string());
        // Refused without writing: the answer is still open for the process that holds the lease.
        assert_eq!(p.pending().await, 1);
    });
}

#[test]
fn cancels_a_run_that_this_daemon_is_interpreting_itself() {
    local(async {
        let (working, finish) = (Latch::new(), Latch::new());
        let (reached, go) = (working.clone(), finish.clone());
        let h = harness_with(Agent::new(move |_| {
            let (reached, go) = (reached.clone(), go.clone());
            async move {
                reached.release();
                go.wait().await;
                Ok(())
            }
        }));
        let run_id = h.orchestrator.start("talky", None).await.unwrap();
        let (orchestrator, driven) = (h.orchestrator.clone(), run_id.clone());
        let driving = Promise::spawn(async move { orchestrator.run(&driven).await });
        working.wait().await;
        let held = h.orchestrator.list_leases().await.unwrap().remove(0);
        assert_eq!((&held.run_id, held.lapsed), (&run_id, false));
        assert_eq!(held.lease.holder, h.orchestrator.lease_holder());
        let params = RunsCancelParams::parse(&json!({ "runId": run_id })).unwrap();
        h.control.cancel_run(params, None, None).await.unwrap();
        finish.release();
        assert_eq!(driving.await.unwrap().run.status, RunStatus::Cancelled);
    });
}

/// Why no standing rule is saved for a live permission ask whose log holds this as its tool call.
async fn refused_always(tool_call: Json, decision: &str) -> ProtocolError {
    let (h, people) = (harness(), People::new());
    let live = runtime(h.orchestrator.clone(), &people);
    h.orchestrator.engine.live_input.set(Some(live.clone()));
    let run_id = h.orchestrator.start("talky", None).await.unwrap();
    let events = [
        json!({ "type": "step.scheduled", "payload": {
            "stepRunId": "step", "nodeId": "work", "nodeType": "agent", "attempt": 1,
        } }),
        json!({ "type": "agent.session.opened", "payload": {
            "stepRunId": "step", "sessionId": "session", "agentId": "builder", "hostId": "local", "cwd": "/w",
        } }),
        json!({ "type": "human.requested", "payload": {
            "stepRunId": "step", "requestId": "ask", "kind": "permission", "question": "Allow?",
            "options": [
                { "id": "allow", "label": "Allow" },
                { "id": "deny", "label": "Deny", "destructive": true },
            ],
            "context": { "toolCall": tool_call },
        } }),
    ];
    for mut event in events {
        event["runId"] = json!(run_id);
        h.stores.events.append(from_value(event).unwrap()).await.unwrap();
    }
    let control = ControlModel::new(ControlModelOptions {
        permissions_file: Some(people.dir.join("permissions.json").to_string_lossy().into_owned()),
        ..control_options(h.orchestrator.clone())
    });
    let params = json!({
        "requestId": "ask",
        "optionId": decision,
        "always": { "decision": decision },
        "live": {
            "runId": run_id, "stepRunId": "step", "requestId": "ask", "instanceId": "boot",
            "sessionId": "session", "turnId": "turn", "invocationId": "invocation",
        },
    });
    let call = AnswerCall {
        authority: Some(Responder::new(MutationActor::new("alice".to_owned()))),
        ..AnswerCall::default()
    };
    let params = InputsAnswerParams::parse(&params).unwrap();
    let refused = refusal(control.answer_input(params, call).await);
    live.close();
    assert_eq!(refused.code, "NOT_SUPPORTED", "{}", refused.message);
    refused
}

#[test]
fn takes_a_list_for_a_tool_call_without_any_fields_when_it_is_answered_for_always() {
    local(async {
        for decision in ["allow", "deny"] {
            for call in [json!([]), json!([{ "kind": "edit", "title": "Edit a.ts" }]), json!({})] {
                let refused = refused_always(call.clone(), decision).await;
                assert_eq!(
                    refused.message,
                    "no standing rule can be saved for 'ask': a other call with no location and no title; answer it \
                     once instead",
                    "{call}"
                );
            }
            for nothing in [json!(null), json!("Edit a.ts"), json!(1)] {
                let refused = refused_always(nothing.clone(), decision).await;
                assert_eq!(
                    refused.message, "'ask' recorded no tool call: there is nothing to derive a rule from",
                    "{nothing}"
                );
            }
        }
    });
}

#[test]
fn writes_the_config_while_a_run_is_parked_mid_flight_and_disturbs_neither() {
    local(async {
        let p = parked().await;
        let dir = TempWorkspace::new();
        let file = dir.write("orrery.config.yaml", "version: 1\nstoreDir: .orrery\n");
        let config = ConfigModel::new(ConfigModelOptions {
            config_dir: directory(&dir),
            config_file: Some(file.to_string_lossy().into_owned()),
            ..ConfigModelOptions::default()
        });
        let before = p.h.orchestrator.log(&p.run_id).await;
        let read = config.read(ConfigDocument::Config).await.unwrap();
        let written = json!({
            "document": "config",
            "expectedRevision": read.revision,
            "patch": [{ "path": "storeDir", "value": ".elsewhere" }],
        });
        let written = ConfigSetParams::parse(&written).unwrap();
        config.set(written, None, None).await.unwrap();
        // `config.set` takes no lease, appends no event and touches no run: editing the config while a
        // run is in flight is a safe thing to do rather than a race (#160's lease story is about who
        // may *interpret* a run).
        assert_eq!(p.h.orchestrator.log(&p.run_id).await.len(), before.len());
        assert_eq!(p.state().await.run.status, RunStatus::Paused);
        assert_eq!(p.pending().await, 1);
        // And the run still answers and finishes afterwards, under the config it booted with: nothing
        // here reloads the orchestrator, by design.
        p.answer("ship").await.unwrap();
        assert_eq!(p.state().await.run.status, RunStatus::Completed);
    });
}

/// The engine raises `RUN_LEASED` from inside `run` and `resume`, not only from the check the daemon
/// makes first: another process can take the lease in the window after that check, and an operator can
/// take it *away* mid-run (#267). An orchestrator that refuses to drive stands in for that window: what
/// is under test is the translation, not the race.
#[test]
fn maps_the_engines_run_leased_onto_starting_and_resuming_as_cancelling_already_did() {
    local(async {
        let p = parked().await;
        let boom = async |run_id: String, _| {
            let message = format!("the lease on run {run_id} was taken away while it was being interpreted here");
            Err(OrreryError::new(ErrorCode::RunLeased, message)
                .with_details(json!({ "runId": run_id, "holder": "some-other-process" })))
        };
        p.h.orchestrator.driven.always(boom);
        p.h.orchestrator.resumed.always(boom);
        let resume = RunsResumeParams {
            run_id: p.run_id.clone(),
        };
        let start = RunsStartParams::parse(&json!({ "workflowId": "talky" })).unwrap();
        for refused in [
            refusal(p.h.control.resume_run(resume, None).await),
            refusal(p.h.control.start_run(start, None, None).await),
        ] {
            // Not INTERNAL: a screen branches on this code to say "another process is driving it".
            assert_eq!(refused.code, "RUN_LEASED_ELSEWHERE");
            let details = refused.details.unwrap();
            assert_eq!(details["holder"], json!("some-other-process"));
            // And the run id is on it either way, including for the run `runs.start` had just made.
            assert!(details["runId"].is_string());
        }
    });
}

#[test]
fn starts_a_workflow_with_vars_and_writes_no_request_or_work_item_document() {
    local(async {
        let h = harness();
        let at = "2026-01-01T00:00:00.000Z";
        let request = json!({
            "id": "req-existing", "title": "An existing request", "body": "", "createdAt": at, "updatedAt": at,
        });
        let request = Request::parse(&request).unwrap();
        let item = json!({
            "id": "wi-existing", "requestId": "req-existing", "slug": "say-something", "title": "Say something",
            "createdAt": at, "updatedAt": at,
        });
        let item = WorkItem::parse(&item).unwrap();
        h.stores.requests.put(request.clone()).await.unwrap();
        h.stores.work_items.put(item.clone()).await.unwrap();
        let start = json!({
            "workflowId": "talky", "vars": { "who": "nobody" }, "requestId": request.id, "workItemId": item.id,
        });
        let start = RunsStartParams::parse(&start).unwrap();
        let started = h.control.start_run(start, None, None).await.unwrap();
        assert_eq!(started.run.status, DisplayStatus::Succeeded);
        assert_eq!(started.run.request_id, Some(request.id.clone()));
        // A raw workflow may reference existing context, but creates no Request or work item (#196).
        // Missing work-item context is refused rather than silently becoming an unspecified task.
        assert_eq!(h.stores.requests.list().await.unwrap(), [request]);
        assert_eq!(h.stores.work_items.list().await.unwrap(), std::slice::from_ref(&item));
        assert_eq!(started.run.name, item.title);
    });
}

#[test]
fn reports_session_slots_no_caps_by_default_and_real_counts() {
    local(async {
        let listed = Agents::new().list().await;
        assert_eq!(
            listed["sessionSlots"],
            json!({
                "limits": { "agents": {}, "hosts": {} },
                "inUse": { "total": 0, "agents": {}, "hosts": {} },
                "queued": 0,
                "teardownUnconfirmed": 0,
            })
        );
    });
}

fn rows(listed: &Json, columns: &[&str]) -> Json {
    let rows = listed["agents"].as_array().unwrap().iter();
    rows.map(|row| columns.iter().map(|column| row[*column].clone()).collect::<Json>())
        .collect()
}

#[test]
fn reports_a_configured_agent_nothing_has_contacted_as_unknown_not_as_a_default() {
    local(async {
        let listed = Agents::new().list().await;
        assert_eq!(
            rows(&listed, &["id", "state"]),
            json!([["builder", "unknown"], ["reviewer", "unknown"], ["remote", "unknown"]])
        );
        let first = &listed["agents"][0];
        assert_includes(
            first,
            json!({ "hostId": "local", "roles": ["build"], "consecutiveFailures": 0 }),
        );
        // Health does not survive a restart and must not pretend to: nothing is invented here.
        assert_eq!(first.get("lastHandshakeAt"), None);
        assert_eq!(first.get("lastSeenAt"), None);
    });
}

#[test]
fn says_when_a_local_agents_command_is_not_there_and_only_then() {
    local(async {
        let agents = Agents::new();
        let here = std::env::current_exe().unwrap();
        for (id, command, host) in [
            ("on-path", "sh", "local"),
            ("absolute", here.to_str().unwrap(), "local"),
            ("gone", "/nonexistent/orrery-agent-1200", "local"),
            ("nowhere", "orrery-agent-1200-not-on-path", "local"),
            ("relative", "./bin/agent", "local"),
            ("far", "/nonexistent/orrery-agent-1200", "build-box"),
        ] {
            agents.add(json!({ "id": id, "command": command, "hostId": host }));
        }
        let missing = async |id: &str| agents.row(id).await["commandMissing"].clone();
        assert_eq!(missing("on-path").await, Json::Null);
        assert_eq!(missing("absolute").await, Json::Null);
        assert_eq!(missing("gone").await, json!(true));
        assert_eq!(missing("nowhere").await, json!(true));
        // A relative path resolves against a run's workspace, and a remote host is the handshake's.
        assert_eq!(missing("relative").await, Json::Null);
        assert_eq!(missing("far").await, Json::Null);
        // Health is still what it was: nothing has been asked (#1200).
        assert_eq!(agents.row("gone").await["state"], json!("unknown"));
    });
}

#[test]
fn says_what_each_agent_is_never_its_arguments_or_environment() {
    local(async {
        let agents = Agents::new();
        agents.add(json!({
            "id": "named",
            "name": "Claude Code",
            "command": "/opt/acp/claude-agent-acp",
            "args": ["--secret-flag-1369"],
            "env": { "TOKEN_1369": "value-1369" },
            "defaultModel": "opus",
            "models": [{ "id": "opus", "name": "Opus" }],
            "hostId": "local",
        }));
        agents.add(json!({ "id": "own", "command": "./bin/agent", "hostId": "local" }));
        agents.add(json!({
            "id": "delegate", "type": "orrery-daemon", "profile": "far", "workflow": "build", "hostId": "local",
        }));
        assert_includes(
            &agents.row("named").await,
            json!({
                "name": "Claude Code",
                "kind": "claude",
                "command": "/opt/acp/claude-agent-acp",
                "defaultModel": "opus",
            }),
        );
        let own = agents.row("own").await;
        assert_includes(&own, json!({ "kind": "custom", "command": "./bin/agent" }));
        assert_eq!(own.get("name"), None);
        assert_eq!(own.get("defaultModel"), None);
        let delegate = agents.row("delegate").await;
        assert_eq!(delegate["kind"], json!("orrery-daemon"));
        assert_eq!(delegate.get("command"), None);
        let wire = orrery_js::json::stringify(&agents.list().await);
        for private in ["--secret-flag-1369", "TOKEN_1369", "value-1369"] {
            assert!(!wire.contains(private));
        }
    });
}

#[cfg(unix)]
#[test]
fn leaves_a_command_it_could_not_look_at_unknown_rather_than_missing() {
    local(async {
        // A symlink loop: a stat fails with ELOOP, not ENOENT, so nothing is certain about it (#1200).
        let dir = TempWorkspace::new();
        for (target, path) in [("b", "a"), ("a", "b")] {
            symlink(dir.join(target), dir.join(path), LinkKind::File).unwrap();
        }
        let agents = Agents::new();
        agents.add(json!({ "id": "looped", "command": dir.join("a"), "hostId": "local" }));
        agents.add(json!({
            "id": "looped-on-path", "command": "a", "env": { "PATH": dir.path() }, "hostId": "local",
        }));
        for id in ["looped", "looped-on-path"] {
            assert_eq!(agents.row(id).await.get("commandMissing"), None, "{id}");
        }
    });
}

#[test]
fn says_which_transport_each_agents_host_uses_and_says_nothing_when_the_host_has_gone() {
    local(async {
        let agents = Agents::new();
        // `hostType` is the host spec's, not the agent's (protocol 1.5): two agents on `local` and one
        // over ssh, which is what lets the surface group by host and say how it is reached without
        // reading the config itself (ADR 0008).
        assert_eq!(
            rows(&agents.list().await, &["id", "hostId", "hostType"]),
            json!([
                ["builder", "local", "local"],
                ["reviewer", "local", "local"],
                ["remote", "build-box", "ssh"],
            ])
        );
        // A config edit that takes the host out from under an agent: the agent keeps its health and
        // loses its transport, rather than being told it is local (RULES.md rule 12).
        agents.add(json!({ "id": "orphan", "command": "q", "hostId": "gone" }));
        let orphan = agents.row("orphan").await;
        assert_eq!(orphan["hostId"], json!("gone"));
        assert_eq!(orphan.get("hostType"), None);
    });
}

/// What a subscription is told of the change is the server's: here it is the change it is told of.
#[test]
fn pings_an_agent_records_the_handshake_and_tells_of_the_change() {
    local(async {
        let agents = Agents::new();
        let changes: Rc<RefCell<Vec<Json>>> = Rc::default();
        let seen = changes.clone();
        let _listening = agents.model.on_change(move |change| {
            seen.borrow_mut().push(orrery_js::json::to_value(&change.agent));
        });
        let ping = agents.ping(json!({ "agentId": "builder" })).await;
        assert_eq!(ping["ok"], json!(true));
        assert_includes(
            &ping["agent"],
            json!({ "id": "builder", "state": "ok", "roundTripMs": HANDSHAKE_MS }),
        );
        let changes = changes.borrow();
        assert_eq!(changes.len(), 1);
        assert_includes(
            &changes[0],
            json!({ "id": "builder", "state": "ok", "hostType": "local" }),
        );
    });
}

#[test]
fn does_not_start_an_agent_that_uses_a_secret_reference_and_leaves_its_health_alone() {
    local(async {
        let agents = Agents::new();
        agents.add(json!({
            "id": "secretive", "command": "q", "hostId": "local", "env": { "T": { "secret": "token" } },
        }));
        let ping = agents.ping(json!({ "agentId": "secretive" })).await;
        assert_includes(
            &ping,
            json!({
                "ok": false,
                "error": { "code": "CONFIG_INVALID" },
                "agent": { "id": "secretive", "state": "unknown" },
            }),
        );
        // #336
        let message = ping["error"]["message"].as_str().unwrap();
        let (_, after) = message.split_once("secret references ('token')").unwrap();
        assert!(after.contains("not started"), "{message}");
    });
}

fn models(advertised: &[(&str, &str)]) -> Json {
    let models = advertised.iter();
    models
        .map(|(value, name)| json!({ "value": value, "name": name }))
        .collect()
}

#[test]
fn returns_the_agents_own_models_only_when_asked_and_closes_the_session() {
    local(async {
        let agents = Agents::new();
        agents.sessions.models.replace(vec![
            ("builder", models(&[("opus", "Opus"), ("sonnet", "Sonnet")])),
            ("reviewer", models(&[("haiku", "Haiku")])),
        ]);
        let ping = agents
            .ping(json!({ "agentId": "builder", "includeModels": true }))
            .await;
        assert_eq!(ping["ok"], json!(true));
        assert_eq!(
            ping["models"],
            json!([{ "id": "opus", "name": "Opus" }, { "id": "sonnet", "name": "Sonnet" }])
        );
        assert_eq!(*agents.sessions.closed.borrow(), ["builder"]);
        let other = agents
            .ping(json!({ "agentId": "reviewer", "includeModels": true }))
            .await;
        assert_eq!(other["models"], json!([{ "id": "haiku", "name": "Haiku" }]));
    });
}

#[test]
fn leaves_the_old_ping_unchanged_no_models_without_the_flag_even_when_advertised() {
    local(async {
        let agents = Agents::new();
        let advertised = vec![("builder", models(&[("opus", "Opus")]))];
        agents.sessions.models.replace(advertised);
        for params in [
            json!({ "agentId": "builder" }),
            json!({ "agentId": "builder", "includeModels": false }),
        ] {
            let ping = agents.ping(params).await;
            assert_eq!(ping.get("models"), None);
            assert_eq!(ping["ok"], json!(true));
        }
    });
}

#[test]
fn answers_an_empty_list_when_the_agent_offers_no_models() {
    local(async {
        let ping = json!({ "agentId": "builder", "includeModels": true });
        let ping = Agents::new().ping(ping).await;
        assert_eq!(ping["ok"], json!(true));
        assert_eq!(ping["models"], json!([]));
    });
}

#[test]
fn does_not_invent_models_when_the_handshake_fails() {
    local(async {
        let agents = Agents::new();
        agents
            .sessions
            .fails
            .replace(Some(OrreryError::plain("spawn x ENOENT")));
        let ping = agents
            .ping(json!({ "agentId": "builder", "includeModels": true }))
            .await;
        assert_eq!(ping["ok"], json!(false));
        assert!(ping.get("models").is_none_or(|models| *models == json!([])));
    });
}

const WORK_THEN_GATE: &str = "
id: work
name: work
start: s
nodes:
  s: { type: start }
  work: { type: 'custom:work' }
  gate: { type: gate, question: Go?, options: [go] }
  e: { type: end }
edges: [{ from: s, to: work }, { from: work, to: gate }, { from: gate, to: e }]
";

/// Not in the TypeScript, whose state of a run that is driven here is the live one: it goes on changing
/// while the leases are read.
#[test]
fn says_that_a_run_is_parked_which_parked_while_its_lease_was_read() {
    local(async {
        let stores = Watched::over(memory_stores(None));
        let work = Work::new(Rc::default());
        let runs = orchestrator(&stores.stores, WORK_THEN_GATE, work.executors());
        let start = StartRunOptions {
            workflow_id: Some("work".to_owned()),
            ..StartRunOptions::default()
        };
        let run_id = runs.start_run(start, None).await.unwrap();
        let driven = Promise::spawn({
            let (runs, run_id) = (runs.clone(), run_id.clone());
            async move {
                runs.run(&run_id)
                    .await
                    .map(drop)
                    .map_err(|error| error.message().to_owned())
            }
        });
        work.entered.wait().await;
        let state = runs.get_state(&run_id).await.unwrap();
        let step = state
            .steps
            .values()
            .find(|step| step.node_id == "work")
            .unwrap()
            .id
            .clone();
        let control = control(runs.clone());
        let reason = async || control.session_absence(&run_id, &step).await.unwrap().reason;
        assert_eq!(reason().await, SessionNotDeliverableReason::NoLiveSession);

        let finish = work.finish.clone();
        stores.leases.list.once(move |(), list| {
            let (finish, driven) = (finish.clone(), driven.clone());
            async move {
                let leases = list.await;
                finish.release();
                driven.await.unwrap();
                leases
            }
        });
        assert_eq!(reason().await, SessionNotDeliverableReason::Parked);
    });
}
