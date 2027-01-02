//! `hooks-serve-1950.test.ts` (docs/hooks.md "What `orrery serve` wires"), over what `serve` composes
//! rather than over a daemon that drives an agent: every hook is the daemon's own, from its
//! configuration, trusted through the owner's acts, and run by the real runner.
//!
//! - `notify`: a command hook on `run.finished` that appends the envelope it was given to a file;
//! - `sink`: an `http` observe hook on `run.finished` to a local sink, signed with a secret;
//! - `admit` and `guard`: command hooks that answer `block` at `run.admit` and `deny` at `tool.pre`.
//!
//! What must hold, on every host:
//!
//! - the http delivery is signed, under its `Orrery-Delivery` id, and journaled `succeeded`;
//! - `notify` runs once and succeeds only where its end is `verified` (the pid namespace); in a cgroup
//!   leaf it runs once and ends `completion-unverified`; with no containment it never starts
//!   (`refused`);
//! - a restart recovers the journal and delivers nothing twice;
//! - `hooks.test` (#1944) runs `notify` against the run's recorded `run.finished` through the same
//!   containment as a delivery, and leaves the hook journal and effect outbox byte-identical;
//! - a gate that cannot find the run it is asked about, or cannot verify its hook, is a deny;
//! - with the flag off, nothing of hooks is made.

use std::rc::Rc;

use async_trait::async_trait;
use orrery_base::{AbortSignal, ErrorCode, Json, LogLevel, OrreryError, Result, json, system_clock};
use orrery_contracts::agents::model::PermissionBasis;
use orrery_contracts::agents::tool_hooks::{
    ToolHookCall, ToolHookDecision, ToolHookEntry, ToolHookStricter, ToolHooks as _, ToolPreDecision, ToolPreQuery,
};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_core::hooks::HookDecisionValue;
use orrery_daemon::hook_trust_serve::daemon_hook_trust;
use orrery_engine::orchestrator::ToolHookSessionScope;
use orrery_hooks::hook_runner::{HookContainmentRefusal, HookContainmentRefusalCode};
use orrery_hooks::lifecycle::{
    GateVerdict, LifecycleEventIds, LifecycleRegistry, PluginGate, PluginGateOptions, RawLifecycleEvent, gate_event,
};
use orrery_model::{AgentSpec, HookEventName, PermissionPolicy, StepRun};
use orrery_protocol::{HookTestRecorded, HooksTestParams};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_run::run_context::{RunContext, RunContextDeps};
use orrery_testkit::{FakeSession, Lines, local, settle, until};

use crate::daemon::{Daemon, HOOK_FILES, HOOKS, Host, Route, SIGNING};
use crate::session_roots::options;

/// `test` in this host's own containment, and where there is none.
fn in_each_containment(test: impl AsyncFn(Host)) {
    local(async {
        test(Host::new().await).await;
        let refusal = HookContainmentRefusal {
            code: HookContainmentRefusalCode::Unavailable,
            message: "none".to_owned(),
        };
        let mut host = Host::new().await;
        host.containment = Err(refusal);
        test(host).await;
    });
}

/// To test `notify` on what run `run-1` recorded at `seq`.
fn notify_on(seq: i64) -> HooksTestParams {
    let recorded = HookTestRecorded {
        index: Some(0),
        ..HookTestRecorded::new("run-1".to_owned(), seq)
    };
    HooksTestParams {
        recorded: Some(recorded),
        ..HooksTestParams::new("daemon/notify".to_owned())
    }
}

#[test]
fn the_hooks_of_a_finished_run_fire_once_and_a_restart_repeats_nothing() {
    in_each_containment(async |host| {
        let daemon = host.start().await;
        daemon.trust_all().await;
        daemon.run_to_end("run-1").await;

        let [notify, sent] = daemon.settled("run-1").await;
        assert_eq!((&*notify.hook_ref, &*sent.hook_ref), ("daemon/notify", "daemon/sink"));
        assert_eq!(notify.event.as_str(), "run.finished");
        let ended = (notify.state.as_str(), notify.reason_code.as_deref());
        let notified = host.notified();
        match host.route() {
            Route::Verified => {
                assert_eq!(ended, ("succeeded", None));
                assert_eq!(notify.completion.unwrap().as_str(), "verified");
                assert_eq!(notified.len(), 1);
                assert_eq!(notified[0]["event"], json!("run.finished"));
                assert_eq!(notified[0]["hookId"], json!("notify"));
                assert_eq!(notified[0]["deliveryId"], json!(notify.delivery_id));
                assert_eq!(notified[0]["run"]["id"], json!("run-1"));
            }
            // It ran once, and its end is only observed, so it is not counted or retried.
            Route::Observed => {
                assert_eq!(ended, ("failed", Some("completion-unverified")));
                assert_eq!(notified.len(), 1);
            }
            Route::Refused => {
                assert_eq!(ended, ("failed", Some("refused")));
                assert!(notified.is_empty());
            }
        }
        if host.route() != Route::Refused {
            assert_eq!(notify.attempts, 1);
        }

        // Signed, under its delivery id, journaled succeeded with one outcome in the outbox.
        assert_eq!((sent.state.as_str(), sent.attempts), ("succeeded", 1));
        let requests = host.sink.received();
        let [request] = &requests[..] else {
            panic!("{} requests", requests.len());
        };
        let envelope = request.envelope();
        assert_eq!(envelope["event"], json!("run.finished"));
        assert_eq!(envelope["deliveryId"], json!(sent.delivery_id));
        assert_eq!(envelope["run"]["id"], json!("run-1"));
        assert_eq!(request.headers["orrery-delivery"], sent.delivery_id);
        assert_eq!(request.headers["orrery-signature"], request.signature(SIGNING));
        let outbox = host.stored("hook-effects");
        assert!(outbox.contains(&sent.delivery_id));
        // The secret's value is in no store file; its use was asked about by id.
        let journal = host.stored("hook-journal");
        assert!(!outbox.contains(SIGNING) && !journal.contains(SIGNING));
        {
            let uses = host.uses.borrow();
            let asked: Vec<_> = uses.iter().map(|used| (&*used.secret, &*used.hook_id)).collect();
            assert_eq!(asked, [("sign", "sink")]);
        }

        daemon.stop().await;
        let daemon = host.start().await;
        assert_eq!(daemon.settled("run-1").await, [notify, sent]);
        daemon.stop().await;
        assert_eq!(host.sink.received().len(), 1);
        assert_eq!(host.notified(), notified);
        assert_eq!(host.stored("hook-journal"), journal);
    });
}

#[test]
fn a_hook_test_runs_on_a_recorded_event_as_a_delivery_would_and_records_nothing() {
    in_each_containment(async |host| {
        let daemon = host.start().await;
        daemon.trust_all().await;
        let finished = daemon.run_to_end("run-1").await;
        daemon.settled("run-1").await;
        let before = (
            host.stored("hook-journal"),
            host.stored("hook-effects"),
            host.notified().len(),
        );

        // A cursor with no event behind it: refused before anything starts.
        let missing = daemon.test(notify_on(999_999)).await.unwrap_err();
        assert!(missing.is(ErrorCode::HookRefused));
        assert_eq!(missing.details().unwrap()["reason"], json!("event-unavailable"));

        let answer = daemon.test(notify_on(finished)).await;
        let notified = host.notified();
        match host.route() {
            Route::Verified => {
                let result = answer.unwrap();
                assert_eq!(
                    (&*result.hook_ref, result.event.as_str()),
                    ("daemon/notify", "run.finished")
                );
                assert_eq!(
                    (result.outcome.as_str(), result.completion.as_str()),
                    ("ok", "verified")
                );
                // The real program ran once, with the run's own context, under the test's own id.
                assert_eq!(notified.len(), before.2 + 1);
                let envelope = notified.last().unwrap();
                assert_eq!(envelope["run"]["id"], json!("run-1"));
                assert_eq!(envelope["deliveryId"], json!(result.delivery_id));
            }
            Route::Observed => {
                let result = answer.unwrap();
                assert_eq!(result.outcome.as_str(), "failed");
                assert_eq!(result.reason_code.as_deref(), Some("completion-unverified"));
            }
            Route::Refused => {
                let refused = answer.unwrap_err();
                assert!(refused.is(ErrorCode::HookRefused));
                assert_eq!(refused.details().unwrap()["reason"], json!("no-containment"));
                assert_eq!(notified.len(), before.2);
            }
        }
        // Nothing recorded.
        assert_eq!(
            (host.stored("hook-journal"), host.stored("hook-effects")),
            (before.0, before.1)
        );
        daemon.stop().await;
    });
}

/// What the gates say of admitting `run_id`.
async fn admission(daemon: &Daemon, run_id: &str) -> GateVerdict {
    let payload = json!({ "inputNames": [], "origin": "local" });
    let payload = payload.as_object().unwrap().clone();
    let ids = LifecycleEventIds::run(run_id);
    let event = gate_event(HookEventName::RunAdmit, "2026-12-10T21:00:00.000Z", ids, payload);
    let gates = daemon.app.orchestrator.lifecycle_gates.get().unwrap();
    gates.decide(event, HookDecisionValue::Continue, None).await.unwrap()
}

#[test]
fn a_run_is_asked_about_with_the_hooks_of_the_generation_it_was_admitted_under() {
    in_each_containment(async |host| {
        let daemon = host.start().await;
        daemon.trust_all().await;
        daemon.admit("run-1").await;
        let mut without = host.config(true);
        without["hooks"]["list"] = json!([]);
        daemon.apply(&without).await;
        daemon.admit("run-2").await;

        // The hook's own answer where its end is verified; elsewhere its failure, which blocks too.
        let denied = admission(&daemon, "run-1").await;
        assert_eq!(denied.decision, HookDecisionValue::Block);
        let failed = daemon
            .lines
            .at(LogLevel::Warn)
            .contains(&"hook gate: a hook failed".to_owned());
        assert_eq!(failed, host.route() != Route::Verified);
        assert_eq!(admission(&daemon, "run-2").await.decision, HookDecisionValue::Continue);
        // A run whose scope cannot be read.
        assert_eq!(admission(&daemon, "run-gone").await.decision, HookDecisionValue::Block);
        daemon.stop().await;
    });
}

/// Where an agent opens its session, its gate answers for a run that this process does not drive.
#[test]
fn a_tool_call_of_a_run_that_is_not_driven_here_is_denied() {
    local(async {
        let host = Host::new().await;
        let daemon = host.start().await;
        daemon.trust_all().await;
        daemon.admit("run-1").await;
        let orchestrator = &daemon.app.orchestrator;
        let definition = orchestrator.definition_for("gated", "1", false).await.unwrap();
        let deps = RunContextDeps {
            stores: orchestrator.stores().clone(),
            clock: system_clock(),
            logger: daemon.lines.clone(),
            load_state: Rc::new(|_| Box::pin(async { Err(OrreryError::plain("no other run")) })),
            work_items: Rc::new(daemon.app.plan.clone()),
        };
        let gate_for = orchestrator.tool_hooks.get().unwrap();
        let gate = gate_for(ToolHookSessionScope {
            rc: RunContext::load("run-1", definition, deps).await.unwrap(),
            agent: Rc::new(AgentSpec::new("scripted".to_owned(), PermissionPolicy::default())),
            host_id: "local".to_owned(),
            host_type: "local",
            cwd: daemon.app.config_dir.clone(),
            step: Rc::new(|| -> StepRun { unreachable!("no context is made for a run that is not driven") }),
        });
        let query = ToolPreQuery {
            call: ToolHookCall {
                tool_call_id: Some("call-1".to_owned()),
                tool: "Write".to_owned(),
                kind: "edit".to_owned(),
                title: "Write the report".to_owned(),
                paths: vec!["out/report.md".to_owned()],
                basis: PermissionBasis::Default,
            },
            decision: ToolPreDecision::Allow,
        };
        let answer = gate
            .unwrap()
            .unwrap()
            .tool_pre(query, AbortSignal::never())
            .await
            .unwrap();
        assert_eq!(answer.decision, ToolHookDecision::Deny);
        let guard = ToolHookEntry {
            hook_ref: "daemon/guard".to_owned(),
            hook_id: "guard".to_owned(),
            decision: ToolHookStricter::Deny,
        };
        assert_eq!(answer.hooks.unwrap(), [guard]);
        daemon.stop().await;
    });
}

/// Opens a session that ends when it is closed.
struct Sessions;

#[async_trait(?Send)]
impl SessionFactory for Sessions {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Ok(Rc::new(FakeSession::new("s", "a")))
    }
}

/// A plugin's gate that holds every note it is asked about.
struct Holds;

#[async_trait(?Send)]
impl PluginGate for Holds {
    async fn gate(&self, _: RawLifecycleEvent, _: HookDecisionValue, _: AbortSignal) -> Result<Option<Json>> {
        Ok(Some(json!({ "decision": "hold" })))
    }
}

/// lifecycle-plugin-1932.test.ts, "asks a plugin's memory.admitting gate where orrery serve asks its hooks".
#[test]
fn a_plugins_gate_on_memory_notes_is_asked_where_the_hooks_are() {
    local(async {
        let plugins = LifecycleRegistry::default();
        let options = PluginGateOptions {
            id: Some("notes".to_owned()),
            ..PluginGateOptions::default()
        };
        plugins.gate("memory.admitting", Rc::new(Holds), options).unwrap();
        let host = Host::new().await;
        let daemon = host
            .start_with(|app| app.orchestrator.lifecycle_gates.set(Some(Rc::new(plugins))))
            .await;
        let gates = &daemon.dispatch.admission_gates;
        assert!(gates.has(HookEventName::MemoryAdmitting));
        let text = json!({ "length": 4, "digest": "a".repeat(64) });
        let note = json!({ "noteId": "mem_1", "kind": "convention", "owner": "user", "place": "repo", "level": "L1", "text": text });
        let at = "2026-12-10T21:00:00.000Z";
        let note = note.as_object().unwrap().clone();
        let event = gate_event(HookEventName::MemoryAdmitting, at, LifecycleEventIds::default(), note);
        let verdict = gates.decide(event, HookDecisionValue::Continue, None).await.unwrap();
        assert_eq!(verdict.decision, HookDecisionValue::Hold);
        assert_eq!(verdict.decided_by.unwrap().gate_id, "notes");
        daemon.stop().await;
    });
}

#[test]
fn a_program_that_an_open_session_can_write_does_not_run() {
    in_each_containment(async |host| {
        let sessions = |app: &orrery_daemon::bootstrap::App| app.orchestrator.session_factory.set(Rc::new(Sessions));
        let daemon = host.start_with(sessions).await;
        daemon.trust_all().await;
        let finished = daemon.run_to_end("run-1").await;
        daemon.settled("run-1").await;
        let before = host.notified().len();

        let programs = host.own.join("hooks").to_string_lossy().into_owned();
        let factory = daemon.app.orchestrator.session_factory.get();
        let session = factory.open(options(&programs), None).await.unwrap();
        let refused = daemon.test(notify_on(finished)).await.unwrap_err();
        assert_eq!(refused.details().unwrap()["reason"], json!("program-in-writable-root"));
        daemon.run_to_end("run-2").await;
        let [notify, _] = daemon.settled("run-2").await;
        let ended = (notify.state.as_str(), notify.reason_code.as_deref());
        assert_eq!(ended, ("skipped", Some("program-in-writable-root")));
        assert_eq!(host.notified().len(), before);

        session.close().await.unwrap();
        settle().await;
        assert_eq!(
            daemon.test(notify_on(finished)).await.is_ok(),
            host.route() != Route::Refused
        );
        daemon.stop().await;
    });
}

#[test]
fn a_hook_is_an_attention_item_until_exactly_what_it_is_now_is_trusted() {
    local(async {
        let host = Host::new().await;
        let daemon = host.start().await;
        let items = || {
            let items = daemon.trust.attention.items().into_iter();
            items
                .map(|item| format!("{} {}", item.r#ref, item.reason))
                .collect::<Vec<_>>()
        };
        until(|| items().len() == 4).await;
        assert_eq!(items()[0], "daemon/notify untrusted");
        // Each act asks for a review of its own. Of two that overlap, the last to end is what holds, so
        // this waits for one before the next.
        for (hook, left) in HOOKS.into_iter().zip([3, 2, 1, 0]) {
            daemon.trust(hook).await;
            until(|| items().len() == left).await;
        }

        // Applying never trusts: a hook that the new configuration adds waits for the owner, and so does
        // one whose program was edited.
        host.own.script("hooks/guard.sh", "exit 0");
        let mut added = host.config(true);
        let mut again = added["hooks"]["list"][0].clone();
        again["id"] = json!("again");
        added["hooks"]["list"].as_array_mut().unwrap().push(again);
        let changes = Rc::new(std::cell::Cell::new(0));
        let counted = changes.clone();
        let _heard = daemon.hooks.on_change(move |_| counted.set(counted.get() + 1));
        daemon.apply(&added).await;
        assert_eq!(changes.get(), 1);
        until(|| items() == ["daemon/guard program-changed", "daemon/again untrusted"]).await;
        daemon.stop().await;
    });
}

#[test]
fn with_the_flag_off_nothing_of_hooks_is_made() {
    local(async {
        let host = Host::with_features(&[]).await;
        let (app, store_dir) = host.bootstrapped(false, &Lines::new()).await;
        assert!(app.lifecycle.is_none());
        assert!(daemon_hook_trust(&app, &store_dir).unwrap().is_none());
        assert!(app.orchestrator.lifecycle_gates.get().is_none());
        app.close().await;
        for directory in HOOK_FILES {
            assert!(
                !host.workspace.join(&format!(".orrery/{directory}")).exists(),
                "{directory}"
            );
        }
        assert!(host.notified().is_empty() && host.sink.received().is_empty());
    });
}
