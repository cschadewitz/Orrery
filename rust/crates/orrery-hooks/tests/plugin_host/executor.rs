//! `PluginExecutor`: what the host is given for a step, what becomes of its answer, and `validate`.

use std::rc::Rc;

use orrery_base::{ErrorCode, Json, json, silent_logger};
use orrery_hooks::plugin_host::StepCalls;
use orrery_js::json::from_value;
use orrery_model::NodeDef;
use orrery_run::human_input::HumanInputPending;
use orrery_run::model::{AgentRegistry, TemplateRegistry, WorkflowRegistry};
use orrery_run::step::{NodeExecutorRegistry, StepOutcome};
use orrery_testkit::{local, settle};
use pretty_assertions::assert_eq;

use crate::support::{SECRET, TestStep, caught_up, data, executing, executor, plugins};

fn echo() -> Json {
    json!({ "type": "custom:echo", "message": "hello" })
}

#[test]
fn the_plugin_gets_the_plain_parts_of_its_step() {
    local(async {
        let step = TestStep::with_overrides(echo(), Some(json!({ "roles": { "planner": "b" } }))).await;
        let outcome = step
            .execute("(ctx, step) => ({ kind: 'completed', result: { artifactIds: [], choice: 'go', data: step } })")
            .await;
        let view = data(outcome);
        assert_eq!(view["node"], echo());
        assert_eq!(
            (&view["nodeId"], &view["workspace"]["cwd"]),
            (&json!("work"), &json!("/work"))
        );
        assert_eq!(view["definition"]["nodes"]["work"], echo());
        assert_eq!(
            (&view["step"]["id"], &view["step"]["status"]),
            (&json!("step_1"), &json!("scheduled"))
        );
        assert_eq!(view["state"]["steps"]["step_1"], view["step"]);
        assert_eq!(view["state"]["run"]["vars"]["key"], SECRET);
        assert_eq!(view["publicState"]["run"]["vars"]["key"], "[REDACTED]");
        assert_eq!(view["overrides"], json!({ "roles": { "planner": "b" } }));
        assert_eq!(view["artifactWatchPollMs"], 25);
        assert_eq!(view.get("registries"), None);
    });
}

#[test]
fn a_step_whose_registries_the_host_does_not_have_carries_them() {
    local(async {
        let step = TestStep::new(echo()).await;
        let agent = json!({ "id": "a", "name": "A", "hostId": "local", "command": "agent" });
        step.agents
            .add_agent(orrery_schema::Parse::parse(&agent).unwrap())
            .unwrap();
        step.agents.map_role("planner".to_owned(), "a".to_owned()).unwrap();
        let host = plugins(&executing(
            "(ctx, step) => ({ kind: 'completed', result: { artifactIds: [], data: step } })",
        ))
        .await;
        let steps = StepCalls::new(&host, Rc::default(), silent_logger());
        let executor = executor(&host, "custom:echo", &steps);
        let seen = || async { data(executor.execute(step.clone()).await).get("registries").cloned() };

        let carried = seen().await.unwrap();
        assert_eq!(
            (&carried["agents"][0]["id"], &carried["roles"]),
            (&json!("a"), &json!({ "planner": "a" }))
        );
        assert_eq!((&carried["workflows"], &carried["templates"]), (&json!([]), &json!([])));
        steps.booted(&step.agents, &step.workflows, &step.templates);
        assert_eq!(seen().await, None);
        let others = (
            Rc::<AgentRegistry>::default(),
            Rc::<WorkflowRegistry>::default(),
            Rc::<TemplateRegistry>::default(),
        );
        for (agents, workflows, templates) in [
            (&others.0, &step.workflows, &step.templates),
            (&step.agents, &others.1, &step.templates),
            (&step.agents, &step.workflows, &others.2),
        ] {
            steps.booted(agents, workflows, templates);
            assert!(seen().await.is_some());
        }
    });
}

#[test]
fn an_answer_that_is_no_outcome_fails_the_step_and_is_not_retried() {
    local(async {
        let step = TestStep::new(echo()).await;
        match step.execute("() => ({ kind: 'completed' })").await.unwrap() {
            StepOutcome::Failed { error, retryable, .. } => {
                assert_eq!(
                    error.message,
                    "the executor of 'custom:echo' did not answer with a step outcome"
                );
                assert!(!retryable);
            }
            other => panic!("{other:?}"),
        }
    });
}

#[test]
fn what_the_plugin_throws_is_the_steps_error() {
    local(async {
        let step = TestStep::new(echo()).await;
        let error = step
            .execute("() => { throw new TypeError('x is not a function') }")
            .await
            .unwrap_err();
        assert_eq!(
            (error.code().as_str(), error.message()),
            ("INTERNAL", "x is not a function")
        );
        let refuse = "() => { throw { kind: 'orrery', code: 'WORKFLOW_INVALID', message: 'no rubric' } }";
        let error = step.execute(refuse).await.unwrap_err();
        assert!(error.is(ErrorCode::WorkflowInvalid));
        let wait = "() => { throw { kind: 'orrery', code: 'HUMAN_INPUT_PENDING', message: 'waiting for a human: Ship?', details: { requestId: 'hin_1', stepRunId: 'step_1' } } }";
        let error = step.execute(wait).await.unwrap_err();
        let pending = error.attached::<HumanInputPending>().unwrap();
        assert_eq!((&*pending.request_id, &*pending.question), ("hin_1", "Ship?"));
    });
}

#[test]
fn cancelling_the_run_aborts_the_plugins_signal() {
    local(async {
        let step = TestStep::new(echo()).await;
        let running = orrery_base::spawn({
            let step = step.clone();
            let execute = "async (ctx, step, id) => { await ctx('request'); throw new Error(await cancellation(id)) }";
            async move { step.execute(execute).await }
        });
        settle().await;
        step.stop.abort("cancelled by a person");
        let error = running.await.unwrap().unwrap_err();
        assert_eq!(error.message(), "cancelled by a person");
        // A plugin is not asked to begin what is cancelled already.
        let error = step.execute("() => process.exit(0)").await.unwrap_err();
        assert_eq!(error.message(), "cancelled by a person");
    });
}

#[test]
fn a_host_that_ends_fails_the_step() {
    local(async {
        let step = TestStep::new(echo()).await;
        let error = step.execute("() => process.exit(0)").await.unwrap_err();
        assert_eq!(
            (error.code().as_str(), error.message()),
            ("INTERNAL", "the plugin host has ended")
        );
    });
}

#[test]
fn validate_asks_the_plugin_and_an_error_refuses_the_node() {
    local(async {
        let host = plugins(
            r#"{ "executor.validate": ({ executor, node }) => {
                if (node.message === "throw") throw new Error("cannot say");
                if (node.message === "nonsense") return { errors: "all of it" };
                if (node.message === "fine") return undefined;
                return { errors: [{ path: ".message", message: `${executor}: ${node.message}` }], warnings: [{ message: "old" }] };
            } }"#,
        )
        .await;
        let steps = StepCalls::new(&host, Rc::default(), silent_logger());
        let executor = executor(&host, "custom:echo", &steps);
        let validate = |message: &str| {
            let node: NodeDef = from_value(json!({ "type": "custom:echo", "message": message })).unwrap();
            executor.validate(&node)
        };
        let first_error = |message: &str| validate(message).unwrap().errors[0].message.clone();
        let found = validate("bad").unwrap();
        assert_eq!(
            (found.errors[0].path.as_deref(), &*found.errors[0].message),
            (Some(".message"), "1: bad")
        );
        assert_eq!(found.warnings[0].message, "old");
        assert_eq!(validate("fine"), None);
        assert_eq!(first_error("throw"), "cannot say");
        assert_eq!(
            first_error("nonsense"),
            "the executor of 'custom:echo' did not answer 'validate' with lists of issues"
        );
        host.close().await;
        assert_eq!(first_error("fine"), "the plugin host has ended");
    });
}

#[test]
fn an_executor_without_validate_is_never_asked() {
    local(async {
        let host = plugins("{}").await;
        let steps = StepCalls::new(&host, Rc::default(), silent_logger());
        let registered = orrery_hooks::plugin_host::registered::RegisteredExecutor {
            executor: 1,
            node_type: "custom:echo".to_owned(),
            validates: false,
        };
        let executor = orrery_hooks::plugin_host::PluginExecutor::new(&host, &registered, &steps);
        assert_eq!(executor.validate(&from_value(echo()).unwrap()), None);
        let registry = NodeExecutorRegistry::new();
        registry.register(executor);
        assert_eq!(registry.types(), ["custom:echo"]);
        caught_up(&host).await;
    });
}
