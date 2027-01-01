//! packages/engine/test/hooks-tool-gate-1939.e2e.test.ts: a scripted agent over a real ACP session asks
//! permission to write its deliverable, which the default policy allows. The owner's `tool.pre` hook
//! then decides it:
//!
//! - `ask`: the call reaches a person as an ordinary ask, its `context.hook` naming the hook, and the
//!   `agent.permission` event's `rule.hooks` names it; `hook.ran` is in the log before the ask.
//! - `deny`: nothing is written, nobody is asked, and `rule.hooks` names the hook.
//! - `coverage: required` on this route (ACP, which cannot show a hook every call): the session is
//!   refused, naming the hook.
//! - `coverage: required` on an agent configured for another route whose session has classes of call no
//!   hook is shown: refused before any session opens, naming the hook and those classes. The session
//!   factory is the ACP one either way: the admission check reads the agent's configuration, never the
//!   session.
//! - no hook (`tool_hooks` unset): the run is what it was before.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_acp::open_acp_session;
use orrery_base::{Json, Promise, Result, json};
use orrery_contracts::agents::{AgentSession, AgentSpec, OpenSessionOptions};
use orrery_core::features::only_features;
use orrery_core::hooks::{
    DeclaredHook, HookCommandVariables, HookDecisionValue, HookOrigin, HookRefusedRoot, PathFlavour,
    hook_command_variables, hook_ref, hook_source_id,
};
use orrery_engine::orchestrator::ToolHookSessionScope;
use orrery_hooks::hook_runner::HookProcessSlots;
use orrery_hooks::hooks::{
    HookEnvelopeDaemon, HookEnvelopeRedaction, HookEnvelopeRun, HookEnvelopeScope, HookEnvelopeStep, HookSetup,
    HookToolGate, HookToolGateOptions, HookTrustReader,
};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::{HOOK_DEFINITION_SCHEMA, OrreryEventType, RunState, RunStatus};
use orrery_run::human_input::{HumanAnswer, HumanInputKind, HumanInputPort, HumanInputQuery};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_store::{HookTrustCheck, TrustedHook};
use orrery_sys::crypto::sha256_hex;
use orrery_testkit::{ScriptedAgent, TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::harness::{Harness, only_workflow};
use crate::hook_programs::answered;
use crate::sessions::assert_completed;
use crate::support::starting;

const WORKFLOW: &str = r#"
id: gated
name: Gated write
start: start
nodes:
  start: { type: start }
  build:
    type: agent
    agent: { role: builder }
    prompt: "Write the note."
    produces:
      - { kind: note, path: "note.md" }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: build }
  - { from: build, to: done }
"#;

/// Allows whatever it is asked.
#[derive(Default)]
struct Answering(RefCell<Vec<Rc<HumanInputQuery>>>);

impl HumanInputPort for Answering {
    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        let allow = query.options.iter().find(|option| option.id == "allow");
        let answer = allow.map(|option| option.id.clone());
        self.0.borrow_mut().push(query);
        Ok(Promise::resolved(Ok(answer)))
    }
}

/// Opens ACP sessions, and counts them.
#[derive(Default)]
struct Counted(Cell<usize>);

#[async_trait(?Send)]
impl SessionFactory for Counted {
    async fn open(&self, options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        self.0.set(self.0.get() + 1);
        open_acp_session(options).await
    }
}

/// Trusts every hook, with the program at this path as its pinned copy.
struct Trusted(String);

#[async_trait(?Send)]
impl HookTrustReader for Trusted {
    async fn check(&self, hook: &DeclaredHook, _: &HookCommandVariables) -> Result<HookTrustCheck> {
        Ok(HookTrustCheck::Trusted(TrustedHook {
            r#ref: hook.r#ref.clone(),
            trust_hash: format!("sha256:{}", sha256_hex("t")),
            program: Some(self.0.clone()),
            program_digest: Some(format!("sha256:{}", sha256_hex("p"))),
            interpreter: None,
            server_definition: None,
        }))
    }
}

/// The daemon's `tool.pre` hook `guard`, whose program is never started: `decision` is its answer.
struct Guard {
    hook: DeclaredHook,
    decision: HookDecisionValue,
    config: TempWorkspace,
}

impl Guard {
    /// `more` of its definition.
    fn new(decision: HookDecisionValue, more: &Json) -> Self {
        let mut definition = json!({
            "id": "guard",
            "event": "tool.pre",
            "command": { "program": "${ORRERY_HOOKS_DIR}/gate.sh" },
        });
        definition
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let origin = HookOrigin::Daemon;
        let config = TempWorkspace::new();
        config.write("hooks/gate.sh", "#!/bin/sh\n");
        config.write("pinned", "#!/bin/sh\n");
        Guard {
            hook: DeclaredHook {
                source_id: hook_source_id(&origin),
                r#ref: hook_ref(&origin, "guard"),
                definition: HOOK_DEFINITION_SCHEMA.read(&definition).unwrap(),
                origin,
            },
            decision,
            config,
        }
    }

    /// Its gate over a session. `ran` is told each time the hook ran, before that is recorded.
    fn gate(&self, session: ToolHookSessionScope, ran: Rc<dyn Fn()>) -> Result<HookToolGate> {
        let ToolHookSessionScope { rc, step, cwd, .. } = session;
        let config = self.config.path().to_str().unwrap();
        let daemon = HookEnvelopeDaemon {
            instance_id: "i".to_owned(),
            workspace_id: "w".to_owned(),
            orrery_version: "0.10.0".to_owned(),
            protocol: "2.131".to_owned(),
        };
        let trust = Rc::new(Trusted(format!("{config}/pinned")));
        let mut setup = HookSetup::new(trust, daemon, &cwd, HookProcessSlots::new(2)?);
        let decision = self.decision;
        setup.runner = Some(Rc::new(move |_, _| {
            Box::pin(async move { Ok(answered(decision, None)) })
        }));
        let run = rc.clone();
        HookToolGate::new(HookToolGateOptions {
            setup,
            hooks: vec![self.hook.clone()],
            variables: hook_command_variables(config, PathFlavour::Posix),
            context: Rc::new(move || {
                let (step, secrets) = (step(), run.clone());
                Some(HookEnvelopeScope {
                    run: HookEnvelopeRun {
                        id: run.id.clone(),
                        root_run_id: run.id.clone(),
                        workflow_id: "gated".to_owned(),
                        workflow_version: "1".to_owned(),
                    },
                    step: Some(HookEnvelopeStep {
                        agent_id: Some("scripted".to_owned()),
                        host_id: Some("local".to_owned()),
                        ..HookEnvelopeStep::new(step.id, step.node_id, step.node_type, step.attempt)
                    }),
                    secrets: HookEnvelopeRedaction::new(move |value| secrets.redact_secrets(value)),
                })
            }),
            writable_roots: Rc::new(move || {
                let root = HookRefusedRoot {
                    source: "workspace.root".to_owned(),
                    path: cwd.clone(),
                };
                Box::pin(async move { Ok(vec![root]) })
            }),
            agent_host: None,
            allowed_urls: None,
            clock: None,
            ran: Rc::new(move |_, payload| {
                ran();
                let rc = rc.clone();
                Box::pin(async move { rc.emit(payload).await.map(drop) })
            }),
        })
    }
}

struct Ran {
    harness: Harness,
    state: RunState,
    /// What a person was asked.
    asked: Vec<Rc<HumanInputQuery>>,
    /// How much a person had been asked each time a hook ran.
    ran_at: Vec<usize>,
    /// How many sessions were opened.
    opened: usize,
}

/// Run the workflow, with this agent `driver`.
async fn run(guard: Option<Guard>, driver: Option<&str>) -> Ran {
    let _on = only_features(&["hooks"]);
    let playbook = json!({ "kinds": { "note": [{ "askPermission": true, "body": "written\n" }] } });
    let agent = ScriptedAgent {
        roles: Some(vec!["builder".to_owned()]),
        ..ScriptedAgent::new(playbook)
    };
    let spec = agent.spec();
    let (port, factory) = (Rc::<Answering>::default(), Rc::<Counted>::default());
    let harness = Harness::with(agent, |options| {
        only_workflow(WORKFLOW)(options);
        options.human_input = Some(port.clone());
        options.session_factory = factory.clone();
        if let Some(driver) = driver {
            let driver = Some(from_value(json!(driver)).unwrap());
            options.agents.add_agent(AgentSpec { driver, ..spec }).unwrap();
        }
    });
    let ran_at = Rc::new(RefCell::new(Vec::new()));
    if let Some(guard) = guard {
        let (asked, at) = (port.clone(), ran_at.clone());
        let ran = Rc::new(move || at.borrow_mut().push(asked.0.borrow().len()));
        let gate = Rc::new(move |session| guard.gate(session, ran.clone()).map(Some));
        harness.orchestrator.tool_hooks.set(Some(gate));
    }
    let state = harness.start_and_run(starting("gated", json!({}))).await;
    Ran {
        harness,
        state,
        asked: port.0.take(),
        ran_at: ran_at.take(),
        opened: factory.0.get(),
    }
}

impl Ran {
    async fn payloads(&self, wanted: OrreryEventType) -> Vec<Json> {
        self.harness.payloads(&self.state.run.id, wanted).await
    }

    /// The first decision on a tool call.
    async fn permission(&self) -> Json {
        self.payloads(OrreryEventType::AgentPermission).await.remove(0)
    }

    /// Where the first event of this type is in the log.
    async fn position(&self, wanted: OrreryEventType) -> usize {
        let events = self.harness.orchestrator.stores().events.read(&self.state.run.id).await;
        let events = events.unwrap();
        events.iter().position(|event| event.event_type() == wanted).unwrap()
    }

    /// The run failed, saying all of this.
    #[track_caller]
    fn failed_with(&self, said: &[&str]) {
        assert_eq!(self.state.run.status, RunStatus::Failed);
        let error = stringify(&to_value(&self.state.run.error));
        for said in said {
            assert!(error.contains(said), "no {said} in {error}");
        }
    }
}

/// How the log and a person's card name the guard.
fn named(decision: &str) -> Json {
    json!([{ "hookRef": "daemon/guard", "hookId": "guard", "decision": decision }])
}

#[test]
fn without_hooks_the_allowed_write_runs_and_nobody_is_asked() {
    local(async {
        let ran = run(None, None).await;
        assert_completed(&ran.state);
        assert_eq!(ran.asked.len(), 0);
        let permission = ran.permission().await;
        assert_eq!(permission["decision"], "allow");
        assert!(permission["rule"].is_object());
        assert_eq!(permission["rule"].get("hooks"), None);
        assert_eq!(ran.payloads(OrreryEventType::HookRan).await, Vec::<Json>::new());
    });
}

#[test]
fn a_hooks_ask_reaches_a_person_as_an_ordinary_ask_with_the_hook_named() {
    local(async {
        let ran = run(Some(Guard::new(HookDecisionValue::Ask, &json!({}))), None).await;
        assert_completed(&ran.state);
        let [asked] = &ran.asked[..] else {
            panic!("asked {} times", ran.asked.len())
        };
        assert_eq!(asked.kind, HumanInputKind::Permission);
        let options = Vec::from_iter(asked.options.iter().map(|option| option.id.as_str()));
        assert_eq!(options, ["allow", "deny"]);
        assert_eq!(asked.context["hook"], json!({ "hooks": named("ask") }));
        assert_includes(
            &ran.permission().await,
            json!({ "decision": "ask:allow_once", "rule": { "basis": "rule", "hooks": named("ask") } }),
        );
        // hook.ran was recorded before the ask was put to the person.
        assert_eq!(ran.ran_at, [0]);
        let requested = ran.position(OrreryEventType::HumanRequested).await;
        assert!(ran.position(OrreryEventType::HookRan).await < requested);
    });
}

#[test]
fn a_hooks_deny_on_an_allowed_write_runs_nothing_asks_nobody_and_names_the_hook() {
    local(async {
        let ran = run(Some(Guard::new(HookDecisionValue::Deny, &json!({}))), None).await;
        assert_ne!(ran.state.run.status, RunStatus::Completed);
        assert!(!ran.harness.workspace.join("note.md").exists());
        assert_eq!(ran.asked.len(), 0);
        assert_includes(
            &ran.permission().await,
            json!({ "decision": "deny:hook", "rule": { "hooks": named("deny") } }),
        );
        assert_includes(
            &ran.payloads(OrreryEventType::HookRan).await[0],
            json!({ "hookRef": "daemon/guard", "hookId": "guard", "decision": "deny" }),
        );
    });
}

#[test]
fn required_coverage_refuses_a_session_on_a_route_that_cannot_show_the_hook_every_call() {
    local(async {
        let guard = Guard::new(HookDecisionValue::Deny, &json!({ "coverage": "required" }));
        let ran = run(Some(guard), None).await;
        ran.failed_with(&["daemon/guard", "coverage: required"]);
        assert_eq!(ran.asked.len(), 0);
    });
}

#[test]
fn required_coverage_admits_no_session_that_has_a_class_of_call_no_hook_is_shown() {
    local(async {
        for driver in ["claude-agent-sdk", "codex-app-server"] {
            let guard = Guard::new(HookDecisionValue::Deny, &json!({ "coverage": "required" }));
            let ran = run(Some(guard), Some(driver)).await;
            assert_eq!(ran.opened, 0, "{driver}");
            ran.failed_with(&["daemon/guard", "coverage: required", driver]);
            // The excluded classes this configuration has, by name.
            ran.failed_with(&["state-only", "user-question", "orrery-tools"]);
            assert_eq!(ran.asked.len(), 0, "{driver}");
            assert_eq!(ran.payloads(OrreryEventType::HookRan).await, Vec::<Json>::new());
        }
    });
}
