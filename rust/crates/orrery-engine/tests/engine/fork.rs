//! What a step may fork, and the roles it may hand its agent, decided before any session opens. From
//! packages/engine/test/claude-sdk-fork-1140.test.ts and claude-sdk-subagents-1141.test.ts, with an
//! `agent` node type that writes a session's events where the TypeScript tests start a stand-in.
//! claude_sdk_fork.rs and claude_sdk_subagents.rs start the stand-in.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use indexmap::IndexMap;
use orrery_base::{ErrorCode, Json, Result, json};
use orrery_js::json::to_value;
use orrery_model::features::only_features;
use orrery_model::{
    AgentNode, AgentNodeForkAt, AgentSessionOpened, AgentSessionOpenedFork, AgentTurnCompleted, AgentTurnStarted,
    NodeDef, RunState, RunStatus, StepRun, StepStatus, Workspace,
};
use orrery_run::model::OpenSessionSubagent;
use orrery_run::orchestrator::{ForkPoint, StepFork};
use orrery_run::step::{StepContext, StepOutcome};
use orrery_run::workspace::{ForkWorkspaceInput, ProvisionInput, WorkspaceProvider};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::preflight::registry;
use crate::support::{Custom, Engine, completed, executors, workflow};
use crate::typed_output::errors;

pub const FORKING: &str = r#"
id: forking
name: Forking
start: s
nodes:
  s: { type: start }
  plan: { type: agent, agent: { role: coder }, prompt: "hello plan" }
  impl: { type: agent, agent: { role: coder }, prompt: "hello impl" }
  reviewStart: { type: agent, agent: { role: coder }, prompt: "history", fork: { from: impl } }
  reviewEnd: { type: agent, agent: { role: coder }, prompt: "history", fork: { from: impl, at: end } }
  e: { type: end }
edges:
  - { from: s, to: plan }
  - { from: plan, to: impl }
  - { from: impl, to: reviewStart }
  - { from: reviewStart, to: reviewEnd }
  - { from: reviewEnd, to: e }
"#;

/// impl has a dummy secret of its own. The reviews have no grant, so they must not inherit impl's context.
pub fn secretive() -> String {
    FORKING
        .replace(
            "id: forking",
            "id: forking\ninputSchema:\n  fields:\n    token: { type: secret, required: true }",
        )
        .replace(
            r#"prompt: "hello impl""#,
            r#"prompt: "hello impl", secretEnv: { DEPLOY_TOKEN: token }"#,
        )
}

/// The step `again` forks the session of reviewEnd, itself a fork.
pub fn nested() -> String {
    let again =
        r#"  again: { type: agent, agent: { role: coder }, prompt: "history", fork: { from: reviewEnd, at: end } }"#;
    FORKING
        .replace("  e: { type: end }", &format!("{again}\n  e: {{ type: end }}"))
        .replace(
            "  - { from: reviewEnd, to: e }",
            "  - { from: reviewEnd, to: again }\n  - { from: again, to: e }",
        )
}

/// What the played agents were given, and how many turns each session has had.
#[derive(Default)]
struct Played {
    turns: RefCell<IndexMap<String, usize>>,
    forks: RefCell<IndexMap<String, StepFork>>,
    subagents: RefCell<Vec<OpenSessionSubagent>>,
}

impl Played {
    /// One turn, on the run's session, or on one of its own for a fork and a step with secrets.
    async fn turn(&self, ctx: &dyn StepContext, node: &AgentNode) -> Result<StepOutcome> {
        let step_id = ctx.step_id().to_owned();
        let node_id = ctx.node_id().to_owned();
        if let Some(roles) = &node.subagents {
            let given = ctx.resolve_subagents(roles).expect("an engine resolves roles")?;
            self.subagents.replace(given);
        }
        let mut session = "shared".to_owned();
        if node.secret_env.is_some() || node.fork.is_some() {
            session = format!("of_{node_id}");
        }
        let mut opened = AgentSessionOpened::new(
            step_id.clone(),
            session.clone(),
            "claude".to_owned(),
            "local".to_owned(),
            ctx.workspace().cwd.clone(),
        );
        opened.acp_session_id = Some(format!("acp_{session}"));
        if let Some(fork) = &node.fork {
            let at = match fork.at {
                AgentNodeForkAt::Start => ForkPoint::Start,
                AgentNodeForkAt::End => ForkPoint::End,
            };
            let fork = ctx.prepare_fork(&fork.from, at).await.expect("an engine forks")?;
            opened.cwd.clone_from(&fork.workspace.cwd);
            opened.fork = Some(AgentSessionOpenedFork {
                from_step_run_id: fork.record.from_step_run_id.clone(),
                from_session_id: fork.record.from_session_id.clone(),
                at: fork.record.at.clone(),
                point: None,
                empty: fork.record.empty,
            });
            self.turns
                .borrow_mut()
                .insert(session.clone(), usize::from(fork.open.is_some()));
            self.forks.borrow_mut().insert(node_id, fork);
        }
        let turn = self.turns.borrow().get(&session).copied();
        if turn.is_none() || node.fork.is_some() {
            ctx.emit(opened.into()).await?;
        }
        let turn = turn.unwrap_or(0);
        let end = |turn: usize| format!("{session}:{turn}");
        let preview = node.prompt.clone().unwrap_or_default();
        let mut started = AgentTurnStarted::new(step_id.clone(), session.clone(), "hash".to_owned(), preview, 0);
        started.fork_point = Some((turn > 0).then(|| end(turn)));
        ctx.emit(started.into()).await?;
        let mut done = AgentTurnCompleted::new(step_id, session.clone(), "end_turn".to_owned(), 1.0);
        done.fork_point = Some(end(turn + 1));
        ctx.emit(done.into()).await?;
        self.turns.borrow_mut().insert(session, turn + 1);
        Ok(completed())
    }
}

/// `/work`, and for a fork whatever checkout the test names.
struct Checkouts(fn(&ForkWorkspaceInput) -> Option<String>);

#[async_trait(?Send)]
impl WorkspaceProvider for Checkouts {
    fn name(&self) -> &str {
        "checkouts"
    }

    async fn provision(&self, _: ProvisionInput) -> Result<Workspace> {
        Ok(Workspace::new("local".to_owned(), "/work".to_owned()))
    }

    async fn fork_workspace(&self, input: ForkWorkspaceInput) -> Option<Result<Workspace>> {
        let cwd = self.0(&input)?;
        Some(Ok(Workspace { cwd, ..input.base }))
    }
}

fn worktree(input: &ForkWorkspaceInput) -> Option<String> {
    Some(format!("/worktrees/{}", input.step_run_id))
}

struct Lab {
    engine: Engine,
    workflow_id: String,
    played: Rc<Played>,
}

impl Lab {
    fn new(source: &str, checkouts: fn(&ForkWorkspaceInput) -> Option<String>) -> Self {
        let fetch = |decision: &str| json!({ "rules": [{ "match": { "kind": "fetch" }, "decision": decision }] });
        let agents = registry(&json!({
            "secrets": { "deploy-a": { "host": "local", "provider": "env", "name": "DEPLOY_A" } },
            "agents": [
                {
                    "id": "claude",
                    "command": "unused",
                    "roles": ["coder"],
                    "sessionMode": "per-run",
                    "mcpServers": [{ "name": "notes", "command": "notes-mcp" }],
                    "permissions": fetch("allow"),
                },
                { "id": "reviewer-agent", "command": "unused", "roles": ["reviewer"], "permissions": fetch("deny") },
            ],
        }));
        let played = Rc::new(Played::default());
        let plays = played.clone();
        let agent = Custom::new("agent", move |ctx| {
            let played = plays.clone();
            async move {
                match &**ctx.node() {
                    NodeDef::Agent(node) => played.turn(&*ctx, node).await,
                    node => panic!("{} is no agent", node.r#type()),
                }
            }
        });
        let workflow = workflow(source);
        let workflow_id = workflow.id.clone();
        let engine = Engine::with([workflow], |options| {
            options.agents = agents;
            options.executors = Some(executors([agent]));
            options.workspace_provider = Some(Rc::new(Checkouts(checkouts)));
            options.secret_use = Some(Rc::new(|_, _| Box::pin(async { Ok(()) })));
        });
        Lab {
            engine,
            workflow_id,
            played,
        }
    }

    async fn run(&self, vars: Json) -> RunState {
        self.engine.start_and_run(&self.workflow_id, vars).await
    }

    fn forked(&self) -> Vec<String> {
        self.played.forks.borrow().keys().cloned().collect()
    }
}

pub fn of<'a>(state: &'a RunState, node_id: &str) -> &'a StepRun {
    let mut steps = state.steps.values();
    steps.find(|step| step.node_id == node_id).expect(node_id)
}

/// That the run ended at `node_id`, refused with this.
#[track_caller]
pub fn assert_refused(state: &RunState, node_id: &str, code: ErrorCode, why: &str) {
    assert_eq!(state.run.status, RunStatus::Failed);
    let error = of(state, node_id).error.as_ref().expect("an error");
    assert_eq!(error.code, code.as_str(), "{}", error.message);
    assert!(error.message.contains(why), "{}", error.message);
}

#[test]
fn branches_a_steps_session_at_its_start_and_at_its_end_each_in_a_checkout_of_its_own() {
    let _on = only_features(&["session-fork"]);
    local(async {
        let lab = Lab::new(FORKING, worktree);
        let state = lab.run(json!({})).await;
        assert_eq!(state.run.status, RunStatus::Completed);
        let forks = lab.played.forks.borrow();
        for (node_id, at, point) in [
            ("reviewStart", "shared:1", ForkPoint::Start),
            ("reviewEnd", "shared:2", ForkPoint::End),
        ] {
            let fork = &forks[node_id];
            assert_eq!(fork.workspace.cwd, format!("/worktrees/{}", of(&state, node_id).id));
            assert_eq!((fork.agent_id.as_str(), fork.host_id.as_str()), ("claude", "local"));
            let open = fork.open.as_ref().expect("a session to branch");
            assert_eq!(open.session_id, "acp_shared");
            assert_eq!(open.at.as_deref(), Some(at));
            assert_eq!(open.source_cwd, "/work");
            assert_eq!(open.source_additional_directories, Vec::<String>::new());
            assert_eq!(fork.record.from_step_run_id, of(&state, "impl").id);
            assert_eq!(fork.record.from_session_id, "shared");
            assert_eq!(fork.record.at.as_deref(), Some(at));
            assert_eq!((fork.record.point, fork.record.empty), (point, false));
        }
    });
}

#[test]
fn refuses_a_fork_step_where_the_workspace_gives_a_fork_no_checkout_of_its_own() {
    let _on = only_features(&["session-fork"]);
    local(async {
        let lab = Lab::new(FORKING, |_| None);
        let why = "the 'checkouts' workspace gives a fork no checkout of its own";
        assert_refused(&lab.run(json!({})).await, "reviewStart", ErrorCode::NotSupported, why);
        // Nor may it hand out the checkout that the source works in.
        let lab = Lab::new(FORKING, |input| Some(input.base.cwd.clone()));
        let why = "the workspace provider gave the fork the source's own checkout";
        assert_refused(&lab.run(json!({})).await, "reviewStart", ErrorCode::RunState, why);
        assert_eq!(lab.forked(), Vec::<String>::new());
    });
}

#[test]
fn opens_no_fork_while_forking_is_still_incubating() {
    let _off = only_features(&[]);
    local(async {
        let lab = Lab::new(FORKING, worktree);
        let state = lab.run(json!({})).await;
        assert_refused(&state, "reviewStart", ErrorCode::NotSupported, "incubating");
        assert_eq!(lab.forked(), Vec::<String>::new());
    });
}

#[test]
fn holds_a_fork_whose_copied_history_carries_a_secret_the_forking_step_is_not_given() {
    let _on = only_features(&["session-fork"]);
    local(async {
        let lab = Lab::new(&secretive(), worktree);
        let state = lab.run(json!({ "token": "deploy-a" })).await;
        // impl's secret inputs gave it a session of its own, so forking at its start copies nothing:
        // that step opens a fresh session.
        assert_eq!(of(&state, "reviewStart").status, StepStatus::Completed);
        let forks = lab.played.forks.borrow();
        let fork = &forks["reviewStart"];
        assert!(fork.open.is_none());
        assert_eq!(fork.record.from_step_run_id, of(&state, "impl").id);
        assert_eq!((fork.record.at.as_deref(), fork.record.point), (None, ForkPoint::Start));
        assert!(fork.record.empty);
        // Forking at its end would copy impl's turn: held, and no fork was launched for it.
        let why = "its history includes step 'impl', which had secret inputs of its own, which this step is not given";
        assert_refused(&state, "reviewEnd", ErrorCode::NotSupported, why);
        let details = to_value(&of(&state, "reviewEnd").error);
        assert_includes(
            &details,
            json!({ "details": {
                "stepRunId": of(&state, "reviewEnd").id,
                "sourceStepRunId": of(&state, "impl").id,
            } }),
        );
        assert_eq!(forks.len(), 1);
    });
}

#[test]
fn holds_a_fork_whose_copied_history_had_other_servers_or_a_protected_prompt() {
    let _on = only_features(&["session-fork"]);
    let changed = |from: &str, to: &str| FORKING.replace(from, to);
    let without = r#"prompt: "hello plan", capabilities: { mcpServers: { disable: [notes] } }"#;
    local(async {
        for (source, why) in [
            (
                changed(r#"prompt: "hello plan""#, without),
                "includes step 'plan', which had other MCP servers or skills",
            ),
            (changed("hello plan", "[REDACTED]"), "includes a protected prompt"),
        ] {
            let lab = Lab::new(&source, worktree);
            let state = lab.run(json!({})).await;
            // plan's turn comes before impl's on their session, so the start of impl has it too.
            assert_refused(&state, "reviewStart", ErrorCode::NotSupported, why);
            assert_eq!(lab.forked(), Vec::<String>::new());
        }
        // What came after the point is not copied.
        let lab = Lab::new(&changed("hello impl", "[REDACTED]"), worktree);
        let state = lab.run(json!({})).await;
        assert_refused(
            &state,
            "reviewEnd",
            ErrorCode::NotSupported,
            "includes a protected prompt",
        );
        assert_eq!(lab.forked(), ["reviewStart"]);
    });
}

#[test]
fn holds_a_fork_of_a_session_that_was_itself_forked_whose_inherited_history_it_cannot_check() {
    let _on = only_features(&["session-fork"]);
    local(async {
        let lab = Lab::new(&nested(), worktree);
        let state = lab.run(json!({})).await;
        assert_refused(
            &state,
            "again",
            ErrorCode::NotSupported,
            "inherited from another session",
        );
        // reviewStart and reviewEnd forked impl; the nested fork was never opened.
        assert_eq!(lab.forked(), ["reviewStart", "reviewEnd"]);
    });
}

#[test]
fn checks_fork_from_when_the_workflow_is_validated() {
    for (from, why) in [
        ("ghost", "fork references unknown node 'ghost'"),
        ("a", "a step cannot fork its own session"),
        ("g", "fork.from 'g' is not an agent node"),
    ] {
        let errors = errors(&format!(
            r#"
id: bad
name: Bad
start: s
nodes:
  s: {{ type: start }}
  a: {{ type: agent, agent: {{ role: coder }}, prompt: "x", fork: {{ from: {from} }} }}
  g: {{ type: gate, question: "ok?", options: [yes] }}
  e: {{ type: end }}
edges: [{{ from: s, to: a }}, {{ from: a, to: e }}]
"#
        ));
        assert!(errors.iter().any(|error| error == why), "{errors:?}");
    }
}

fn delegating(role: &str) -> String {
    format!(
        r#"
id: delegating
name: Delegating
start: s
nodes:
  s: {{ type: start }}
  work:
    type: agent
    agent: {{ role: coder }}
    prompt: work
    subagents:
      - {{ role: {role}, description: Reviews a change, prompt: You review changes., tools: [Read, WebFetch] }}
  e: {{ type: end }}
edges: [{{ from: s, to: work }}, {{ from: work, to: e }}]
"#
    )
}

#[test]
fn gives_a_steps_session_a_role_with_its_agents_rules() {
    let _on = only_features(&["role-subagents"]);
    local(async {
        let lab = Lab::new(&delegating("reviewer"), worktree);
        assert_eq!(lab.run(json!({})).await.run.status, RunStatus::Completed);
        let given = lab.played.subagents.borrow();
        let [reviewer] = &given[..] else {
            panic!("{} subagents", given.len())
        };
        assert_eq!(
            (reviewer.role.as_str(), reviewer.agent_id.as_str()),
            ("reviewer", "reviewer-agent")
        );
        assert_includes(
            &reviewer.permissions,
            json!({ "rules": [{ "match": { "kind": "fetch" }, "decision": "deny" }] }),
        );
        assert_eq!(reviewer.description, "Reviews a change");
        assert_eq!(reviewer.prompt, "You review changes.");
        assert_eq!(reviewer.tools, Some(vec!["Read".to_owned(), "WebFetch".to_owned()]));
        assert_eq!((&reviewer.model, reviewer.background), (&None, None));
    });
}

#[test]
fn refuses_the_step_when_no_agent_fills_a_role_it_gives_as_a_subagent() {
    let _on = only_features(&["role-subagents"]);
    local(async {
        let state = Lab::new(&delegating("auditor"), worktree).run(json!({})).await;
        let why = "no agent fills that role";
        assert_refused(&state, "work", ErrorCode::ConfigInvalid, why);
    });
}

#[test]
fn starts_no_session_for_a_step_with_role_subagents_while_they_are_incubating() {
    let _off = only_features(&[]);
    local(async {
        let lab = Lab::new(&delegating("reviewer"), worktree);
        let state = lab.run(json!({})).await;
        assert_refused(&state, "work", ErrorCode::NotSupported, "incubating");
        assert!(lab.played.turns.borrow().is_empty());
    });
}
