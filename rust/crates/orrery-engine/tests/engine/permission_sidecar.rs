//! End to end for #271: a standing grant recorded while a run is in flight decides that run's next tool
//! call. From packages/engine/test/permission-sidecar.e2e.test.ts.
//!
//! The scripted agent asks twice, over a real ACP session, for the same tool call: the same source path,
//! from two steps that share one `per-run` session. The first ask reaches the answerer, which answers it
//! and records the rule the answer justifies, as the daemon's `inputs.answer` with `always` does. The
//! second must be decided `allow` by the policy: no second `human.requested`, nobody asked.
//!
//! The grant is written with `record_always_decision`, not through the daemon's `inputs.answer`: that
//! answers only a parked run, and a permission ask never parks one, because it cannot outlive the
//! session that raised it. A live port like the one here is all that answers it. The session factory
//! here is what the daemon's own does with the sidecar; the daemon's tests hold that one to it.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_acp::open_acp_session;
use orrery_base::{Promise, Result, json};
use orrery_contracts::acp::ToolCallUpdate;
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_guards::permissions::{
    AlwaysDecision, RecordAlwaysOptions, SidecarLock, permission_policy_path, record_always_decision,
};
use orrery_guards::policy_call::policy_call_from_acp_tool_call;
use orrery_js::json::{from_value, parse};
use orrery_model::{AgentSpecSessionMode, OrreryEventType, PermissionPolicy};
use orrery_run::human_input::{HumanAnswer, HumanInputKind, HumanInputPort, HumanInputQuery, human_input_cancelled};
use orrery_run::orchestrator::{SessionFactory, SessionOrigin};
use orrery_run::workspace::LocalWorkspaceProvider;
use orrery_testkit::{ScriptedAgent, TempWorkspace, assert_includes, local};
use pretty_assertions::assert_eq;

use crate::harness::{Harness, only_workflow};
use crate::sessions::assert_completed;
use crate::support::starting;

/// Two steps ask about the same source file, while their reports have private attempt paths.
const WORKFLOW: &str = r#"
id: sidecar
name: Sidecar grants
start: start
nodes:
  start: { type: start }
  first:
    type: agent
    agent: { role: builder }
    prompt: "Write the note."
    produces:
      - { kind: note, path: "note.md" }
  second:
    type: agent
    agent: { role: builder }
    prompt: "Write the note again."
    produces:
      - { kind: note, path: "note.md" }
  done: { type: end, outcome: success }
edges:
  - { from: start, to: first }
  - { from: first, to: second }
  - { from: second, to: done }
"#;

/// Answers permission asks in process, as a host does while a run is live, and records the standing rule
/// that the first answer justifies, under the run's own workspace.
struct Granting {
    file: String,
    workspace: String,
    asked: RefCell<Vec<Rc<HumanInputQuery>>>,
}

impl HumanInputPort for Granting {
    fn ask(&self, query: Rc<HumanInputQuery>) -> Result<HumanAnswer> {
        if let Some(signal) = query.signal.as_ref().filter(|signal| signal.aborted()) {
            return Err(human_input_cancelled(Some(signal)));
        }
        self.asked.borrow_mut().push(query.clone());
        let first = query.options.first().map(|option| option.id.clone());
        if query.kind != HumanInputKind::Permission {
            return Ok(Promise::resolved(Ok(first)));
        }
        let call: ToolCallUpdate = from_value(query.context["toolCall"].clone()).unwrap();
        let recording = record_always_decision(RecordAlwaysOptions {
            file: self.file.clone(),
            agent_id: "scripted".to_owned(),
            request: policy_call_from_acp_tool_call(&call),
            decision: AlwaysDecision::Allow,
            workspace_cwd: Some(self.workspace.clone()),
            expires_at: None,
            rules: None,
            now: None,
            lock: SidecarLock::default(),
        });
        let allow = query.options.iter().find(|option| option.id == "allow");
        let answer = allow.map(|option| option.id.clone()).or(first);
        Ok(Promise::spawn(async move {
            recording.await?;
            Ok(answer)
        }))
    }
}

/// The sidecar the answer is written to is the sidecar the next ask is evaluated against.
struct WithSidecar(String);

#[async_trait(?Send)]
impl SessionFactory for WithSidecar {
    async fn open(&self, mut options: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        options.permission_files = Some(vec![self.0.clone()]);
        open_acp_session(options).await
    }
}

#[test]
fn a_grant_recorded_in_a_run_decides_the_very_next_ask() {
    local(async {
        let workspace = TempWorkspace::new();
        let cwd = workspace.path().to_str().unwrap().to_owned();
        let file = permission_policy_path(&cwd);
        let agent = ScriptedAgent {
            roles: Some(vec!["builder".to_owned()]),
            // One session for the whole run, so the second ask is evaluated by a session that was
            // opened before the rule existed. A policy read at `session/new` could not see it.
            session_mode: Some(AgentSpecSessionMode::PerRun),
            // An explicit `ask`, and so no default rules either (#140): every tool call is decided by
            // the configured list and the sidecar alone.
            permissions: from_value::<PermissionPolicy>(json!({ "default": "ask", "rules": [] })).unwrap(),
            // Both occurrences ask; whether the second one *reaches* the port is the test.
            ..ScriptedAgent::new(json!({ "kinds": { "note": [{
                "askPermission": true,
                "permissionPath": workspace.join("source.ts"),
            }] } }))
        };
        let human_input = Rc::new(Granting {
            file: file.clone(),
            workspace: cwd.clone(),
            asked: RefCell::default(),
        });
        let h = Harness::with(agent, |options| {
            only_workflow(WORKFLOW)(options);
            options.human_input = Some(human_input.clone());
            options.session_factory = Rc::new(WithSidecar(file.clone()));
            options.workspace_provider = Some(Rc::new(LocalWorkspaceProvider::new(cwd.clone())));
        });

        let state = h.start_and_run(starting("sidecar", json!({}))).await;
        assert_completed(&state);

        // Two asks from the agent: the first went to a person, the second was decided by the rule that
        // the first one wrote. Before #271 both read `ask:allow_once`.
        let decisions = h.payloads(&state.run.id, OrreryEventType::AgentPermission).await;
        let decisions: Vec<_> = decisions.iter().map(|payload| &payload["decision"]).collect();
        assert_eq!(decisions, ["ask:allow_once", "allow"]);
        let requested = h.payloads(&state.run.id, OrreryEventType::HumanRequested).await;
        assert_eq!(requested.len(), 1);
        assert_eq!(human_input.asked.borrow().len(), 1);

        // The grant is in the file, relative to the workspace, written once.
        let written = parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_includes(
            &written["agents"]["scripted"]["rules"],
            json!([{ "match": { "kind": "edit", "path": "source.ts" }, "decision": "allow" }]),
        );
    });
}
