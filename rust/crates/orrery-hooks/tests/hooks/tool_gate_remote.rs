//! `hooks-tool-gate-remote-1947.test.ts`: the `tool.pre` gate of a session whose agent runs on another
//! host (an SSH host). The hooks run here, on the daemon's host; the call's paths are made relative to
//! the workspace on the agent's host; a path outside it is `<outside>` in every payload mode, in
//! `paths` and in the title; and the hook is given no workspace directory, since the agent's is not on
//! this host. A session on this host is as before: a `payload: full` hook keeps an outside path, and
//! the hook is told the run's workspace.

use std::rc::Rc;

use orrery_base::{AbortSignal, Json, json};
use orrery_contracts::agents::model::PermissionBasis;
use orrery_contracts::agents::tool_hooks::{ToolHookCall, ToolHooks, ToolPreDecision, ToolPreQuery};
use orrery_hooks::hook_runner::{HookCommandRequest, HookCommandRun};
use orrery_hooks::hooks::*;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::support::*;

/// The workspace on the SSH host: a path that is not on this one.
const REMOTE: &str = "/home/builder/checkouts/app";

/// What a hook of the gate was run with.
struct Ran {
    request: HookCommandRequest,
    envelope: Json,
    text: String,
    workspace: String,
}

/// Ask a gate about one read of `path`, for an agent in `agent_host` there, or here.
async fn read(payload: &str, agent_host: Option<&str>, path: &str, title: String) -> Ran {
    let fixture = Fixture::new();
    let runner = Runner::new();
    let mut setup = fixture.setup(Trust::all(&fixture));
    setup.runner = Some(runner.answering(|_, _| verified()));
    let scope = HookEnvelopeScope {
        run: HookEnvelopeRun {
            id: "run_1".to_owned(),
            root_run_id: "run_1".to_owned(),
            workflow_id: "flow".to_owned(),
            workflow_version: "1".to_owned(),
        },
        step: Some(HookEnvelopeStep {
            agent_id: Some("claude".to_owned()),
            host_id: Some("build-box".to_owned()),
            ..HookEnvelopeStep::new("step_1".to_owned(), "build".to_owned(), "agent".to_owned(), 1)
        }),
        secrets: HookEnvelopeRedaction::new(|value| value),
    };
    let roots = fixture.roots();
    let gate = HookToolGate::new(HookToolGateOptions {
        setup,
        hooks: vec![hook("guard", json!({ "event": "tool.pre", "payload": payload }))],
        variables: fixture.variables(),
        context: Rc::new(move || Some(scope.clone())),
        writable_roots: Rc::new(move || {
            let roots = roots.clone();
            Box::pin(async move { Ok(roots) })
        }),
        agent_host: agent_host.map(str::to_owned),
        allowed_urls: None,
        clock: None,
        ran: Rc::new(|_, _| Box::pin(async { Ok(()) })),
    })
    .unwrap();
    let query = ToolPreQuery {
        call: ToolHookCall {
            tool_call_id: Some("tc_1".to_owned()),
            tool: "Read".to_owned(),
            kind: "read".to_owned(),
            title,
            paths: vec![path.to_owned()],
            basis: PermissionBasis::Default,
        },
        decision: ToolPreDecision::Allow,
    };
    gate.tool_pre(query, AbortSignal::never()).await.unwrap();
    assert_eq!(runner.count(), 1);
    let request = runner.calls.borrow()[0].clone();
    Ran {
        envelope: runner.envelopes().remove(0),
        text: String::from_utf8(request.envelope.clone()).unwrap(),
        request,
        workspace: fixture.workspace.clone(),
    }
}

impl Ran {
    fn shows(&self, path: &str, title: &str) {
        assert_eq!(self.envelope["payload"]["paths"], json!([path]));
        assert_eq!(self.envelope["payload"]["title"]["text"], title);
    }

    /// The workspace directory the hook was told of, which names its run and step.
    fn told(&self) -> Option<&str> {
        let HookCommandRun {
            id,
            step_run_id,
            workspace_dir,
        } = self.request.run.as_ref().unwrap();
        assert_eq!((id.as_str(), step_run_id.as_deref()), ("run_1", Some("step_1")));
        workspace_dir.as_deref()
    }
}

#[test]
fn runs_the_hook_here_with_paths_relative_to_the_workspace_on_the_agents_host() {
    local(async {
        let path = format!("{REMOTE}/src/a.ts");
        let ran = read("summary", Some(REMOTE), &path, format!("Read {path}")).await;
        ran.shows("src/a.ts", "Read src/a.ts");
        assert_eq!(ran.told(), None);
        assert!(!ran.text.contains(REMOTE), "{}", ran.text);
        assert!(!ran.text.contains("/home/builder"), "{}", ran.text);
    });
}

#[test]
fn a_path_outside_it_is_outside_in_every_payload_mode() {
    local(async {
        for payload in ["summary", "full"] {
            let path = "/home/builder/.ssh/config";
            let ran = read(payload, Some(REMOTE), path, format!("Read {path}")).await;
            ran.shows("<outside>", "Read <outside>");
            assert!(!ran.text.contains("/home/builder"), "{}", ran.text);
        }
    });
}

#[test]
fn writes_the_workspaces_root_in_a_title_as_the_paths_do() {
    local(async {
        let title = format!("List {REMOTE}/src and {REMOTE}");
        let ran = read("full", Some(REMOTE), &format!("{REMOTE}/src"), title).await;
        ran.shows("src", "List src and .");
    });
}

#[test]
fn on_this_host_a_full_payload_hook_keeps_an_outside_path_and_is_told_the_workspace() {
    local(async {
        let ran = read("full", None, "/etc/hosts", "Read /etc/hosts".to_owned()).await;
        ran.shows("/etc/hosts", "Read /etc/hosts");
        assert_eq!(ran.told(), Some(ran.workspace.as_str()));
    });
}
